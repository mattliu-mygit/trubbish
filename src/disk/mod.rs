//! How Trubbish reads the machine: one `Disk`, chosen at start. `Direct` reads the files itself, as
//! their owner; `Fake` reads a fixture tree, for tests. Phase 8's `Helper` asks Prompting Time's
//! storage helper, and Phase 5 adds `remove`, which only a confirmed clean can call.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Result;

mod direct;
mod fake;

pub use direct::Direct;
pub use fake::Fake;

pub trait Disk: Send + Sync {
    /// Calls `visit` with each entry beneath `root` and then `root`, each folder after every entry
    /// beneath it, so a scan can total a folder and let go of what's in it as soon as it comes:
    /// never following a link, never crossing to another volume, and reporting each folder it
    /// can't list as `Unreadable` before that folder. Fails only when `root` itself isn't a folder
    /// it can start from.
    fn walk(&self, root: &Path, visit: &mut dyn FnMut(Entry)) -> Result<()>;
    /// The processes working in `path` or holding a file beneath it.
    // Phase 2's in-use checks call it; until then no implementation looks.
    #[allow(dead_code)]
    fn holders(&self, path: &Path) -> Result<Vec<Holder>>;
    /// The free and total space of the volume the home folder is on.
    fn free_space(&self) -> Result<Space>;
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

/// A process working in a folder or holding a file in it.
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // Phase 2's in-use checks build and read it.
pub struct Holder {
    pub pid: u32,
    pub name: String,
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
