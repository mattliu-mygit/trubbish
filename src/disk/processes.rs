//! `Disk::holders` for `Direct`: every process this user may look into, with its program's name,
//! the folder it works in, and the files it holds open. On macOS it asks the kernel through
//! libproc, as `lsof` does, but in one pass: a list of process IDs, then per process its name and
//! working folder (`proc_pidinfo`) and per open file its path (`proc_pidfdinfo`). On Linux it reads
//! `/proc/<pid>/comm`, `cwd`, and `fd/`. Processes of other users are left out, as the kernel
//! refuses to describe them; on a Mac where Trubbish runs as the user, those are the system's.

use std::path::PathBuf;

use super::Process;

#[cfg(target_os = "macos")]
pub fn list() -> Vec<Process> {
    mac::list()
}

#[cfg(target_os = "linux")]
pub fn list() -> Vec<Process> {
    linux::list()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn list() -> Vec<Process> {
    Vec::new()
}

#[cfg(target_os = "macos")]
pub(crate) mod mac {
    use std::ffi::{CStr, c_int, c_void};
    use std::mem::{MaybeUninit, size_of};
    use std::os::unix::ffi::OsStrExt;

    use super::{PathBuf, Process};

    // sys/proc_info.h, which libc lacks these of.
    const PROC_PIDFDVNODEPATHINFO: c_int = 2;

    #[repr(C)]
    struct ProcFileInfo {
        fi_openflags: u32,
        fi_status: u32,
        fi_offset: libc::off_t,
        fi_type: i32,
        fi_guardflags: u32,
    }

    #[repr(C)]
    struct VnodeFdInfoWithPath {
        pfi: ProcFileInfo,
        pvip: libc::vnode_info_path,
    }

    pub fn list() -> Vec<Process> {
        pids()
            .into_iter()
            .filter_map(|pid| process(pid as c_int))
            .collect()
    }

    /// Every process ID now, `memory/machine.rs`'s list too.
    pub(crate) fn pids() -> Vec<u32> {
        // SAFETY: a null buffer asks only how many there are.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }
        // Room for processes started since.
        let mut pids = vec![0 as c_int; count as usize + 64];
        let bytes = (pids.len() * size_of::<c_int>()) as c_int;
        // SAFETY: the buffer holds `bytes` bytes.
        let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
        pids.truncate(got.max(0) as usize);
        pids.into_iter()
            .filter(|&pid| pid > 0)
            .map(|pid| pid as u32)
            .collect()
    }

    /// One process, or None when it ended or belongs to another user.
    fn process(pid: c_int) -> Option<Process> {
        let info: libc::proc_bsdinfo = pidinfo(pid, libc::PROC_PIDTBSDINFO)?;
        let paths: libc::proc_vnodepathinfo = pidinfo(pid, libc::PROC_PIDVNODEPATHINFO)?;
        let name = text(&info.pbi_name)
            .filter(|name| !name.is_empty())
            .or_else(|| text(&info.pbi_comm))
            .unwrap_or_default();
        Some(Process {
            pid: pid as u32,
            name,
            cwd: path(&paths.pvi_cdir.vip_path),
            files: files(pid, info.pbi_nfiles),
        })
    }

    pub(crate) fn pidinfo<T>(pid: c_int, flavor: c_int) -> Option<T> {
        let mut value = MaybeUninit::<T>::zeroed();
        let size = size_of::<T>() as c_int;
        // SAFETY: the kernel writes at most `size` bytes into value.
        let got = unsafe { libc::proc_pidinfo(pid, flavor, 0, value.as_mut_ptr().cast(), size) };
        // SAFETY: zeroed, then filled whole when got == size.
        (got == size).then(|| unsafe { value.assume_init() })
    }

    /// The paths of the files `pid` holds open: its vnodes, not its sockets or pipes.
    fn files(pid: c_int, open: u32) -> Vec<PathBuf> {
        // Room for files opened since `open` was read.
        let mut fds: Vec<libc::proc_fdinfo> = Vec::with_capacity(open as usize + 32);
        let bytes = (fds.capacity() * size_of::<libc::proc_fdinfo>()) as c_int;
        // SAFETY: the buffer has room for `bytes` bytes, and the kernel writes `got` of them.
        let got = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                bytes,
            )
        };
        if got <= 0 {
            return Vec::new();
        }
        // SAFETY: the kernel wrote `got` bytes of whole records.
        unsafe { fds.set_len(got as usize / size_of::<libc::proc_fdinfo>()) };
        fds.iter()
            .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
            .filter_map(|fd| {
                let mut info = MaybeUninit::<VnodeFdInfoWithPath>::zeroed();
                let size = size_of::<VnodeFdInfoWithPath>() as c_int;
                // SAFETY: the kernel writes at most `size` bytes into info.
                let got = unsafe {
                    libc::proc_pidfdinfo(
                        pid,
                        fd.proc_fd,
                        PROC_PIDFDVNODEPATHINFO,
                        info.as_mut_ptr().cast(),
                        size,
                    )
                };
                // SAFETY: zeroed, then filled whole when got == size.
                (got == size).then(|| path(&unsafe { info.assume_init() }.pvip.vip_path))?
            })
            .collect()
    }

    /// A path the kernel wrote into `buffer`, NUL-terminated; None when empty.
    pub(crate) fn path(buffer: &[[libc::c_char; 32]; 32]) -> Option<PathBuf> {
        // SAFETY: [[c_char; 32]; 32] is 1024 contiguous bytes.
        let bytes: &[u8; 1024] = unsafe { &*buffer.as_ptr().cast::<[u8; 1024]>() };
        let text = CStr::from_bytes_until_nul(bytes).ok()?;
        (!text.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(text.to_bytes())))
    }

    pub(crate) fn text(buffer: &[libc::c_char]) -> Option<String> {
        // SAFETY: c_char and u8 have the same size.
        let bytes: &[u8] = unsafe { &*(buffer as *const [libc::c_char] as *const [u8]) };
        CStr::from_bytes_until_nul(bytes)
            .ok()
            .map(|text| text.to_string_lossy().into_owned())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;

    use super::{PathBuf, Process};

    pub fn list() -> Vec<Process> {
        let Ok(entries) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
                let folder = entry.path();
                // A process of another user: its cwd and fds can't be read.
                let cwd = fs::read_link(folder.join("cwd")).ok()?;
                let name = fs::read_to_string(folder.join("comm")).unwrap_or_default();
                let files = fs::read_dir(folder.join("fd"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|fd| fs::read_link(fd.path()).ok())
                    .filter(|path| path.is_absolute())
                    .collect::<Vec<PathBuf>>();
                Some(Process {
                    pid,
                    name: name.trim().to_owned(),
                    cwd: Some(cwd),
                    files,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::time::Instant;

    use super::*;

    /// This test's own process works in its folder and holds a file it opened.
    #[test]
    fn it_sees_this_process_its_folder_and_an_open_file() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let file = root.join("held");
        let _open = File::create(&file).unwrap();
        let started = Instant::now();
        let processes = list();
        let took = started.elapsed();
        let me = processes
            .iter()
            .find(|process| process.pid == std::process::id())
            .expect("this process is listed");
        assert!(me.files.contains(&file), "{me:?}");
        assert!(me.cwd.is_some(), "{me:?}");
        assert!(!me.name.is_empty(), "{me:?}");
        eprintln!("{} processes in {took:?}", processes.len());
    }
}
