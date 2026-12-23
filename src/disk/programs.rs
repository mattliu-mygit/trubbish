//! Finding the programs a clean runs, such as `cargo` or `docker`. A Prompting Time started from
//! the Dock often gives its plugins a PATH of only `/usr/bin:/bin`, so after PATH Trubbish looks
//! where these tools' installers put them.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The folders searched after PATH, in order: cargo's and rustup's, Homebrew's, uv's installer's,
/// Go's, OrbStack's, and Docker Desktop's.
pub fn known_folders(home: &Path) -> Vec<PathBuf> {
    let mut folders = vec![
        home.join(".cargo/bin"),
        PathBuf::from("/opt/homebrew/opt/rustup/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        home.join(".local/bin"),
        PathBuf::from("/usr/local/go/bin"),
        home.join(".orbstack/bin"),
        PathBuf::from("/Applications/Docker.app/Contents/Resources/bin"),
    ];
    // In a debug build, `TRUBBISH_TEST_PROGRAMS` stands for the folders outside the home folder,
    // so a test never finds the machine's own tools.
    if cfg!(debug_assertions)
        && let Some(folder) = std::env::var_os("TRUBBISH_TEST_PROGRAMS")
    {
        folders.retain(|known| known.starts_with(home));
        folders.push(PathBuf::from(folder));
    }
    folders
}

/// Where `name` could be, in the order Trubbish looks: each folder of `path` (PATH's value), then
/// `known`.
pub fn candidates(name: &str, path: Option<&OsStr>, known: &[PathBuf]) -> Vec<PathBuf> {
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|folder| folder.is_absolute())
        .chain(known.iter().cloned())
        .map(|folder| folder.join(name))
        .collect()
}

/// The first of `candidates` that is a program.
pub fn first(name: &str, path: Option<&OsStr>, known: &[PathBuf]) -> Option<PathBuf> {
    candidates(name, path, known).into_iter().find(|candidate| {
        candidate
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    })
}

/// `name` on this process's PATH, else in the known folders.
pub fn find(name: &str, home: &Path) -> Option<PathBuf> {
    first(
        name,
        std::env::var_os("PATH").as_deref(),
        &known_folders(home),
    )
}

/// Words for where `find` looked, for a refusal.
pub fn looked(home: &Path) -> String {
    let folders: Vec<String> = known_folders(home)
        .iter()
        .map(|folder| folder.display().to_string())
        .collect();
    format!("on PATH or in {}", folders.join(", "))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_program_is_found_on_path_then_in_the_known_folders_in_order() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let (on_path, first_known, second_known) =
            (root.join("bin"), root.join("cargo"), root.join("brew"));
        for place in [&on_path, &first_known, &second_known] {
            fs::create_dir_all(place).unwrap();
            let program = place.join("tool");
            fs::write(&program, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Not a program: it can't run.
        fs::write(root.join("bin/plain"), "").unwrap();
        let known = [root.join("absent"), first_known.clone(), second_known];
        assert_eq!(
            first("tool", Some(on_path.as_os_str()), &known),
            Some(on_path.join("tool"))
        );
        assert_eq!(
            first("tool", Some(OsStr::new("/usr/bin:/bin")), &known),
            Some(first_known.join("tool"))
        );
        assert_eq!(first("plain", Some(on_path.as_os_str()), &known), None);
        assert_eq!(first("tool", Some(OsStr::new("")), &[]), None);
    }

    #[test]
    fn the_known_folders_hold_each_tool_s_installers_places() {
        let home = Path::new("/home/me");
        let folders = known_folders(home);
        if std::env::var_os("TRUBBISH_TEST_PROGRAMS").is_none() {
            for wanted in [
                "/home/me/.cargo/bin",
                "/opt/homebrew/opt/rustup/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/home/me/.local/bin",
                "/usr/local/go/bin",
                "/home/me/.orbstack/bin",
                "/Applications/Docker.app/Contents/Resources/bin",
            ] {
                assert!(folders.contains(&PathBuf::from(wanted)), "{wanted}");
            }
        }
        assert_eq!(folders[0], home.join(".cargo/bin"));
    }
}
