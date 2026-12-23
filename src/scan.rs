//! A scan: walks each root with the `Disk`, adds every entry's sizes into its folders, and keeps a
//! tree of the folders and files at or above a size floor, the rest counted in their folder. Hard
//! links count once in the whole scan, by device and inode. Each scan is one file,
//! `<state>/scans/<time>.json`, which `view` prints for the page.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::disk::{Disk, Entry, EntryKind, Space};
use crate::page_types::{Node, NodeKind, Scan};
use crate::{Result, state};

/// The temporary folder every user's programs share. On macOS `/tmp` is a link to it, and Trubbish
/// follows no link.
#[cfg(target_os = "macos")]
const TEMPORARY: &str = "/private/tmp";
#[cfg(not(target_os = "macos"))]
const TEMPORARY: &str = "/tmp";

/// The folders a scan walks: the home folder and the temporary folder, less one inside the other,
/// such as a home folder under `/tmp` in a sandbox, which would count twice.
pub fn roots(home: &Path) -> Vec<PathBuf> {
    let temporary = Path::new(TEMPORARY);
    if home.starts_with(temporary) {
        vec![temporary.to_owned()]
    } else if temporary.starts_with(home) {
        vec![home.to_owned()]
    } else {
        vec![home.to_owned(), temporary.to_owned()]
    }
}

pub fn scan(disk: &dyn Disk, roots: &[PathBuf], smallest: u64) -> Scan {
    let started_at = Timestamp::now();
    let mut linked = HashSet::new();
    let mut problems = Vec::new();
    let mut trees = Vec::new();
    for root in roots {
        match tree(disk, root, smallest, &mut linked) {
            Ok(node) => trees.push(node),
            Err(error) => problems.push(error),
        }
    }
    let space = disk.free_space().unwrap_or_else(|error| {
        problems.push(error);
        Space::default()
    });
    Scan {
        format: 1,
        started_at: started_at.to_string(),
        finished_at: Timestamp::now().to_string(),
        space,
        smallest,
        roots: trees,
        problems,
    }
}

/// A folder's sizes: first of the entries directly in it, then, as each folder in it is done, of
/// everything beneath it.
#[derive(Clone, Copy, Default)]
struct Sizes {
    private: u64,
    blocks: u64,
    files: u64,
    modified: i64,
    unreadable: bool,
    /// A folder beneath it is unreadable.
    holds_unreadable: bool,
}

impl Sizes {
    fn add(&mut self, entry: &Entry) {
        self.private += entry.private;
        self.blocks += entry.blocks;
        self.modified = self.modified.max(entry.mtime);
    }
}

/// A folder the walk is in: what it has counted so far, and its items that are listed.
#[derive(Default)]
struct Open {
    sizes: Sizes,
    children: Vec<Node>,
}

/// `root`'s tree. `linked` holds the hard-linked files counted so far, by device and inode.
///
/// It holds only the folders the walk is in, since `Disk::walk` gives each folder after everything
/// beneath it: then the folder is complete, so it is listed in its parent or added into its
/// parent's sizes, and let go.
fn tree(
    disk: &dyn Disk,
    root: &Path,
    smallest: u64,
    linked: &mut HashSet<(u64, u64)>,
) -> Result<Node> {
    let mut open: HashMap<PathBuf, Open> = HashMap::new();
    fn open_at<'a>(open: &'a mut HashMap<PathBuf, Open>, folder: &Path) -> &'a mut Open {
        if !open.contains_key(folder) {
            open.insert(folder.to_owned(), Open::default());
        }
        open.get_mut(folder).expect("inserted above")
    }
    let mut tree = None;
    disk.walk(root, &mut |entry| match entry.kind {
        EntryKind::Unreadable => open_at(&mut open, &entry.path).sizes.unreadable = true,
        EntryKind::File | EntryKind::Link | EntryKind::Other => {
            if entry.nlink > 1 && !linked.insert((entry.dev, entry.ino)) {
                return;
            }
            let Some(folder) = entry.path.parent() else {
                return;
            };
            let folder = open_at(&mut open, folder);
            folder.sizes.add(&entry);
            folder.sizes.files += 1;
            if entry.private.max(entry.blocks) >= smallest {
                folder.children.push(Node {
                    name: name_of(&entry.path),
                    kind: NodeKind::File,
                    private: entry.private,
                    blocks: entry.blocks,
                    files: 1,
                    modified: entry.mtime,
                    unreadable: false,
                    children: Vec::new(),
                });
            }
        }
        EntryKind::Folder => {
            let Open {
                mut sizes,
                mut children,
            } = open.remove(&entry.path).unwrap_or_default();
            sizes.add(&entry);
            let is_root = entry.path == root;
            let listed = is_root
                || sizes.private.max(sizes.blocks) >= smallest
                || sizes.unreadable
                || sizes.holds_unreadable;
            let node = listed.then(|| {
                children.sort_by(|a, b| {
                    (b.private, b.blocks)
                        .cmp(&(a.private, a.blocks))
                        .then_with(|| a.name.cmp(&b.name))
                });
                Node {
                    name: if is_root {
                        root.display().to_string()
                    } else {
                        name_of(&entry.path)
                    },
                    kind: NodeKind::Folder,
                    private: sizes.private,
                    blocks: sizes.blocks,
                    files: sizes.files,
                    modified: sizes.modified,
                    unreadable: sizes.unreadable,
                    children,
                }
            });
            if is_root {
                tree = node;
                return;
            }
            let Some(parent) = entry.path.parent() else {
                return;
            };
            let parent = open_at(&mut open, parent);
            parent.sizes.private += sizes.private;
            parent.sizes.blocks += sizes.blocks;
            parent.sizes.files += sizes.files;
            parent.sizes.modified = parent.sizes.modified.max(sizes.modified);
            parent.sizes.holds_unreadable |= sizes.unreadable || sizes.holds_unreadable;
            parent.children.extend(node);
        }
    })?;
    tree.ok_or_else(|| format!("{} gave no entries", root.display()))
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Saves `scan` as `<state>/scans/<started_at>.json`, such as `2026-12-23T06-00-12Z.json`, whose
/// names sort as their times do.
pub fn save(state: &Path, scan: &Scan) -> Result<PathBuf> {
    let started: Timestamp = scan
        .started_at
        .parse()
        .map_err(|error| format!("the scan's start {} isn't a time: {error}", scan.started_at))?;
    let path = state
        .join(state::SCANS)
        .join(format!("{}.json", started.strftime("%Y-%m-%dT%H-%M-%SZ")));
    let text = serde_json::to_string(scan).expect("a scan is JSON");
    state::write_atomic(&path, &text)
        .map_err(|error| format!("can't write {}: {error}", path.display()))?;
    Ok(path)
}

/// The newest scan, or None before the first.
pub fn newest(state: &Path) -> Result<Option<Scan>> {
    let folder = state.join(state::SCANS);
    let names = match fs::read_dir(&folder) {
        Ok(names) => names,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("can't read {}: {error}", folder.display())),
    };
    let Some(newest) = names
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .max()
    else {
        return Ok(None);
    };
    let text = fs::read_to_string(&newest)
        .map_err(|error| format!("can't read {}: {error}", newest.display()))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| format!("{} is not a scan: {error}", newest.display()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::disk::{Direct, Fake};

    const MIB: u64 = 1 << 20;

    fn fake(entries: serde_json::Value) -> Fake {
        Fake::from_json(
            &json!({"space": {"total": 1000 * MIB, "free": 400 * MIB}, "entries": entries})
                .to_string(),
        )
        .unwrap()
    }

    fn file(path: &str, private: u64, blocks: u64) -> serde_json::Value {
        json!({"path": path, "kind": "file", "private": private, "blocks": blocks})
    }

    fn folder(path: &str) -> serde_json::Value {
        json!({"path": path, "kind": "folder"})
    }

    /// The tree as `(name, private MiB, blocks MiB, unreadable)` per line, indented by depth.
    fn outline(node: &Node) -> Vec<String> {
        let mut lines = Vec::new();
        fn walk(node: &Node, depth: usize, lines: &mut Vec<String>) {
            lines.push(format!(
                "{}{} {}/{}{}",
                "  ".repeat(depth),
                node.name,
                node.private / MIB,
                node.blocks / MIB,
                if node.unreadable { " unreadable" } else { "" }
            ));
            for child in &node.children {
                walk(child, depth + 1, lines);
            }
        }
        walk(node, 0, &mut lines);
        lines
    }

    #[test]
    fn small_items_fold_into_their_folder_and_large_ones_list_largest_first() {
        let disk = fake(json!([
            folder("/home"),
            folder("/home/repo"),
            folder("/home/repo/target"),
            file("/home/repo/target/a", 300 * MIB, 300 * MIB),
            file("/home/repo/target/b", 5 * MIB, 5 * MIB),
            folder("/home/repo/node_modules"),
            // Clones: what deleting frees is far less than du's size, which keeps it listed.
            file("/home/repo/node_modules/x", 3 * MIB, 200 * MIB),
            folder("/home/repo/src"),
            file("/home/repo/src/main.rs", MIB, MIB),
            file("/home/notes.txt", MIB, MIB),
            file("/home/disk.img", 150 * MIB, 150 * MIB),
        ]));
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        assert_eq!(scan.problems, Vec::<String>::new());
        assert_eq!(
            scan.space,
            Space {
                total: 1000 * MIB,
                free: 400 * MIB
            }
        );
        assert_eq!(
            outline(&scan.roots[0]),
            [
                "/home 460/657",
                "  repo 309/506",
                "    target 305/305",
                "      a 300/300",
                "    node_modules 3/200",
                "      x 3/200",
                "  disk.img 150/150",
            ]
        );
        assert_eq!(scan.roots[0].files, 6);
    }

    #[test]
    fn a_hard_link_counts_once_in_the_whole_scan() {
        let linked = |path: &str| json!({"path": path, "kind": "file", "private": 200 * MIB, "blocks": 200 * MIB, "ino": 9, "nlink": 2});
        let disk = fake(json!([
            folder("/home"),
            folder("/home/a"),
            linked("/home/a/big"),
            folder("/tmp"),
            linked("/tmp/big"),
        ]));
        let scan = scan(
            &disk,
            &[PathBuf::from("/home"), PathBuf::from("/tmp")],
            100 * MIB,
        );
        assert_eq!(
            outline(&scan.roots[0]),
            ["/home 200/200", "  a 200/200", "    big 200/200"]
        );
        assert_eq!(outline(&scan.roots[1]), ["/tmp 0/0"]);
    }

    #[test]
    fn a_folder_it_cannot_read_is_listed_with_no_size_however_small_its_folder() {
        let disk = fake(json!([
            folder("/home"),
            folder("/home/Library"),
            {"path": "/home/Library/Mail", "kind": "unreadable"},
            {"path": "/home/Photos", "kind": "unreadable"},
            file("/home/a", MIB, MIB),
        ]));
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        assert_eq!(
            outline(&scan.roots[0]),
            [
                "/home 1/1",
                "  Library 0/0",
                "    Mail 0/0 unreadable",
                "  Photos 0/0 unreadable"
            ]
        );
    }

    #[test]
    fn a_root_that_is_missing_is_a_problem_and_the_others_still_scan() {
        let disk = fake(json!([folder("/home"), file("/home/a", MIB, MIB)]));
        let scan = scan(
            &disk,
            &[PathBuf::from("/home"), PathBuf::from("/tmp")],
            100 * MIB,
        );
        assert_eq!(scan.roots.len(), 1);
        assert_eq!(scan.problems, ["/tmp is not a folder"]);
    }

    #[test]
    fn roots_leave_out_one_inside_the_other() {
        let temporary = PathBuf::from(TEMPORARY);
        assert_eq!(
            roots(Path::new("/home/me")),
            [PathBuf::from("/home/me"), temporary.clone()]
        );
        assert_eq!(
            roots(&temporary.join("sandbox/home")),
            std::slice::from_ref(&temporary)
        );
        assert_eq!(roots(Path::new("/")), [PathBuf::from("/")]);
    }

    /// The real walk with the fold: a hard link inside the tree counts once.
    #[test]
    fn a_real_hard_link_counts_once() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        fs::create_dir(root.join("a")).unwrap();
        let data: Vec<u8> = (0..(2u32 << 20)).map(|at| (at % 251) as u8).collect();
        fs::write(root.join("a/file"), &data).unwrap();
        fs::hard_link(root.join("a/file"), root.join("link")).unwrap();
        let single = fs::metadata(root.join("a/file")).unwrap();
        let blocks = std::os::unix::fs::MetadataExt::blocks(&single) * 512;

        let scan = scan(&Direct::new(&root), std::slice::from_ref(&root), MIB);
        assert_eq!(scan.roots[0].blocks, blocks);
        assert_eq!(scan.roots[0].files, 1);
    }
}
