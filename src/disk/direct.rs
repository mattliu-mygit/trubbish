//! The `Disk` that reads the files itself, as their owner. It lists folders on a few threads, one
//! read per folder: on macOS `getattrlistbulk`, which returns every entry's attributes at once,
//! APFS's private size and clone ID among them; elsewhere, and for a folder whose volume refuses
//! `getattrlistbulk`, `read_dir` and `lstat` per entry, where `st_blocks × 512` stands in for
//! private size. It never follows a link: links are entries of their own, and a folder is opened
//! with `O_NOFOLLOW`. It never crosses to another volume: a folder whose device isn't the root's is
//! left unlisted.

use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, mpsc};
use std::thread;
use std::time::Instant;

use super::{Disk, Docker, Entry, EntryKind, GitState, Holders, RemoveEvent, Space};
use crate::Result;
use crate::clean::Confirmed;

pub struct Direct {
    /// A folder on the volume `free_space` reports.
    home: PathBuf,
}

impl Direct {
    pub fn new(home: &Path) -> Direct {
        Direct {
            home: home.to_owned(),
        }
    }
}

impl Disk for Direct {
    fn walk(&self, root: &Path, visit: &mut dyn FnMut(Entry)) -> Result<()> {
        let metadata = fs::symlink_metadata(root)
            .map_err(|error| format!("can't read {}: {error}", root.display()))?;
        if !metadata.is_dir() {
            return Err(format!("{} is not a folder", root.display()));
        }
        #[cfg(target_os = "macos")]
        bulk::never_download();
        walk_folders(
            entry_of(root.to_owned(), &metadata),
            metadata.dev(),
            None,
            visit,
        );
        Ok(())
    }

    /// Lists no folder once `until` passed, so a walk of a large folder ends soon after.
    fn walk_until(
        &self,
        root: &Path,
        until: Instant,
        visit: &mut dyn FnMut(Entry),
    ) -> Result<bool> {
        let metadata = fs::symlink_metadata(root)
            .map_err(|error| format!("can't read {}: {error}", root.display()))?;
        if !metadata.is_dir() {
            return Err(format!("{} is not a folder", root.display()));
        }
        #[cfg(target_os = "macos")]
        bulk::never_download();
        let entry = entry_of(root.to_owned(), &metadata);
        Ok(walk_folders(entry, metadata.dev(), Some(until), visit))
    }

    fn holders(&self) -> Result<Holders> {
        Ok(Holders::new(super::processes::list()))
    }

    fn git(&self, folder: &Path, main: bool) -> Result<GitState> {
        super::git::state(folder, main)
    }

    fn docker(&self) -> Result<Option<Docker>> {
        super::docker::read(&self.home)
    }

    fn free_space(&self) -> Result<Space> {
        free_space(&self.home).map_err(|error| {
            format!(
                "can't read the free space of {}: {error}",
                self.home.display()
            )
        })
    }

    /// Starts `trubbish remove` in a sandbox made for the request (`remove.rs`).
    fn remove(&self, request: &Confirmed, progress: &mut dyn FnMut(RemoveEvent)) -> Result<()> {
        super::remove::sandboxed(request, &self.home, progress)
    }
}

/// How many folders are listed at once. Listing is mostly the kernel reading metadata, which a
/// few threads overlap. On an 18-core Mac, a home folder of 6 million files plus /private/tmp
/// scanned in 125 s on 4 threads (320 s of CPU), 101 s on 8 (530 s), and 111 s on 16: 4 keeps a
/// background scan from taking most of the machine. Revisit if Scan now feels slow.
fn threads() -> usize {
    thread::available_parallelism().map_or(4, |count| count.get().min(4))
}

/// The folders waiting to be listed, how many are being listed now, and each folder listed or
/// waiting whose entry isn't given yet, since something beneath it isn't done.
struct Work {
    folders: Vec<(PathBuf, usize)>,
    busy: usize,
    open: Vec<Option<Open>>,
    /// Free places in `open`.
    free: Vec<usize>,
}

/// A folder whose entry waits until its own listing and every folder in it are done.
struct Open {
    entry: Entry,
    parent: Option<usize>,
    remaining: usize,
}

impl Work {
    /// Queues `entry`'s folder for listing; its parent waits for it.
    fn add(&mut self, entry: Entry, parent: Option<usize>) {
        let path = entry.path.clone();
        let open = Some(Open {
            entry,
            parent,
            remaining: 1,
        });
        let at = match self.free.pop() {
            Some(at) => {
                self.open[at] = open;
                at
            }
            None => {
                self.open.push(open);
                self.open.len() - 1
            }
        };
        if let Some(parent) = parent {
            self.open[parent]
                .as_mut()
                .expect("a parent stays open")
                .remaining += 1;
        }
        self.folders.push((path, at));
    }

    /// Counts one part of folder `at` done, and moves the entries of the folders that are done
    /// now into `done`, each before its parent's.
    fn finish(&mut self, mut at: usize, done: &mut Vec<Entry>) {
        loop {
            let open = self.open[at]
                .as_mut()
                .expect("a folder stays open until done");
            open.remaining -= 1;
            if open.remaining > 0 {
                return;
            }
            let open = self.open[at].take().expect("checked above");
            self.free.push(at);
            done.push(open.entry);
            match open.parent {
                Some(parent) => at = parent,
                None => return,
            }
        }
    }
}

/// Lists `root` and every folder beneath it on `threads()` threads, and calls `visit` with each
/// entry on this thread, a folder's once everything beneath it was visited.
///
/// A folder's other entries are sent before its listing counts as done, and the folders that are
/// done are sent while holding the lock, so no folder's entry overtakes one beneath it.
///
/// With `until`, no folder is listed once it passed, and the folders left unlisted, and those
/// holding them, are never visited; returns whether every folder was listed.
fn walk_folders(
    root: Entry,
    dev: u64,
    until: Option<Instant>,
    visit: &mut dyn FnMut(Entry),
) -> bool {
    let work = Mutex::new(Work {
        folders: Vec::new(),
        busy: 0,
        open: Vec::new(),
        free: Vec::new(),
    });
    work.lock().expect("not shared yet").add(root, None);
    let ready = Condvar::new();
    let (send, receive) = mpsc::sync_channel::<Vec<Entry>>(64);
    thread::scope(|scope| {
        for _ in 0..threads() {
            let send = send.clone();
            let (work, ready) = (&work, &ready);
            scope.spawn(move || {
                while let Some((folder, at)) = take(work, ready, until) {
                    let mut listing = Listing {
                        folders: Vec::new(),
                        others: Vec::new(),
                        send: &send,
                    };
                    list(&folder, dev, &mut listing);
                    listing.flush();
                    let mut work = work.lock().expect("no lister panics holding the lock");
                    for entry in listing.folders {
                        work.add(entry, Some(at));
                    }
                    let mut done = Vec::new();
                    work.finish(at, &mut done);
                    work.busy -= 1;
                    if !done.is_empty() {
                        let _ = send.send(done);
                    }
                    drop(work);
                    ready.notify_all();
                }
            });
        }
        drop(send);
        for entries in receive {
            entries.into_iter().for_each(&mut *visit);
        }
    });
    work.into_inner()
        .expect("no lister panics holding the lock")
        .folders
        .is_empty()
}

/// The next folder to list with its place in `Work::open`, or None once none waits and none is
/// being listed, which could add more, or once `until` passed.
fn take(work: &Mutex<Work>, ready: &Condvar, until: Option<Instant>) -> Option<(PathBuf, usize)> {
    let mut work = work.lock().expect("no lister panics holding the lock");
    loop {
        if until.is_some_and(|until| Instant::now() >= until) {
            return None;
        }
        if let Some(folder) = work.folders.pop() {
            work.busy += 1;
            return Some(folder);
        }
        if work.busy == 0 {
            return None;
        }
        work = ready.wait(work).expect("no lister panics holding the lock");
    }
}

/// A folder's entries as they're read: its folders, kept for `Work`, and its other entries, sent
/// on in parts, so a folder of half a million files (one home folder held one) is never held
/// whole.
struct Listing<'a> {
    folders: Vec<Entry>,
    others: Vec<Entry>,
    send: &'a mpsc::SyncSender<Vec<Entry>>,
}

impl Listing<'_> {
    const PART: usize = 4096;

    fn push(&mut self, entry: Entry) {
        if entry.kind == EntryKind::Folder {
            self.folders.push(entry);
        } else {
            self.others.push(entry);
            if self.others.len() >= Self::PART {
                self.flush();
            }
        }
    }

    fn flush(&mut self) {
        if !self.others.is_empty() {
            // The receiver lives until every lister returns.
            let _ = self.send.send(std::mem::take(&mut self.others));
        }
    }
}

/// Gives `listing` the entries of `folder`: none when it is gone, became a link, or is on another
/// volume than `dev`, and one `Unreadable` entry when it can't be listed.
fn list(folder: &Path, dev: u64, listing: &mut Listing) {
    #[cfg(target_os = "macos")]
    if bulk::list(folder, dev, listing) {
        return;
    }
    list_portable(folder, dev, listing);
}

fn list_portable(folder: &Path, dev: u64, listing: &mut Listing) {
    match fs::symlink_metadata(folder) {
        Ok(metadata) if metadata.is_dir() && metadata.dev() == dev => {}
        Ok(_) => return,
        Err(error) => return gone_or_unreadable(folder, &error, listing),
    }
    let items = match fs::read_dir(folder) {
        Ok(items) => items,
        Err(error) => return gone_or_unreadable(folder, &error, listing),
    };
    for item in items.flatten() {
        let path = item.path();
        // An entry removed since the listing is skipped.
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            listing.push(entry_of(path, &metadata));
        }
    }
}

fn gone_or_unreadable(folder: &Path, error: &io::Error, listing: &mut Listing) {
    if error.kind() != io::ErrorKind::NotFound {
        listing.push(unreadable(folder.to_owned()));
    }
}

fn unreadable(path: PathBuf) -> Entry {
    Entry {
        path,
        kind: EntryKind::Unreadable,
        private: 0,
        blocks: 0,
        dev: 0,
        ino: 0,
        nlink: 0,
        mtime: 0,
        clone: None,
    }
}

/// An entry from `lstat`, with `st_blocks × 512` as its private size too.
fn entry_of(path: PathBuf, metadata: &Metadata) -> Entry {
    let kind = metadata.file_type();
    let blocks = metadata.blocks() * 512;
    Entry {
        path,
        kind: if kind.is_dir() {
            EntryKind::Folder
        } else if kind.is_file() {
            EntryKind::File
        } else if kind.is_symlink() {
            EntryKind::Link
        } else {
            EntryKind::Other
        },
        private: blocks,
        blocks,
        dev: metadata.dev(),
        ino: metadata.ino(),
        nlink: u32::try_from(metadata.nlink()).unwrap_or(u32::MAX),
        mtime: metadata.mtime(),
        clone: None,
    }
}

// statvfs's fields are u32 on some Linux targets and u64 on others.
#[cfg_attr(not(target_os = "macos"), allow(clippy::useless_conversion))]
pub(super) fn free_space(path: &Path) -> io::Result<Space> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    {
        let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: path is NUL-terminated and stats is written by statfs before it is read.
        if unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let stats = unsafe { stats.assume_init() };
        let block = u64::from(stats.f_bsize);
        Ok(Space {
            total: stats.f_blocks * block,
            free: stats.f_bavail * block,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: path is NUL-terminated and stats is written by statvfs before it is read.
        if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let stats = unsafe { stats.assume_init() };
        let block = u64::from(stats.f_frsize);
        Ok(Space {
            total: u64::from(stats.f_blocks) * block,
            free: u64::from(stats.f_bavail) * block,
        })
    }
}

/// `getattrlistbulk`, which lists a folder with each entry's attributes in a few calls, including
/// APFS's private size (`ATTR_CMNEXT_PRIVATESIZE`: "the number of bytes that are not trapped
/// inside a clone or snapshot, and which would be freed immediately if the file were deleted",
/// getattrlist(2)) and the clone ID and count of full clones.
#[cfg(target_os = "macos")]
mod bulk {
    use std::ffi::{CString, c_int, c_void};
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{Entry, EntryKind, Listing, gone_or_unreadable};

    // sys/attr.h. libc lacks some of these, so all are here, beside the order they're read in.
    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_CMN_NAME: u32 = 0x0000_0001;
    const ATTR_CMN_DEVID: u32 = 0x0000_0002;
    const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
    const ATTR_CMN_MODTIME: u32 = 0x0000_0400;
    const ATTR_CMN_FILEID: u32 = 0x0200_0000;
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
    const ATTR_FILE_LINKCOUNT: u32 = 0x0000_0001;
    const ATTR_FILE_ALLOCSIZE: u32 = 0x0000_0004;
    const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;
    const ATTR_CMNEXT_CLONEID: u32 = 0x0000_0100;
    const ATTR_CMNEXT_CLONE_REFCNT: u32 = 0x0000_1000;
    /// Reads the fork attributes as the extended common ones (`ATTR_CMNEXT_*`).
    const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x0000_0020;
    // sys/vnode.h's enum vtype.
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VLNK: u32 = 5;
    // sys/resource.h.
    const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: c_int = 3;
    const IOPOL_SCOPE_PROCESS: c_int = 0;
    const IOPOL_MATERIALIZE_DATALESS_FILES_OFF: c_int = 1;

    unsafe extern "C" {
        fn setiopolicy_np(iotype: c_int, scope: c_int, policy: c_int) -> c_int;
    }

    /// The buffer one call fills; a folder with more entries takes more calls.
    const BUFFER: usize = 256 * 1024;

    /// Makes this process's reads of a folder or file whose contents are in iCloud fail rather than
    /// download them, so a scan never fills the disk it measures. Such a folder shows as Not
    /// readable.
    pub fn never_download() {
        // SAFETY: setiopolicy_np takes three integers and changes only this process's policy.
        unsafe {
            setiopolicy_np(
                IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                IOPOL_SCOPE_PROCESS,
                IOPOL_MATERIALIZE_DATALESS_FILES_OFF,
            );
        }
    }

    /// Lists `folder` as `super::list` says, or returns false, having given nothing, when its
    /// volume doesn't support `getattrlistbulk`, for `read_dir` to list it instead.
    pub fn list(folder: &Path, dev: u64, listing: &mut Listing) -> bool {
        let Ok(path) = CString::new(folder.as_os_str().as_bytes()) else {
            return false;
        };
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: path is NUL-terminated.
        let fd = unsafe { libc::open(path.as_ptr(), flags) };
        if fd < 0 {
            let error = io::Error::last_os_error();
            // ELOOP or ENOTDIR: it became a link or a file since its folder was listed.
            if !matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
                gone_or_unreadable(folder, &error, listing);
            }
            return true;
        }
        // SAFETY: open returned a new descriptor, which nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fd is open, and stat is written by fstat before it is read.
        if unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            gone_or_unreadable(folder, &io::Error::last_os_error(), listing);
            return true;
        }
        // A volume mounted here: the listing that found this folder gave the device beneath it.
        if unsafe { stat.assume_init() }.st_dev as u64 != dev {
            return true;
        }
        let mut request = libc::attrlist {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS
                | ATTR_CMN_ERROR
                | ATTR_CMN_NAME
                | ATTR_CMN_DEVID
                | ATTR_CMN_OBJTYPE
                | ATTR_CMN_MODTIME
                | ATTR_CMN_FILEID,
            volattr: 0,
            dirattr: 0,
            fileattr: ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE,
            forkattr: ATTR_CMNEXT_PRIVATESIZE | ATTR_CMNEXT_CLONEID | ATTR_CMNEXT_CLONE_REFCNT,
        };
        let mut buffer = vec![0u8; BUFFER];
        let mut read_any = false;
        loop {
            // SAFETY: request and buffer outlive the call, which writes at most BUFFER bytes.
            let count = unsafe {
                libc::getattrlistbulk(
                    fd.as_raw_fd(),
                    (&raw mut request).cast::<c_void>(),
                    buffer.as_mut_ptr().cast::<c_void>(),
                    BUFFER,
                    FSOPT_ATTR_CMN_EXTENDED,
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(libc::ENOTSUP | libc::EINVAL) if !read_any => false,
                    // Entries already read stay; a folder that fails partway is rare.
                    _ if read_any => true,
                    _ => {
                        gone_or_unreadable(folder, &error, listing);
                        true
                    }
                };
            }
            if count == 0 {
                return true;
            }
            read_any = true;
            let mut at = 0;
            for _ in 0..count {
                let Some(length) = read_u32(&buffer, at) else {
                    break;
                };
                let end = (at + length as usize).min(BUFFER);
                if let Some(entry) = parse(&buffer[at..end], folder) {
                    listing.push(entry);
                }
                at = end;
            }
        }
    }

    fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    /// Reads one entry's attributes in the order getattrlist(2) packs them: the returned set, the
    /// error, then the common, file, and extended common attributes, each in bit order, each only
    /// when the returned set has it.
    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }

    impl Reader<'_> {
        fn u32(&mut self) -> Option<u32> {
            let value = read_u32(self.bytes, self.at)?;
            self.at += 4;
            Some(value)
        }

        fn u64(&mut self) -> Option<u64> {
            let value = u64::from_ne_bytes(self.bytes.get(self.at..self.at + 8)?.try_into().ok()?);
            self.at += 8;
            Some(value)
        }
    }

    /// One entry of `folder`, or None for one the call reports an error on.
    fn parse(record: &[u8], folder: &Path) -> Option<Entry> {
        let mut reader = Reader {
            bytes: record,
            at: 4,
        };
        let common = reader.u32()?;
        let _volume = reader.u32()?;
        let _dir = reader.u32()?;
        let file = reader.u32()?;
        let extended = reader.u32()?;
        if common & ATTR_CMN_ERROR != 0 && reader.u32()? != 0 {
            return None;
        }
        if common & ATTR_CMN_NAME == 0 {
            return None;
        }
        // An attrreference: the name's offset from the reference itself, and its length with the
        // closing NUL.
        let reference = reader.at;
        let offset = reader.u32()? as i32;
        let length = reader.u32()? as usize;
        let start = reference.checked_add_signed(offset as isize)?;
        let name = record.get(start..start + length.checked_sub(1)?)?;
        // A dev_t, signed, widened as std's `MetadataExt::dev` widens it.
        let dev = if common & ATTR_CMN_DEVID != 0 {
            reader.u32()? as i32 as u64
        } else {
            0
        };
        let kind = if common & ATTR_CMN_OBJTYPE != 0 {
            match reader.u32()? {
                VDIR => EntryKind::Folder,
                VREG => EntryKind::File,
                VLNK => EntryKind::Link,
                _ => EntryKind::Other,
            }
        } else {
            return None;
        };
        let mtime = if common & ATTR_CMN_MODTIME != 0 {
            let seconds = reader.u64()?;
            let _nanoseconds = reader.u64()?;
            seconds as i64
        } else {
            0
        };
        let ino = if common & ATTR_CMN_FILEID != 0 {
            reader.u64()?
        } else {
            0
        };
        let nlink = if file & ATTR_FILE_LINKCOUNT != 0 {
            reader.u32()?
        } else {
            1
        };
        let allocated = if file & ATTR_FILE_ALLOCSIZE != 0 {
            Some(reader.u64()?)
        } else {
            None
        };
        let private = if extended & ATTR_CMNEXT_PRIVATESIZE != 0 {
            Some(reader.u64()?)
        } else {
            None
        };
        let clone_id = if extended & ATTR_CMNEXT_CLONEID != 0 {
            Some(reader.u64()?)
        } else {
            None
        };
        let clones = if extended & ATTR_CMNEXT_CLONE_REFCNT != 0 {
            Some(reader.u32()?)
        } else {
            None
        };
        let path = folder.join(std::ffi::OsStr::from_bytes(name));
        // A folder's own blocks are 0 on APFS, and its entries carry the sizes. A file without
        // an allocated size, which APFS always gives, takes lstat's.
        let blocks = match (kind, allocated) {
            (EntryKind::Folder, _) => 0,
            (_, Some(allocated)) => allocated,
            (_, None) => std::fs::symlink_metadata(&path).ok().map_or(0, |metadata| {
                std::os::unix::fs::MetadataExt::blocks(&metadata) * 512
            }),
        };
        Some(Entry {
            kind,
            private: match kind {
                EntryKind::Folder => 0,
                _ => private.unwrap_or(blocks),
            },
            blocks,
            dev,
            ino,
            nlink,
            mtime,
            clone: clone_id.zip(clones),
            path,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    /// Every entry `Direct` gives under `root`, in the order it gives them.
    fn walk_in_order(root: &Path) -> Vec<Entry> {
        let mut found = Vec::new();
        Direct::new(root)
            .walk(root, &mut |entry| found.push(entry))
            .unwrap();
        found
    }

    /// Every entry `Direct` gives under `root`, by path; a folder's own entry, not `Unreadable`.
    fn walk(root: &Path) -> HashMap<PathBuf, Entry> {
        walk_in_order(root)
            .into_iter()
            .map(|entry| (entry.path.clone(), entry))
            .collect()
    }

    fn temporary() -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        // On macOS the temporary folder is under /var, a link, which a root may be reached through.
        let root = fs::canonicalize(folder.path()).unwrap();
        (folder, root)
    }

    #[test]
    fn it_lists_every_entry_and_follows_no_link() {
        let (_folder, root) = temporary();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("big"), vec![1u8; 1 << 20]).unwrap();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/file"), vec![1u8; 64 << 10]).unwrap();
        symlink(outside.path(), root.join("a/to-folder")).unwrap();
        symlink(outside.path().join("big"), root.join("a/to-file")).unwrap();

        let found = walk(&root);
        let mut paths: Vec<_> = found
            .keys()
            .map(|path| path.strip_prefix(&root).unwrap())
            .collect();
        paths.sort();
        let expected: Vec<&Path> = ["", "a", "a/b", "a/b/file", "a/to-file", "a/to-folder"]
            .into_iter()
            .map(Path::new)
            .collect();
        assert_eq!(paths, expected);
        assert_eq!(found[&root.join("a/to-folder")].kind, EntryKind::Link);
        assert_eq!(found[&root.join("a/to-file")].kind, EntryKind::Link);
        assert!(found[&root.join("a/to-file")].blocks < 1 << 20);
        let file = &found[&root.join("a/b/file")];
        assert_eq!(file.kind, EntryKind::File);
        assert!(file.blocks >= 64 << 10, "{file:?}");
    }

    #[test]
    fn each_folder_comes_after_everything_beneath_it() {
        let (_folder, root) = temporary();
        for at in 0..20 {
            let folder = root.join(format!("{}/{at}/deeper", at % 3));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("file"), "x").unwrap();
        }
        let order = walk_in_order(&root);
        let place: HashMap<&Path, usize> = order
            .iter()
            .enumerate()
            .map(|(at, entry)| (entry.path.as_path(), at))
            .collect();
        assert_eq!(order.last().unwrap().path, root);
        for (at, entry) in order
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.path != root)
        {
            let parent = place[entry.path.parent().unwrap()];
            assert!(
                parent > at,
                "{} came before {}",
                order[parent].path.display(),
                entry.path.display()
            );
        }
    }

    #[test]
    fn a_folder_it_cannot_list_is_unreadable() {
        let (_folder, root) = temporary();
        fs::create_dir_all(root.join("locked/inside")).unwrap();
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let found = walk_in_order(&root);
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        // root reads every folder, so the test says nothing when it runs as root.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let kinds: Vec<_> = found
            .iter()
            .filter(|entry| entry.path == root.join("locked"))
            .map(|entry| entry.kind)
            .collect();
        assert_eq!(kinds, [EntryKind::Unreadable, EntryKind::Folder]);
        assert!(
            !found
                .iter()
                .any(|entry| entry.path == root.join("locked/inside"))
        );
    }

    #[test]
    fn free_space_reads_the_volume() {
        let (_folder, root) = temporary();
        let space = Direct::new(&root).free_space().unwrap();
        assert!(space.total > 0 && space.free <= space.total, "{space:?}");
    }

    /// On APFS: two clones of a file and the file itself each free nothing when deleted alone, and
    /// share a clone ID; the walk's other attributes match lstat's.
    #[cfg(target_os = "macos")]
    #[test]
    fn apfs_clones_read_no_private_bytes() {
        use std::process::Command;

        use eevee_os::spawn::Spawn;
        let (_folder, root) = temporary();
        let original = root.join("original");
        // Not all zeros, which APFS might store sparsely.
        let data: Vec<u8> = (0..(4u32 << 20)).map(|at| (at % 251) as u8).collect();
        fs::write(&original, &data).unwrap();
        for copy in ["clone-1", "clone-2"] {
            let status = Command::new("/bin/cp")
                .arg("-c")
                .arg(&original)
                .arg(root.join(copy))
                .status_locked()
                .unwrap();
            assert!(status.success(), "cp -c needs APFS");
        }
        fs::write(root.join("plain"), &data).unwrap();
        // APFS counts a file's private size once its blocks are allocated, which a write leaves
        // for later: synced, the plain file's private size is its blocks, not sometimes 0.
        for name in ["original", "plain"] {
            fs::File::open(root.join(name)).unwrap().sync_all().unwrap();
        }

        let found = walk(&root);
        let clones: Vec<&Entry> = ["original", "clone-1", "clone-2"]
            .iter()
            .map(|name| &found[&root.join(name)])
            .collect();
        for clone in &clones {
            assert_eq!(clone.private, 0, "{clone:?}");
            assert!(clone.blocks >= 4 << 20, "{clone:?}");
            assert_eq!(clone.clone.map(|(_, count)| count), Some(3), "{clone:?}");
        }
        assert_eq!(clones[0].clone.unwrap().0, clones[1].clone.unwrap().0);
        assert_eq!(clones[0].clone.unwrap().0, clones[2].clone.unwrap().0);
        let plain = &found[&root.join("plain")];
        assert_eq!(plain.private, plain.blocks, "{plain:?}");
        assert!(plain.blocks >= 4 << 20, "{plain:?}");

        for entry in found.values().filter(|entry| entry.path != root) {
            let metadata = fs::symlink_metadata(&entry.path).unwrap();
            assert_eq!(entry.ino, metadata.ino(), "{entry:?}");
            assert_eq!(entry.dev, metadata.dev(), "{entry:?}");
            assert_eq!(entry.mtime, metadata.mtime(), "{entry:?}");
            if entry.kind != EntryKind::Folder {
                assert_eq!(entry.blocks, metadata.blocks() * 512, "{entry:?}");
                assert_eq!(u64::from(entry.nlink), metadata.nlink(), "{entry:?}");
            }
        }
    }
}
