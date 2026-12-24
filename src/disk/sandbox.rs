//! The remover's sandbox, made for one confirmed request: `trubbish remove` may read and run
//! anything, and write, create, rename, or delete only inside the confirmed items and what their
//! kinds' commands must touch: a worktree's folder in its main checkout's `.git`, its archive day
//! folder, the Trash, and buildx's state for Docker's commands. On macOS that is a Seatbelt profile
//! (`sandbox-exec -p`); on Linux, Landlock, which the remover applies to itself before anything
//! else. Elsewhere, or where neither is there, a clean refuses and says why.
//!
//! It guards against Trubbish's own mistakes, such as a wrong path or a tool that cleans more than
//! its item, not against code in Trubbish's main process, which runs as the files' owner.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;
use crate::clean::{How, Request};

/// The folders and files the remover may write in, as the kernel names them: with links in their
/// own path resolved, since a sandbox checks the path a write reaches.
pub fn writable(request: &Request, home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for planned in &request.items {
        if planned.id.starts_with('/') {
            paths.push(PathBuf::from(&planned.id));
        }
        match &planned.how {
            How::Trash { trash } => paths.push(trash.clone()),
            How::Worktree { admin, archive, .. } => {
                paths.push(admin.clone());
                paths.extend(archive.parent().map(Path::to_owned));
            }
            How::Docker { .. } => paths.push(home.join(".docker/buildx")),
            How::Command { .. }
            | How::Rm
            | How::OldFiles { .. }
            | How::Helper { .. }
            | How::Hold { .. } => {}
        }
    }
    let mut paths: Vec<PathBuf> = paths.iter().map(|path| resolved(path)).collect();
    paths.sort();
    paths.dedup();
    paths
}

/// `path` with links in the folders above it resolved, such as `/private/var/…` for `/var/…`;
/// its last name is never followed.
fn resolved(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => std::fs::canonicalize(parent)
            .map(|parent| parent.join(name))
            .unwrap_or_else(|_| path.to_owned()),
        _ => path.to_owned(),
    }
}

/// The Seatbelt profile for `request`.
#[cfg(target_os = "macos")]
pub fn profile(request: &Request, home: &Path) -> Result<String> {
    let mut text = String::from(
        "(version 1)\n\
         ; Trubbish's remover for one confirmed clean: it may read and run anything,\n\
         ; and write only in the confirmed items and what their commands must touch.\n\
         (allow default)\n\
         (deny file-write*)\n\
         (allow file-write*\n    (literal \"/dev/null\")\n    (literal \"/dev/dtracehelper\")",
    );
    for path in writable(request, home) {
        let path = path.to_str().ok_or_else(|| {
            format!(
                "{} isn't UTF-8, which a sandbox profile needs",
                path.display()
            )
        })?;
        text.push_str(&format!(
            "\n    (subpath \"{}\")",
            path.replace('\\', "\\\\").replace('"', "\\\"")
        ));
    }
    text.push_str(")\n");
    Ok(text)
}

/// The command that starts the remover on `file` in the request's sandbox.
#[cfg(target_os = "macos")]
pub fn command(exe: &Path, file: &Path, request: &Request, home: &Path) -> Result<Command> {
    const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
    if !Path::new(SANDBOX_EXEC).exists() {
        return Err(format!(
            "this Mac has no {SANDBOX_EXEC}, so Trubbish can't sandbox its remover and cleans nothing"
        ));
    }
    let mut command = Command::new(SANDBOX_EXEC);
    command
        .arg("-p")
        .arg(profile(request, home)?)
        .arg(exe)
        .arg("remove")
        .arg(file);
    Ok(command)
}

/// On Linux the remover sandboxes itself with Landlock (`enter`).
#[cfg(target_os = "linux")]
pub fn command(exe: &Path, file: &Path, _request: &Request, _home: &Path) -> Result<Command> {
    let mut command = Command::new(exe);
    command.arg("remove").arg(file);
    Ok(command)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn command(_: &Path, _: &Path, _: &Request, _: &Path) -> Result<Command> {
    Err(
        "Trubbish can sandbox its remover only on macOS and Linux, so it cleans nothing here"
            .into(),
    )
}

/// For the remover as it starts: on macOS, refuses to go on outside a sandbox; on Linux, enters
/// the request's Landlock sandbox.
#[cfg(target_os = "macos")]
pub fn enter(_request: &Request, _home: &Path) -> Result<()> {
    unsafe extern "C" {
        /// libsandbox: nonzero when the process `pid` is sandboxed, given no operation.
        fn sandbox_check(
            pid: libc::pid_t,
            operation: *const libc::c_char,
            kind: libc::c_int,
        ) -> libc::c_int;
    }
    // SAFETY: asks only whether this process is sandboxed.
    if unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) } == 0 {
        return Err(
            "trubbish remove runs only in the sandbox a confirmed clean starts it in".into(),
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn enter(request: &Request, home: &Path) -> Result<()> {
    landlock::restrict(&writable(request, home))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn enter(_: &Request, _: &Path) -> Result<()> {
    Err("Trubbish can sandbox its remover only on macOS and Linux".into())
}

/// Landlock (Linux 5.13 and later): rights to change files are handled, so the process keeps
/// them only beneath the paths given; reading and running stay as they were.
#[cfg(target_os = "linux")]
mod landlock {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use crate::Result;

    const CREATE_RULESET_VERSION: u32 = 1;
    const RULE_PATH_BENEATH: libc::c_int = 1;
    const WRITE_FILE: u64 = 1 << 1;
    const REMOVE_DIR: u64 = 1 << 4;
    const REMOVE_FILE: u64 = 1 << 5;
    const MAKE_CHAR: u64 = 1 << 6;
    const MAKE_DIR: u64 = 1 << 7;
    const MAKE_REG: u64 = 1 << 8;
    const MAKE_SOCK: u64 = 1 << 9;
    const MAKE_FIFO: u64 = 1 << 10;
    const MAKE_BLOCK: u64 = 1 << 11;
    const MAKE_SYM: u64 = 1 << 12;
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct PathBeneath {
        allowed_access: u64,
        parent_fd: i32,
    }

    pub fn restrict(writable: &[PathBuf]) -> Result<()> {
        // SAFETY: asks the kernel for its Landlock version.
        let abi = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<RulesetAttr>(),
                0usize,
                CREATE_RULESET_VERSION,
            )
        };
        if abi < 1 {
            return Err("this Linux has no Landlock (5.13 or later, turned on), so Trubbish can't sandbox its remover and cleans nothing".into());
        }
        let mut handled = WRITE_FILE
            | REMOVE_DIR
            | REMOVE_FILE
            | MAKE_CHAR
            | MAKE_DIR
            | MAKE_REG
            | MAKE_SOCK
            | MAKE_FIFO
            | MAKE_BLOCK
            | MAKE_SYM;
        if abi >= 2 {
            handled |= REFER;
        }
        if abi >= 3 {
            handled |= TRUNCATE;
        }
        let attr = RulesetAttr {
            handled_access_fs: handled,
        };
        // SAFETY: a ruleset attribute of the size given.
        let ruleset = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr as *const RulesetAttr,
                std::mem::size_of::<RulesetAttr>(),
                0u32,
            )
        };
        if ruleset < 0 {
            return Err(format!(
                "can't make the remover's Landlock rules: {}",
                std::io::Error::last_os_error()
            ));
        }
        let ruleset = ruleset as libc::c_int;
        let mut rules: Vec<(PathBuf, u64)> = vec![(PathBuf::from("/dev/null"), WRITE_FILE)];
        for path in writable {
            rules.push((path.clone(), handled));
            // Landlock judges removing or moving an entry by the folder holding it, so the
            // item's own folder needs these there: they let the remover delete only folders
            // already empty beside it, and move one into the Trash.
            if let Some(parent) = path.parent() {
                rules.push((parent.to_owned(), handled & (REMOVE_DIR | REFER)));
            }
        }
        for (path, rights) in rules {
            add(ruleset, &path, rights)?;
        }
        // SAFETY: plain prctl and Landlock calls on this process.
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0u32) != 0
            {
                let error = std::io::Error::last_os_error();
                libc::close(ruleset);
                return Err(format!(
                    "can't enter the remover's Landlock sandbox: {error}"
                ));
            }
            libc::close(ruleset);
        }
        Ok(())
    }

    /// Lets the process change what's beneath `path` with `rights`; a path not there yet is
    /// skipped, as nothing can be written beneath it.
    fn add(ruleset: libc::c_int, path: &Path, mut rights: u64) -> Result<()> {
        let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| "a path holds a NUL")?;
        // SAFETY: a NUL-terminated path.
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if fd < 0 {
            return Ok(());
        }
        let is_dir = std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir());
        if !is_dir {
            rights &= WRITE_FILE | TRUNCATE;
        }
        let rule = PathBeneath {
            allowed_access: rights,
            parent_fd: fd,
        };
        // SAFETY: a path-beneath rule for an open descriptor.
        let added = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset,
                RULE_PATH_BENEATH,
                &rule as *const PathBeneath,
                0u32,
            )
        };
        // SAFETY: this owns fd.
        unsafe { libc::close(fd) };
        if added != 0 {
            return Err(format!(
                "can't let the remover write in {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::fs;
    use std::process::Command;

    use eevee_os::spawn::Spawn;

    use super::*;
    use crate::clean::Planned;

    /// The profile lets the remover write in the confirmed item and nowhere else, such as beside it.
    #[test]
    fn the_profile_denies_a_write_outside_the_items() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let item = root.join("app/node_modules");
        fs::create_dir_all(&item).unwrap();
        let request = Request {
            date: "2026-12-23".into(),
            by_agent: false,
            gone: Vec::new(),
            items: vec![Planned {
                id: item.display().to_string(),
                name: item.display().to_string(),
                kind: "node-modules".into(),
                label: "JavaScript packages".into(),
                verdict: "Can be deleted".into(),
                private: 1,
                how: How::Rm,
                identity: Some((1, 2)),
                part_of: None,
                cost: None,
            }],
        };
        let profile = profile(&request, &root.join("home")).unwrap();
        let touch = |path: &Path| {
            Command::new("/usr/bin/sandbox-exec")
                .arg("-p")
                .arg(&profile)
                .arg("/usr/bin/touch")
                .arg(path)
                .output_locked()
                .unwrap()
        };
        assert!(touch(&item.join("inside")).status.success());
        let outside = root.join("app/package.json");
        let denied = touch(&outside);
        assert!(!denied.status.success());
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains("Operation not permitted"),
            "{}",
            String::from_utf8_lossy(&denied.stderr)
        );
        assert!(!outside.exists());
        // Nor can it remove the folder holding the item.
        let rmdir = Command::new("/usr/bin/sandbox-exec")
            .arg("-p")
            .arg(&profile)
            .args(["/bin/rm", "-rf"])
            .arg(root.join("app"))
            .output_locked()
            .unwrap();
        assert!(!rmdir.status.success());
        assert!(root.join("app").exists());
    }
}
