//! A `Disk` over a fixture, for tests: a JSON list of entries, each with its path and sizes, the
//! volume's space, and what the in-use checks read: the processes, each checkout's git state, and
//! Docker.
//!
//! ```json
//! {"space": {"total": 1000, "free": 400},
//!  "entries": [{"path": "/home", "kind": "folder"},
//!              {"path": "/home/a.bin", "kind": "file", "private": 10, "blocks": 30},
//!              {"path": "/home/b.bin", "kind": "file", "private": 0, "blocks": 30, "ino": 7, "nlink": 2},
//!              {"path": "/home/Photos", "kind": "unreadable"}],
//!  "processes": [{"pid": 7, "name": "cargo", "cwd": "/home/app", "files": ["/home/app/target/debug/.cargo-lock"]}],
//!  "git": {"/home/app": {"uncommitted": 2, "unpushed": 0, "unheld": 0}},
//!  "docker": {"volumes": [{"name": "app_db", "size": 4000}],
//!             "containers": [{"name": "app-db-1", "running": true, "mounts": ["app_db"]}]}}
//! ```
//!
//! An `unreadable` entry is a folder that gives an `Unreadable` entry, then its own. A checkout
//! missing from `git` fails as git would outside one, and no `docker` is Docker not installed.
//! `remove` deletes real files, through the sandboxed remover, so a test cleans folders it made.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{Disk, Docker, Entry, EntryKind, GitState, Holders, RemoveEvent, Space};
use crate::Result;
use crate::clean::Confirmed;

#[derive(Deserialize)]
pub struct Fake {
    #[serde(default)]
    space: Space,
    entries: Vec<FakeEntry>,
    #[serde(default)]
    processes: Holders,
    #[serde(default)]
    git: HashMap<PathBuf, GitState>,
    #[serde(default)]
    docker: Option<Docker>,
}

#[derive(Deserialize)]
struct FakeEntry {
    path: PathBuf,
    kind: FakeKind,
    #[serde(default)]
    private: u64,
    #[serde(default)]
    blocks: u64,
    #[serde(default = "one")]
    dev: u64,
    /// None gives each entry an inode of its own; give two the same one, with `nlink`, for a hard
    /// link.
    ino: Option<u64>,
    #[serde(default = "one")]
    nlink: u32,
    #[serde(default)]
    mtime: i64,
    clone: Option<(u64, u32)>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FakeKind {
    Folder,
    File,
    Link,
    Unreadable,
}

fn one<T: From<u8>>() -> T {
    T::from(1)
}

impl Fake {
    pub fn from_json(text: &str) -> Result<Fake> {
        serde_json::from_str(text)
            .map_err(|error| format!("the fake disk is not a fixture: {error}"))
    }

    pub fn read(path: &Path) -> Result<Fake> {
        let text = fs::read_to_string(path)
            .map_err(|error| format!("can't read {}: {error}", path.display()))?;
        Fake::from_json(&text)
    }
}

impl Disk for Fake {
    fn walk(&self, root: &Path, visit: &mut dyn FnMut(Entry)) -> Result<()> {
        if !self
            .entries
            .iter()
            .any(|entry| entry.path == root && matches!(entry.kind, FakeKind::Folder))
        {
            return Err(format!("{} is not a folder", root.display()));
        }
        // Deepest first, so each folder comes after everything beneath it, as `Disk::walk` says.
        let mut entries: Vec<(usize, &FakeEntry)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.path.starts_with(root))
            .collect();
        entries.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.path.components().count()));
        for (index, entry) in entries {
            if let FakeKind::Unreadable = entry.kind {
                visit(Entry {
                    path: entry.path.clone(),
                    kind: EntryKind::Unreadable,
                    private: 0,
                    blocks: 0,
                    dev: 0,
                    ino: 0,
                    nlink: 0,
                    mtime: 0,
                    clone: None,
                });
            }
            visit(Entry {
                path: entry.path.clone(),
                kind: match entry.kind {
                    FakeKind::Folder => EntryKind::Folder,
                    FakeKind::File => EntryKind::File,
                    FakeKind::Link => EntryKind::Link,
                    // Its Unreadable entry came just before.
                    FakeKind::Unreadable => EntryKind::Folder,
                },
                private: entry.private,
                blocks: entry.blocks,
                dev: entry.dev,
                ino: entry.ino.unwrap_or(1_000_000 + index as u64),
                nlink: entry.nlink,
                mtime: entry.mtime,
                clone: entry.clone,
            });
        }
        Ok(())
    }

    fn holders(&self) -> Result<Holders> {
        Ok(self.processes.clone())
    }

    fn git(&self, folder: &Path, _main: bool) -> Result<GitState> {
        self.git
            .get(folder)
            .cloned()
            .ok_or_else(|| format!("git: {} is not a git repository", folder.display()))
    }

    fn docker(&self) -> Result<Option<Docker>> {
        Ok(self.docker.clone())
    }

    fn free_space(&self) -> Result<Space> {
        Ok(self.space)
    }

    /// Removes the real files through the same sandboxed remover as `Direct`, so tests run it on
    /// temporary folders; the remover's checks read this fixture, as the scan's did.
    fn remove(&self, request: &Confirmed, progress: &mut dyn FnMut(RemoveEvent)) -> Result<()> {
        let home = crate::run::home()?;
        super::remove::sandboxed(request, &home, progress)
    }
}
