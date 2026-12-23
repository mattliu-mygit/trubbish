//! How Trubbish reads the machine: one `Disk`, chosen at start. `Direct` reads the files, the
//! process table, git, and Docker itself, as their owner; `Fake` reads a fixture, for tests.
//! Phase 8's `Helper` asks Prompting Time's storage helper. `remove` deletes, and takes only a
//! `Confirmed`, which only a clean Matt confirmed makes (`clean.rs`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Result;

mod command;
mod direct;
mod docker;
mod fake;
pub mod git;
mod processes;
pub mod programs;
mod remove;
mod sandbox;

pub use direct::Direct;
pub use fake::Fake;
pub use remove::{
    Event as RemoveEvent, child as remove_child, protected, trash_folder, worktree_admin,
};

use crate::clean::Confirmed;

pub trait Disk: Send + Sync {
    /// Calls `visit` with each entry beneath `root` and then `root`, each folder after every entry
    /// beneath it, so a scan can total a folder and let go of what's in it as soon as it comes:
    /// never following a link, never crossing to another volume, and reporting each folder it
    /// can't list as `Unreadable` before that folder. Fails only when `root` itself isn't a folder
    /// it can start from.
    fn walk(&self, root: &Path, visit: &mut dyn FnMut(Entry)) -> Result<()>;
    /// The processes running now, from one look at the process table: each one's name, the folder
    /// it works in, and the files it holds open. `Holders::of` then answers for any path, so a scan
    /// reads the table once for all its items rather than once per item.
    fn holders(&self) -> Result<Holders>;
    /// What `git` says of the checkout at `folder` that deleting it would lose. `main` is a main
    /// checkout, whose `.git` holds every branch, rather than a linked worktree.
    fn git(&self, folder: &Path, main: bool) -> Result<GitState>;
    /// Docker's volumes, images, build cache, and containers; None when Docker isn't installed or
    /// its daemon isn't running, which Trubbish learns without starting it.
    fn docker(&self) -> Result<Option<Docker>>;
    /// The free and total space of the volume the home folder is on.
    fn free_space(&self) -> Result<Space>;
    /// Removes the items of a request Matt confirmed, calling `progress` with each step and each
    /// item's end. Fails only when the remover couldn't run at all, such as with no sandbox for
    /// it; an item that fails or is skipped is an event.
    fn remove(&self, request: &Confirmed, progress: &mut dyn FnMut(RemoveEvent)) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: EntryKind,
    /// The bytes deleting it would free: APFS's private size, which leaves out blocks it shares
    /// with a clone or a snapshot; where the volume doesn't report that, the same as `blocks`.
    pub private: u64,
    /// The bytes it takes on disk, `st_blocks × 512`, what `du` counts.
    pub blocks: u64,
    pub dev: u64,
    pub ino: u64,
    /// Its hard links; a file with more than one is counted once, by `dev` and `ino`.
    pub nlink: u32,
    /// Last modified, in seconds since 1970.
    pub mtime: i64,
    /// APFS's clone ID and how many full clones share its blocks, where the volume reports them.
    // Phase 4's selection totals read it: a clone family's blocks are freed only when every clone
    // is selected.
    #[allow(dead_code)]
    pub clone: Option<(u64, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    File,
    Link,
    /// A socket, pipe, or device.
    Other,
    /// A folder Trubbish couldn't list, such as one macOS keeps from apps without Full Disk
    /// Access; its other fields are 0, and the folder's own entry follows.
    Unreadable,
}

/// A process as the in-use checks see it: its name, the folder it works in, and the files it
/// holds open. A process another user runs, which Trubbish can't look into, is left out.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Process {
    pub pid: u32,
    /// Its program's name, such as `cargo` or `uv`.
    pub name: String,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub files: Vec<PathBuf>,
}

/// The processes running at one moment (`Disk::holders`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct Holders(Vec<Process>);

/// A process working in a folder, holding a file in it, or running a tool's program.
#[derive(Clone, Debug, PartialEq)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    pub how: How,
}

#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// It works in this folder.
    WorksIn(PathBuf),
    /// It holds this file open.
    Holds(PathBuf),
    /// It runs.
    Runs,
}

impl Holders {
    /// Leaves out this process, whose own working folder and files say nothing of what's in use.
    pub fn new(mut processes: Vec<Process>) -> Holders {
        processes.retain(|process| process.pid != std::process::id());
        Holders(processes)
    }

    /// The processes working in `path` or beneath it, or holding a file at or beneath it, each
    /// once, with the first such folder or file.
    pub fn of(&self, path: &Path) -> Vec<Holder> {
        self.0
            .iter()
            .filter_map(|process| {
                let how =
                    if let Some(cwd) = process.cwd.as_ref().filter(|cwd| cwd.starts_with(path)) {
                        How::WorksIn(cwd.clone())
                    } else {
                        How::Holds(
                            process
                                .files
                                .iter()
                                .find(|file| file.starts_with(path))?
                                .clone(),
                        )
                    };
                Some(process.holder(how))
            })
            .collect()
    }

    /// The processes working in `folder` or beneath it.
    pub fn working_in(&self, folder: &Path) -> Vec<Holder> {
        self.0
            .iter()
            .filter_map(|process| {
                let cwd = process.cwd.as_ref().filter(|cwd| cwd.starts_with(folder))?;
                Some(process.holder(How::WorksIn(cwd.clone())))
            })
            .collect()
    }

    /// These processes less `pid`'s, such as the remover's parent, `trubbish run`, whose scan may
    /// hold folders open in an item it walks.
    pub fn without(mut self, pid: u32) -> Holders {
        self.0.retain(|process| process.pid != pid);
        self
    }

    /// The processes whose program is `name`, ignoring case: `codex` finds Codex's app-server.
    pub fn named(&self, name: &str) -> Vec<Holder> {
        self.0
            .iter()
            .filter(|process| process.name.eq_ignore_ascii_case(name))
            .map(|process| process.holder(How::Runs))
            .collect()
    }
}

impl Process {
    fn holder(&self, how: How) -> Holder {
        Holder {
            pid: self.pid,
            name: self.name.clone(),
            how,
        }
    }
}

/// What deleting a checkout would lose that git holds nowhere else.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct GitState {
    /// Files `git status` lists: changed, staged, or untracked and not ignored.
    pub uncommitted: u32,
    /// Commits no remote-tracking branch holds: in HEAD, or for a main checkout in any branch,
    /// tag, or stash.
    pub unpushed: u32,
    /// Of those, the commits of a detached HEAD that no branch holds either, which deleting the
    /// worktree leaves to git's garbage collection.
    pub unheld: u32,
}

/// What Docker holds, from `docker system df -v` and `docker ps -a`. Its data lives in Docker's
/// own disk (on a Mac, OrbStack's or Docker Desktop's disk image), not in the folders a scan walks.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Docker {
    pub volumes: Vec<Volume>,
    pub images: Vec<Image>,
    pub build_cache: Option<BuildCache>,
    pub containers: Vec<Container>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Volume {
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Image {
    pub id: String,
    /// `repository:tag`, or the ID's start for an image with no tag.
    pub name: String,
    /// What it takes, layers it shares with other images included.
    pub size: u64,
    /// What removing it frees: the layers only it uses.
    pub unique: u64,
    /// When it was made, seconds since 1970.
    pub created: i64,
    /// The containers made from it, running or stopped.
    pub containers: u32,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BuildCache {
    pub size: u64,
    /// A build uses part of it now.
    pub in_use: bool,
    /// When a build last used it, seconds since 1970.
    pub last_used: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Container {
    pub name: String,
    pub running: bool,
    /// What it mounts: volume names, and the folders and files of bind mounts.
    pub mounts: Vec<String>,
}

/// A volume's size and free space, in bytes. `free` is what a user can write (`f_bavail`); on
/// macOS it leaves out purgeable space, which the system frees when it needs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct Space {
    #[ts(type = "number")]
    pub total: u64,
    #[ts(type = "number")]
    pub free: u64,
}

/// The `Disk` this process uses: `Direct` on `home`'s volume. A debug build reads the fixture tree
/// named by `TRUBBISH_TEST_DISK` instead, so the black-box tests never walk a real folder.
pub fn choose(home: &Path) -> Result<Box<dyn Disk>> {
    if cfg!(debug_assertions)
        && let Some(fixture) = std::env::var_os("TRUBBISH_TEST_DISK")
    {
        return Ok(Box::new(Fake::read(Path::new(&fixture))?));
    }
    Ok(Box::new(Direct::new(home)))
}
