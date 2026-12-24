//! The Keep list: items Trubbish must never offer, each with why. It has two parts:
//!
//! - `<state>/keep.json`, which the `keep` and `unkeep` actions write: from the page, and in Phase 6
//!   from Trubbish's agent.
//! - `$XDG_CONFIG_HOME/trubbish/keep` (default `~/.config/trubbish/keep`), a plain file any other
//!   agent or person appends to, one entry per line: a path, then ` # ` and why, such as
//!   `/tmp/review-pr-12 # session x reviews PR 12 here`. `~/` starts at the home folder; a line
//!   starting with `#` and an empty line are skipped. Trubbish only reads it.
//!
//! An entry keeps the item at its path, any item beneath it, and any item holding it, since
//! deleting a folder deletes what's in it: keeping `/tmp/wt/notes` keeps the worktree `/tmp/wt`.
//! A Docker item is kept by its ID, such as `docker:volume:app_db`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::Result;

/// The keep file in Trubbish's state folder.
pub const FILE: &str = "keep.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// An absolute path, or a Docker item's ID.
    pub path: String,
    pub why: String,
    /// RFC 3339; empty for the shared file's lines.
    #[serde(default)]
    pub added_at: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    entries: Vec<Entry>,
}

/// Both parts of the Keep list, and each line of the shared file Trubbish couldn't read.
#[derive(Clone, Debug, Default)]
pub struct Keep {
    pub entries: Vec<Entry>,
    pub problems: Vec<String>,
}

impl Keep {
    /// Why the Keep list keeps the item `id`, or None.
    pub fn why(&self, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| keeps(&entry.path, id))
            .map(|entry| entry.why.as_str())
    }
}

fn keeps(entry: &str, id: &str) -> bool {
    if entry.starts_with("docker:") || id.starts_with("docker:") {
        return entry == id;
    }
    let (entry, id) = (Path::new(entry), Path::new(id));
    entry.starts_with(id) || id.starts_with(entry)
}

/// The shared keep file: `$XDG_CONFIG_HOME/trubbish/keep`, else `~/.config/trubbish/keep`.
pub fn shared_file(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("trubbish/keep")
}

/// keep.json in `state` and the shared file `shared` (`shared_file`).
pub fn load(state: &Path, home: &Path, shared: &Path) -> Result<Keep> {
    let mut keep = Keep {
        entries: saved(state)?.entries,
        problems: Vec::new(),
    };
    let text = match fs::read_to_string(shared) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("can't read {}: {error}", shared.display())),
    };
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (path, why) = line.split_once(" # ").unwrap_or((line, ""));
        match absolute(path.trim(), home) {
            Some(path) => keep.entries.push(Entry {
                path,
                why: match why.trim() {
                    "" => format!("on {}", shared.display()),
                    why => why.to_owned(),
                },
                added_at: String::new(),
            }),
            None => keep.problems.push(format!(
                "{} line {}: {path:?} isn't an absolute path or ~/…",
                shared.display(),
                at + 1
            )),
        }
    }
    Ok(keep)
}

fn saved(state: &Path) -> Result<Saved> {
    let path = state.join(FILE);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("{} is not a keep list: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(error) => Err(format!("can't read {}: {error}", path.display())),
    }
}

fn save(state: &Path, saved: &Saved) -> Result<()> {
    let path = state.join(FILE);
    let text = serde_json::to_string_pretty(saved).expect("a keep list is JSON");
    eevee_os::fs::write_atomic(&path, format!("{text}\n").as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", path.display()))
}

/// `path` as items name it: a Docker ID as is; else absolute, `~/` from `home`, and its links
/// resolved as far as it exists, so `/tmp/x` on macOS is `/private/tmp/x` as the scan finds it.
/// None when it's neither.
pub fn absolute(path: &str, home: &Path) -> Option<String> {
    if path.starts_with("docker:") {
        return Some(path.to_owned());
    }
    let path = match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if path == "~" => home.to_owned(),
        None => PathBuf::from(path),
    };
    if !path.is_absolute() {
        return None;
    }
    // The longest part that exists, resolved, with the rest as given.
    let mut rest = Vec::new();
    let mut existing = path.as_path();
    let resolved = loop {
        if let Ok(resolved) = fs::canonicalize(existing) {
            break resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            _ => break existing.to_owned(),
        }
    };
    let full = rest
        .iter()
        .rev()
        .fold(resolved, |path, name| path.join(name));
    Some(full.display().to_string())
}

/// `keep <path> --why <text>`: adds `path` to keep.json, or changes its reason.
pub fn add(state: &Path, home: &Path, path: &str, why: &str) -> Result<String> {
    let path = absolute(path, home).ok_or_else(|| {
        format!("{path} isn't an absolute path, a ~/ path, or a Docker item's ID")
    })?;
    let why = why.trim();
    if why.is_empty() {
        return Err("say why to keep it with --why".into());
    }
    let mut saved = saved(state)?;
    saved.entries.retain(|entry| entry.path != path);
    saved.entries.push(Entry {
        path: path.clone(),
        why: why.to_owned(),
        added_at: Timestamp::now().to_string(),
    });
    save(state, &saved)?;
    Ok(format!("Trubbish keeps {path}: {why}"))
}

/// `unkeep <path>`: takes `path` off keep.json. A path only the shared file names stays: that file
/// is the other agents', so Trubbish says which line to remove.
pub fn remove(state: &Path, home: &Path, shared: &Path, path: &str) -> Result<String> {
    let path = absolute(path, home).ok_or_else(|| {
        format!("{path} isn't an absolute path, a ~/ path, or a Docker item's ID")
    })?;
    let mut saved = saved(state)?;
    let before = saved.entries.len();
    saved.entries.retain(|entry| entry.path != path);
    if saved.entries.len() < before {
        save(state, &saved)?;
        return Ok(format!("Trubbish no longer keeps {path}"));
    }
    let on_shared = load(state, home, shared)?
        .entries
        .iter()
        .any(|entry| entry.path == path);
    if on_shared {
        Err(format!(
            "{path} is on {}, which other agents write; remove its line there",
            shared.display()
        ))
    } else {
        Err(format!("{path} isn't on the Keep list"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_keeps_its_path_what_is_beneath_it_and_what_holds_it() {
        assert!(keeps("/tmp/wt", "/tmp/wt"));
        assert!(keeps("/tmp/wt", "/tmp/wt/node_modules"));
        assert!(keeps("/tmp/wt/notes", "/tmp/wt"));
        assert!(!keeps("/tmp/wt", "/tmp/wt-2"));
        assert!(keeps("docker:volume:db", "docker:volume:db"));
        assert!(!keeps("/tmp", "docker:volume:db"));
    }

    #[test]
    fn keep_json_and_the_shared_file_both_keep() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let (state, home) = (root.join("state"), root.join("home"));
        let shared = home.join(".config/trubbish/keep");
        fs::create_dir_all(shared.parent().unwrap()).unwrap();
        fs::write(
            &shared,
            "# kept by other sessions\n\n~/review-pr-12 # session x reviews PR 12 here\n/no-reason\nrelative/path\n",
        )
        .unwrap();
        add(&state, &home, "docker:volume:db", "local data").unwrap();
        let keep = load(&state, &home, &shared).unwrap();
        let home_text = home.display().to_string();
        assert_eq!(keep.why("docker:volume:db"), Some("local data"));
        assert_eq!(
            keep.why(&format!("{home_text}/review-pr-12/target")),
            Some("session x reviews PR 12 here")
        );
        assert!(keep.why("/no-reason").unwrap().starts_with("on "));
        assert_eq!(keep.problems.len(), 1, "{:?}", keep.problems);
        assert!(add(&state, &home, "x", "why").is_err());
        assert!(add(&state, &home, "/x", " ").is_err());

        let unkept =
            remove(&state, &home, &shared, &format!("{home_text}/review-pr-12")).unwrap_err();
        assert!(unkept.contains("which other agents write"), "{unkept}");
        remove(&state, &home, &shared, "docker:volume:db").unwrap();
        assert_eq!(
            load(&state, &home, &shared)
                .unwrap()
                .why("docker:volume:db"),
            None
        );
    }

    /// examples/keep, the shared file's example, reads with no problem: each entry, a `~/` path
    /// and a Docker item among them, with its reason.
    #[test]
    fn the_example_keep_file_reads_every_entry() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let (state, home) = (root.join("state"), root.join("home"));
        let shared = root.join("keep");
        fs::write(&shared, include_str!("../examples/keep")).unwrap();
        let keep = load(&state, &home, &shared).unwrap();
        assert_eq!(keep.problems, Vec::<String>::new());
        assert_eq!(keep.entries.len(), 4, "{:?}", keep.entries);
        assert!(
            keep.entries
                .iter()
                .all(|entry| !entry.why.starts_with("on "))
        );
        assert_eq!(
            keep.why(&format!("{}/scratch/benchmarks", home.display())),
            Some("baseline results")
        );
        assert_eq!(
            keep.why("docker:volume:app_db"),
            Some("local database for the app's tests")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_tmp_path_reads_as_the_scan_finds_it() {
        assert_eq!(
            absolute("/tmp/surely-not-here/x", Path::new("/home")).unwrap(),
            "/private/tmp/surely-not-here/x"
        );
    }
}
