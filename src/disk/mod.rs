//! How Trubbish reads the machine: one `Disk`, chosen at start. `Direct` reads the files, the
//! process table, git, and Docker itself, as their owner; `Helper` asks Prompting Time's storage
//! helper, on a cloud instance where Trubbish runs as a user of its own; `Fake` reads a fixture,
//! for tests. `remove` deletes, and takes only a `Confirmed`, which only a clean Matt confirmed
//! makes (`clean.rs`).

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Result;

mod command;
mod direct;
mod docker;
mod fake;
pub mod git;
mod helper;
pub(crate) mod processes;
pub mod programs;
mod remove;
mod sandbox;

pub use direct::Direct;
pub use fake::Fake;
pub use helper::{Helper, held, restore};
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
    /// `walk`, stopping soon after `until`: returns whether it walked everything, and when it
    /// stopped short, the folders it hadn't listed, and those holding them, aren't visited. A
    /// `Disk` that can't stop walks everything.
    fn walk_until(
        &self,
        root: &Path,
        until: std::time::Instant,
        visit: &mut dyn FnMut(Entry),
    ) -> Result<bool> {
        let _ = until;
        self.walk(root, visit).map(|()| true)
    }
    /// The processes running now, from one look at the process table: each one's name, the folder
    /// it works in, and the files it holds open. `Holders::of` then answers for any path, so a scan
    /// reads the table once for all its items rather than once per item; `Helper` reads only the
    /// names and asks the storage helper per path.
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
    /// What is at `path`, not following a link, or None when nothing is: how a clean finds the
    /// markers its kind names, such as the `Cargo.toml` beside `target/` or a checkout's `.git`.
    fn kind_at(&self, path: &Path) -> Result<Option<EntryKind>> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => Ok(Some(EntryKind::Folder)),
            Ok(metadata) if metadata.is_file() => Ok(Some(EntryKind::File)),
            Ok(metadata) if metadata.is_symlink() => Ok(Some(EntryKind::Link)),
            Ok(_) => Ok(Some(EntryKind::Other)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("can't read {}: {error}", path.display())),
        }
    }
    /// The folder at `path` as a clean confirms it: its device and inode now, and with `Helper`
    /// the id the storage helper lists it by, which the helper's `remove` takes. Refuses a link or
    /// a file.
    fn identify(&self, path: &Path) -> Result<Identity> {
        let id = path.display();
        let metadata =
            fs::symlink_metadata(path).map_err(|error| format!("can't read {id}: {error}"))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("{id} is a link now, which Trubbish never follows"));
        }
        if !metadata.is_dir() {
            return Err(format!("{id} isn't a folder"));
        }
        Ok(Identity {
            dev: metadata.dev(),
            ino: metadata.ino(),
            helper: None,
        })
    }
}

/// A folder a clean confirms (`Disk::identify`).
#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub dev: u64,
    pub ino: u64,
    /// The storage helper's id for it, with `Helper`.
    pub helper: Option<String>,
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
    /// Its hard links; a file with more than one is counted once, by `dev` and `ino`. `Helper`
    /// doesn't learn it and gives 2 for every file, so each counts once.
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
    /// With `Helper`: a folder with folders in it more than 256 deep, which the storage helper
    /// measures no further and won't remove, so a clean never offers it or anything holding it.
    /// Its other fields are 0. When the walk went no further either, nothing in it follows, and
    /// the folder's own entry is measured short.
    TooDeep,
    /// With `Helper`: a folder whose name isn't UTF-8, which the storage helper shows with U+FFFD
    /// in place of the bytes it can't show, so it can't be asked for by path; the walk gives it a
    /// name of its own, unique in its folder. Its other fields are 0, and a clean never offers it
    /// or anything in it.
    Unnamed,
    /// With `Helper`: a folder that is, or holds, something Prompting Time keeps, such as its
    /// database, which the storage helper won't remove. Its other fields are 0, and a clean never
    /// offers it.
    Kept,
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

/// The processes running at one moment (`Disk::holders`). `Helper`, which can't look into other
/// users' processes, gives only their names and asks Prompting Time's storage helper, for each
/// path, which processes work in it or hold a file in it (`Ask`).
#[derive(Clone, Default, Deserialize)]
#[serde(from = "Vec<Process>")]
pub struct Holders {
    processes: Vec<Process>,
    ask: Option<Arc<dyn Ask>>,
    /// The processes whose folders and files say nothing of what's in use: this one, and
    /// `without`'s.
    left_out: Vec<u32>,
}

/// Answers which processes work in a path or beneath it, or hold a file at or beneath it, for a
/// `Disk` that can't read every process's folder and files itself.
pub trait Ask: Send + Sync {
    fn holders(&self, path: &Path) -> Result<Vec<Holder>>;
}

impl From<Vec<Process>> for Holders {
    fn from(processes: Vec<Process>) -> Holders {
        Holders {
            processes,
            ask: None,
            left_out: Vec::new(),
        }
    }
}

impl fmt::Debug for Holders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Holders")
            .field("processes", &self.processes)
            .field("asks", &self.ask.is_some())
            .field("left_out", &self.left_out)
            .finish()
    }
}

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
    pub fn new(processes: Vec<Process>) -> Holders {
        Holders::from(processes).without(std::process::id())
    }

    /// These processes by name only, with `ask` answering for each path which work in it or hold
    /// a file in it.
    pub fn asking(mut self, ask: Arc<dyn Ask>) -> Holders {
        for process in &mut self.processes {
            process.cwd = None;
            process.files.clear();
        }
        self.ask = Some(ask);
        self
    }

    /// The processes working in `path` or beneath it, or holding a file at or beneath it, each
    /// once, with the first such folder or file.
    pub fn of(&self, path: &Path) -> Result<Vec<Holder>> {
        if let Some(ask) = &self.ask {
            return Ok(self.kept(ask.holders(path)?));
        }
        Ok(self
            .processes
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
            .collect())
    }

    /// The processes working in `folder` or beneath it.
    pub fn working_in(&self, folder: &Path) -> Result<Vec<Holder>> {
        if let Some(ask) = &self.ask {
            let mut holders = self.kept(ask.holders(folder)?);
            holders.retain(|holder| matches!(holder.how, How::WorksIn(_)));
            return Ok(holders);
        }
        Ok(self
            .processes
            .iter()
            .filter_map(|process| {
                let cwd = process.cwd.as_ref().filter(|cwd| cwd.starts_with(folder))?;
                Some(process.holder(How::WorksIn(cwd.clone())))
            })
            .collect())
    }

    /// These processes less `pid`'s, such as the remover's parent, `trubbish run`, whose scan may
    /// hold folders open in an item it walks.
    pub fn without(mut self, pid: u32) -> Holders {
        self.processes.retain(|process| process.pid != pid);
        self.left_out.push(pid);
        self
    }

    /// The processes whose program is `name`, ignoring case: `codex` finds Codex's app-server.
    pub fn named(&self, name: &str) -> Vec<Holder> {
        self.processes
            .iter()
            .filter(|process| process.name.eq_ignore_ascii_case(name))
            .map(|process| process.holder(How::Runs))
            .collect()
    }

    fn kept(&self, mut holders: Vec<Holder>) -> Vec<Holder> {
        holders.retain(|holder| !self.left_out.contains(&holder.pid));
        holders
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

/// The variable naming the storage helper's socket, `/run/prompting-time/storage-helper.sock`,
/// which Prompting Time sets only for a plugin the user allowed `machine_storage`, on the cloud
/// instance where the helper runs.
const HELPER_SOCKET: &str = "PROMPTING_TIME_STORAGE_HELPER";

pub fn helper_socket() -> Option<PathBuf> {
    std::env::var_os(HELPER_SOCKET)
        .filter(|socket| !socket.is_empty())
        .map(PathBuf::from)
}

/// Whether Prompting Time's storage helper reads and removes for Trubbish (`Helper`).
pub fn on_helper() -> bool {
    helper_socket().is_some()
}

/// The folders the storage helper works beneath, which a scan walks on it: `/data` and `/tmp`. A
/// debug build takes them from `TRUBBISH_TEST_HELPER_ROOTS` instead, for tests. None without the
/// helper.
pub fn helper_roots() -> Option<Vec<PathBuf>> {
    helper_socket()?;
    if cfg!(debug_assertions)
        && let Some(roots) = std::env::var_os("TRUBBISH_TEST_HELPER_ROOTS")
    {
        return Some(std::env::split_paths(&roots).collect());
    }
    Some(vec![PathBuf::from("/data"), PathBuf::from("/tmp")])
}

/// The device of the volume Prompting Time's holding folder is on, `/data`'s, the first folder the
/// storage helper works beneath: it holds only what is on that volume. None without the helper,
/// or when Trubbish can't read it, when the helper's own refusal says so.
pub fn holding_volume() -> Option<u64> {
    let roots = helper_roots()?;
    fs::metadata(roots.first()?)
        .ok()
        .map(|metadata| metadata.dev())
}

/// The `Disk` this process uses: `Helper` when Prompting Time gives it the storage helper, else
/// `Direct` on `home`'s volume. A debug build reads the fixture tree named by `TRUBBISH_TEST_DISK`
/// instead of `Direct`, so the black-box tests never walk a real folder, and with the helper
/// reads what Trubbish's own user would (git, Docker, process names, free space) from it.
pub fn choose(home: &Path) -> Result<Box<dyn Disk>> {
    let fake = match std::env::var_os("TRUBBISH_TEST_DISK") {
        Some(fixture) if cfg!(debug_assertions) => Some(Fake::read(Path::new(&fixture))?),
        _ => None,
    };
    if let Some(socket) = helper_socket() {
        return Ok(Box::new(Helper::new(socket, home, fake)));
    }
    if let Some(fake) = fake {
        return Ok(Box::new(fake));
    }
    Ok(Box::new(Direct::new(home)))
}
