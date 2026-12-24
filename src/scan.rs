//! A scan: walks each root with the `Disk`, adds every entry's sizes into its folders, and keeps a
//! tree of the folders and files at or above a size floor, the rest counted in their folder. Hard
//! links count once in the whole scan, by device and inode. Then it recognizes items in the tree
//! and in Docker (`kinds.rs`), runs each one's in-use checks (`checks.rs`), and judges it, the Keep
//! list first, then no safer than any item inside it. Each scan is one file,
//! `<state>/scans/<time>.json`, which `view` prints for the page.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use jiff::Timestamp;

use crate::checks::{self, Machine, Target};
use crate::disk::{Disk, Entry, EntryKind, Space};
use crate::keep::Keep;
use crate::kinds::{self, Kind, Markers};
use crate::page_types::{
    CheckResult, Item, ItemTreeResponse, Node, NodeKind, OldFiles, Part, Scan, TreeNode, Verdict,
};
use crate::scan_progress::{self, Progress};
use crate::settings::Settings;
use crate::{Result, state};

/// How many items' checks run at once: git in large checkouts dominates, and a few at a time keep
/// a background scan from taking the machine.
const CHECKERS: usize = 4;

/// How many folders deep below its root a scan lists folders and files, all deeper being counted
/// in the folder at this depth: serde_json reads at most 128 nested arrays and objects, two per
/// level of the tree, so a deeper tree would leave the scan file unreadable.
const LISTED_DEPTH: usize = 48;

/// Why a clean never offers an item that is, holds, or is in a folder (`helper_refuses`).
#[derive(Clone, Copy, PartialEq)]
enum Unoffered {
    /// Holds folders deeper than Prompting Time's storage helper measures or removes.
    TooDeep,
    /// Its name isn't UTF-8 (in it).
    Unnamed,
    /// Prompting Time keeps it or something in it.
    Kept,
    /// Deeper than the scan lists, and holding a checkout or a folder the scan couldn't read or
    /// measure in full, which went unchecked.
    Unlisted,
}

/// The temporary folder every user's programs share. On macOS `/tmp` is a link to it, and Trubbish
/// follows no link.
#[cfg(target_os = "macos")]
const TEMPORARY: &str = "/private/tmp";
#[cfg(not(target_os = "macos"))]
const TEMPORARY: &str = "/tmp";

/// The folders a scan walks: on Prompting Time's storage helper, the folders it works beneath
/// (`/data` and `/tmp`); else the home folder and the temporary folder, less one inside the other,
/// such as a home folder under `/tmp` in a sandbox, which would count twice.
pub fn roots(home: &Path) -> Vec<PathBuf> {
    if let Some(roots) = crate::disk::helper_roots() {
        return roots;
    }
    let temporary = Path::new(TEMPORARY);
    if home.starts_with(temporary) {
        vec![temporary.to_owned()]
    } else if temporary.starts_with(home) {
        vec![home.to_owned()]
    } else {
        vec![home.to_owned(), temporary.to_owned()]
    }
}

/// Scans `roots`, recognizing items relative to `home`, with `settings` and the Keep list `keep`,
/// counting what it walks in `progress`.
pub fn scan(
    disk: &dyn Disk,
    home: &Path,
    roots: &[PathBuf],
    settings: &Settings,
    keep: &Keep,
    progress: &mut Progress,
) -> Scan {
    let started_at = Timestamp::now();
    let started = Instant::now();
    let mut linked = HashSet::new();
    let mut seen = Seen::default();
    let mut problems = Vec::new();
    let mut trees = Vec::new();
    // Files last written before this are old: what cleaning old files would take.
    let cutoff = started_at.as_second() - i64::from(settings.recent_hours) * 3600;
    for root in roots {
        progress.root(root);
        let found = tree(
            disk,
            root,
            settings.smallest,
            cutoff,
            &mut linked,
            &mut seen,
            progress,
        );
        match found {
            Ok(node) => trees.push(node),
            Err(error) => problems.push(error),
        }
        progress.walked();
        scan_progress::test_gate();
    }
    progress.checking();
    let Seen {
        markers,
        unoffered,
        old,
    } = seen;
    let walked = started.elapsed();
    let machine = Machine {
        disk,
        holders: disk.holders(),
        docker: disk.docker(),
        now: Timestamp::now().as_second(),
        recent_hours: settings.recent_hours,
    };
    if let Err(error) = &machine.holders {
        problems.push(format!(
            "can't read the processes, so every item counts as in use: {error}"
        ));
    }
    if let Err(error) = &machine.docker {
        problems.push(error.clone());
    }
    problems.extend(keep.problems.iter().cloned());
    let candidates = candidates(&trees, home, &markers, &old, settings.smallest, &machine);
    let items = items(&candidates, home, &machine, keep, &unoffered, progress);
    println!(
        "{} walked in {:.1} s; read the processes and Docker and checked {} items in {:.1} s",
        Timestamp::now(),
        walked.as_secs_f64(),
        items.len(),
        (started.elapsed() - walked).as_secs_f64()
    );
    let space = disk.free_space().unwrap_or_else(|error| {
        problems.push(error);
        Space::default()
    });
    Scan {
        format: 1,
        started_at: started_at.to_string(),
        finished_at: Timestamp::now().to_string(),
        space,
        smallest: settings.smallest,
        recent_hours: settings.recent_hours,
        roots: trees,
        items,
        problems,
    }
}

/// An item to check: its kind, ID, name, sizes, and what its checks look at.
struct Candidate {
    kind: &'static Kind,
    id: String,
    name: String,
    private: u64,
    blocks: u64,
    modified: i64,
    target: Target,
    /// For a kind whose folders may go on their own (`Kind::parts`), each folder the tree lists in
    /// it.
    parts: Vec<PartFound>,
    /// For a kind whose old files may go alone (`Kind::old_files`), its old files.
    old_files: Option<OldFiles>,
}

/// A folder in an item, to judge alone (`Kind::parts`).
struct PartFound {
    /// Its path below the item, such as `debug/deps`.
    path: String,
    modified: i64,
    /// The first checkout it holds, which only the whole item takes with it.
    checkout: Option<PathBuf>,
    old_files: Option<OldFiles>,
}

/// The items to check in `trees` and Docker: those at or above `smallest`, and every checkout.
fn candidates(
    trees: &[Node],
    home: &Path,
    markers: &HashMap<PathBuf, Markers>,
    old: &HashMap<PathBuf, OldFiles>,
    smallest: u64,
    machine: &Machine,
) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = kinds::recognize(trees, home, markers)
        .into_iter()
        .map(|found| Candidate {
            kind: found.kind,
            id: found.path.display().to_string(),
            name: found.path.display().to_string(),
            private: found.node.private,
            blocks: found.node.blocks,
            modified: found.node.modified,
            parts: if found.kind.parts {
                let old = found.kind.old_files.then_some(old);
                parts_of(found.node, &found.path, markers, old)
            } else {
                Vec::new()
            },
            old_files: found
                .kind
                .old_files
                .then(|| old.get(&found.path).copied())
                .flatten(),
            target: Target::Path {
                main_checkout: matches!(found.kind.matches, kinds::Match::GitClone),
                path: found.path,
                project: found.project,
            },
        })
        .collect();
    if let Ok(Some(docker)) = &machine.docker {
        candidates.extend(docker_candidates(docker));
    }
    // A checkout is an item whatever its size (see `tree`).
    candidates.retain(|candidate| {
        candidate.kind.is_checkout() || candidate.private.max(candidate.blocks) >= smallest
    });

    candidates
}

/// The folders the tree lists in `node`, the item at `path`, at any depth, but for a checkout and
/// what's in it, each with the first checkout it holds, by `markers`. The tree lists only folders at or above the scan's size
/// floor, so an item has at most its size over the floor folders at each depth. With `old`, for a
/// kind whose old files may go alone, each with its old files.
fn parts_of(
    node: &Node,
    path: &Path,
    markers: &HashMap<PathBuf, Markers>,
    old: Option<&HashMap<PathBuf, OldFiles>>,
) -> Vec<PartFound> {
    let checkouts: Vec<&PathBuf> = markers
        .iter()
        .filter(|(at, own)| {
            at.starts_with(path) && (own.has(Markers::GIT_FILE) || own.has(Markers::GIT_FOLDER))
        })
        .map(|(at, _)| at)
        .collect();
    let mut parts = Vec::new();
    let mut folders: Vec<(&Node, PathBuf)> = node
        .children
        .iter()
        .map(|child| (child, PathBuf::from(&child.name)))
        .collect();
    while let Some((node, relative)) = folders.pop() {
        if node.kind != NodeKind::Folder {
            continue;
        }
        let at = path.join(&relative);
        // A checkout is an item of its own, and what's in it is no part of the build output.
        if checkouts.contains(&&at) {
            continue;
        }
        parts.push(PartFound {
            path: relative.display().to_string(),
            modified: node.modified,
            checkout: checkouts
                .iter()
                .find(|checkout| checkout.starts_with(&at))
                .map(|checkout| (*checkout).clone()),
            old_files: old.and_then(|old| old.get(&at).copied()),
        });
        folders.extend(
            node.children
                .iter()
                .map(|child| (child, relative.join(&child.name))),
        );
    }
    parts.sort_by(|a, b| a.path.cmp(&b.path));
    parts
}

/// `candidates` checked and judged, largest first, each counted in `progress` as it's done.
fn items(
    candidates: &[Candidate],
    home: &Path,
    machine: &Machine,
    keep: &Keep,
    unoffered: &[(PathBuf, Unoffered)],
    progress: &mut Progress,
) -> Vec<Item> {
    progress.checks_items(candidates.len());
    // Each item's checks on one of a few threads; git in a large checkout takes a while.
    let next = AtomicUsize::new(0);
    let done = Mutex::new((Vec::with_capacity(candidates.len()), progress));
    std::thread::scope(|scope| {
        for _ in 0..CHECKERS.min(candidates.len()) {
            scope.spawn(|| {
                while let Some(candidate) = candidates.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let item = check(candidate, home, machine, keep, unoffered);
                    let mut done = done.lock().expect("no checker panics holding the lock");
                    done.1.checked(&item);
                    done.0.push(item);
                }
            });
        }
    });
    let (mut items, _) = done
        .into_inner()
        .expect("no checker panicked holding the lock");
    items.sort_by(|a, b| {
        (b.private, b.blocks)
            .cmp(&(a.private, a.blocks))
            .then_with(|| a.id.cmp(&b.id))
    });
    checks::judge_nested(&mut items);
    items
}

fn check(
    candidate: &Candidate,
    home: &Path,
    machine: &Machine,
    keep: &Keep,
    unoffered: &[(PathBuf, Unoffered)],
) -> Item {
    let kind = candidate.kind;
    let mut checks = checks::run(kind, &candidate.target, candidate.modified, machine);
    if let Target::Path { path, .. } = &candidate.target {
        checks.extend(helper_refuses(path, unoffered));
        // What a clean would refuse, such as a worktree in ~/Documents, is never offered.
        if let Some(why) = crate::disk::protected(path, home, kind.id) {
            checks.push(CheckResult {
                check: checks::UNOFFERED.into(),
                in_use: true,
                says: why,
            });
        }
    }
    let parts = match &candidate.target {
        Target::Path { path, project, .. } => candidate
            .parts
            .iter()
            .map(|part| check_part(part, path, project, kind, home, machine, unoffered))
            .collect(),
        _ => Vec::new(),
    };
    let mut item = Item {
        id: candidate.id.clone(),
        name: candidate.name.clone(),
        kind: kind.id.into(),
        label: kind.label.into(),
        private: candidate.private,
        blocks: candidate.blocks,
        modified: candidate.modified,
        temporary: kind.if_unused == crate::page_types::Verdict::CanBeDeleted,
        why: kind.why.into(),
        verdict: crate::page_types::Verdict::CanBeDeleted,
        written_recently: None,
        checks,
        change: None,
        parts,
        old_files: candidate.old_files,
    };
    let kept = keep.why(&candidate.id);
    checks::judge_item(&mut item, &kind.if_unused, kept, machine.recent_hours);
    checks::judge_parts(&mut item, &kind.if_unused, keep, machine.recent_hours);
    item
}

/// `part`, a folder in the item at `item` of `kind`, checked alone: its kind's checks on it, with
/// the item's project, and what a clean would refuse of it as of an item (`helper_refuses`,
/// `disk::protected`), and a checkout it holds, which only the whole item takes. `judge_parts`
/// judges it.
fn check_part(
    part: &PartFound,
    item: &Path,
    project: &Path,
    kind: &Kind,
    home: &Path,
    machine: &Machine,
    unoffered: &[(PathBuf, Unoffered)],
) -> Part {
    let path = item.join(&part.path);
    let target = Target::Path {
        path: path.clone(),
        project: project.to_owned(),
        main_checkout: false,
    };
    let mut in_use: Vec<CheckResult> = checks::run(kind, &target, part.modified, machine)
        .into_iter()
        .chain(helper_refuses(&path, unoffered))
        .filter(|check| check.in_use)
        .collect();
    if let Some(why) = crate::disk::protected(&path, home, kind.id) {
        in_use.push(CheckResult {
            check: checks::UNOFFERED.into(),
            in_use: true,
            says: why,
        });
    }
    if let Some(checkout) = &part.checkout {
        in_use.push(CheckResult {
            check: checks::UNOFFERED.into(),
            in_use: true,
            says: format!(
                "{} is a checkout, which goes only with the whole {}",
                shown_from(checkout, &path),
                kind.label
            ),
        });
    }
    Part {
        path: part.path.clone(),
        modified: part.modified,
        in_use,
        verdict: Verdict::CanBeDeleted,
        written_recently: None,
        old_files: part.old_files,
    }
}

fn docker_candidates(docker: &crate::disk::Docker) -> Vec<Candidate> {
    let kind = |wanted: fn(&kinds::Match) -> bool| {
        kinds::KINDS
            .iter()
            .find(|kind| wanted(&kind.matches))
            .expect("KINDS has a row for each Docker item")
    };
    let mut found = Vec::new();
    for volume in &docker.volumes {
        let anonymous = kinds::anonymous_volume(&volume.name);
        found.push(Candidate {
            kind: kind(if anonymous {
                |matches| matches!(matches, kinds::Match::DockerVolume { anonymous: true })
            } else {
                |matches| matches!(matches, kinds::Match::DockerVolume { anonymous: false })
            }),
            id: format!("docker:volume:{}", volume.name),
            name: format!("Docker volume {}", volume.name),
            private: volume.size,
            blocks: volume.size,
            modified: 0,
            target: Target::Volume(volume.name.clone()),
            parts: Vec::new(),
            old_files: None,
        });
    }
    for image in &docker.images {
        found.push(Candidate {
            kind: kind(|matches| matches!(matches, kinds::Match::DockerImage)),
            id: format!("docker:image:{}", image.id),
            name: format!("Docker image {}", image.name),
            private: image.unique,
            blocks: image.size,
            modified: image.created,
            target: Target::Image {
                containers: image.containers,
            },
            parts: Vec::new(),
            old_files: None,
        });
    }
    if let Some(cache) = &docker.build_cache {
        found.push(Candidate {
            kind: kind(|matches| matches!(matches, kinds::Match::DockerBuildCache)),
            id: "docker:build-cache".into(),
            name: "Docker build cache".into(),
            private: cache.size,
            blocks: cache.size,
            modified: cache.last_used,
            target: Target::BuildCache {
                in_use: cache.in_use,
            },
            parts: Vec::new(),
            old_files: None,
        });
    }
    found
}

/// Why a clean never offers the item at `path`, as checks it fails: it is or holds a folder too
/// deep for Prompting Time's storage helper, one Prompting Time keeps, or one deeper than the scan
/// lists, or it is or is in a folder whose name isn't UTF-8.
fn helper_refuses(path: &Path, unoffered: &[(PathBuf, Unoffered)]) -> Vec<CheckResult> {
    let reasons = [
        Unoffered::TooDeep,
        Unoffered::Kept,
        Unoffered::Unlisted,
        Unoffered::Unnamed,
    ];
    reasons
        .into_iter()
        .filter_map(|why| {
            let (at, _) = unoffered.iter().find(|(at, found)| {
                *found == why
                    && if why == Unoffered::Unnamed {
                        path.starts_with(at)
                    } else {
                        at.starts_with(path)
                    }
            })?;
            let at = shown_from(at, path);
            let says = match why {
                Unoffered::TooDeep => format!(
                    "{at} has folders more than 256 deep, further than Prompting Time's storage helper measures or removes"
                ),
                Unoffered::Kept => {
                    format!("Prompting Time keeps {at} or something in it, such as its database")
                }
                Unoffered::Unlisted => format!(
                    "{at} is more than {LISTED_DEPTH} folders deep, deeper than Trubbish lists, so what is in it went unchecked"
                ),
                Unoffered::Unnamed => format!(
                    "{at}'s name isn't UTF-8, so Trubbish can't name it to Prompting Time's storage helper"
                ),
            };
            Some(CheckResult {
                check: checks::UNOFFERED.into(),
                in_use: true,
                says,
            })
        })
        .collect()
}

/// `at` as a check on the item at `item` says it: `it`, or its path.
fn shown_from(at: &Path, item: &Path) -> String {
    if at == item {
        "it".into()
    } else {
        at.display().to_string()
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
    /// A folder beneath it is a checkout.
    holds_checkout: bool,
    /// The storage helper measures it short (`EntryKind::TooDeep`).
    too_deep: bool,
    /// Something beneath it was walked.
    walked: bool,
    /// It, or a folder beneath it, was measured short: too deep, and not walked.
    short: bool,
    /// Its files last written before the cutoff `tree` takes.
    old: OldFiles,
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
    /// What its entries say it is, such as a checkout or a Rust project (`kinds::Markers`).
    markers: Markers,
}

/// What `tree` finds beyond the tree itself, across the roots.
#[derive(Default)]
struct Seen {
    /// The markers of each folder listed in the tree that has any.
    markers: HashMap<PathBuf, Markers>,
    /// What a clean never takes, nor an item holding it.
    unoffered: Vec<(PathBuf, Unoffered)>,
    /// The old files, last written before the cutoff, of each folder listed that holds any.
    old: HashMap<PathBuf, OldFiles>,
}

/// `root`'s tree. `linked` holds the hard-linked files counted so far, by device and inode;
/// `seen` gets each listed folder's markers and old files, files before `cutoff`, and what a
/// clean never takes.
///
/// It holds only the folders the walk is in, since `Disk::walk` gives each folder after everything
/// beneath it: then the folder is complete, so it is listed in its parent or added into its
/// parent's sizes, and let go.
fn tree(
    disk: &dyn Disk,
    root: &Path,
    smallest: u64,
    cutoff: i64,
    linked: &mut HashSet<(u64, u64)>,
    seen: &mut Seen,
    progress: &mut Progress,
) -> Result<Node> {
    let mut open: HashMap<PathBuf, Open> = HashMap::new();
    fn open_at<'a>(open: &'a mut HashMap<PathBuf, Open>, folder: &Path) -> &'a mut Open {
        if !open.contains_key(folder) {
            open.insert(folder.to_owned(), Open::default());
        }
        open.get_mut(folder).expect("inserted above")
    }
    let mut tree = None;
    let depth = |path: &Path| path.components().count() - root.components().count();
    disk.walk(root, &mut |entry| match entry.kind {
        EntryKind::Unreadable => {
            progress.unreadable(&entry.path);
            open_at(&mut open, &entry.path).sizes.unreadable = true;
        }
        EntryKind::TooDeep => {
            open_at(&mut open, &entry.path).sizes.too_deep = true;
            seen.unoffered.push((entry.path, Unoffered::TooDeep));
        }
        EntryKind::Unnamed => seen.unoffered.push((entry.path, Unoffered::Unnamed)),
        EntryKind::Kept => seen.unoffered.push((entry.path, Unoffered::Kept)),
        EntryKind::File | EntryKind::Link | EntryKind::Other => {
            let Some(folder) = entry.path.parent() else {
                return;
            };
            let folder = open_at(&mut open, folder);
            folder.sizes.walked = true;
            if let Some(name) = entry.path.file_name() {
                folder.markers.add(Markers::of_entry(name, false));
            }
            if entry.nlink > 1 && !linked.insert((entry.dev, entry.ino)) {
                return;
            }
            progress.file(&entry.path, entry.private, entry.blocks);
            folder.sizes.add(&entry);
            folder.sizes.files += 1;
            // Only a file goes when old files are cleaned; a link or anything else stays.
            if entry.kind == EntryKind::File && entry.mtime < cutoff {
                folder.sizes.old.private += entry.private;
                folder.sizes.old.files += 1;
            }
            if entry.private.max(entry.blocks) >= smallest && depth(&entry.path) <= LISTED_DEPTH {
                folder.children.push(Node {
                    name: name_of(&entry.path),
                    kind: NodeKind::File,
                    private: entry.private,
                    blocks: entry.blocks,
                    files: 1,
                    modified: entry.mtime,
                    unreadable: false,
                    measured_short: false,
                    children: Vec::new(),
                });
            }
        }
        EntryKind::Folder => {
            let Open {
                mut sizes,
                mut children,
                markers: own,
            } = open.remove(&entry.path).unwrap_or_default();
            sizes.add(&entry);
            progress.folder(
                &entry.path,
                depth(&entry.path),
                scan_progress::Counted {
                    private: entry.private,
                    blocks: entry.blocks,
                    files: 0,
                },
                scan_progress::Counted {
                    private: sizes.private,
                    blocks: sizes.blocks,
                    files: sizes.files,
                },
            );
            sizes.short |= sizes.too_deep && !sizes.walked;
            let is_root = entry.path == root;
            // A checkout is listed whatever its size, and every folder holding one, so it is an
            // item, which an item holding it can be no safer than: a small repository's own
            // `git status` misses a worktree inside it that `.gitignore` leaves out.
            let checkout = own.has(Markers::GIT_FILE) || own.has(Markers::GIT_FOLDER);
            // What would change the verdict of an item holding it: a checkout, which would be an
            // item of its own, or a folder the scan couldn't read or measure in full.
            let telling = sizes.unreadable
                || sizes.holds_unreadable
                || sizes.short
                || checkout
                || sizes.holds_checkout;
            let wanted = is_root || sizes.private.max(sizes.blocks) >= smallest || telling;
            let listed = wanted && depth(&entry.path) <= LISTED_DEPTH;
            // Deeper than the list goes, it's counted in the folder at that depth; only when it
            // holds what would change a verdict does an item holding it go unoffered. What
            // Prompting Time keeps, and what's too deep or unnamed for its storage helper, is
            // marked whatever its depth (`EntryKind::Kept`, `TooDeep`, `Unnamed`).
            if telling && depth(&entry.path) == LISTED_DEPTH + 1 {
                seen.unoffered
                    .push((entry.path.clone(), Unoffered::Unlisted));
            }
            if listed && !own.is_empty() {
                seen.markers.insert(entry.path.clone(), own);
            }
            if listed && sizes.old.files > 0 {
                seen.old.insert(entry.path.clone(), sizes.old);
            }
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
                    measured_short: sizes.short,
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
            if let Some(name) = entry.path.file_name() {
                parent.markers.add(Markers::of_entry(name, true));
            }
            parent.sizes.private += sizes.private;
            parent.sizes.blocks += sizes.blocks;
            parent.sizes.files += sizes.files;
            parent.sizes.modified = parent.sizes.modified.max(sizes.modified);
            parent.sizes.holds_unreadable |= sizes.unreadable || sizes.holds_unreadable;
            parent.sizes.holds_checkout |= checkout || sizes.holds_checkout;
            parent.sizes.walked = true;
            parent.sizes.short |= sizes.short;
            parent.sizes.old.private += sizes.old.private;
            parent.sizes.old.files += sizes.old.files;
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

/// The scan lock's file in the scans folder: an flock, which the kernel lets go of when the process
/// holding it ends, however it ends.
const LOCK: &str = "scan.lock";

/// Takes `<state>/scans/scan.lock` for a scan about to run, held until the returned file drops;
/// None while another process holds it, so two scans of one state folder never run at once.
pub fn lock(state: &Path) -> Result<Option<fs::File>> {
    let path = state.join(state::SCANS).join(LOCK);
    let opened = fs::create_dir_all(state.join(state::SCANS)).and_then(|()| {
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
    });
    let file = opened.map_err(|error| format!("can't open {}: {error}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => {
            Err(format!("can't lock {}: {error}", path.display()))
        }
    }
}

/// How a scan file is named by when the scan started, such as `2026-12-23T06-00-12Z`; names sort
/// as their times do.
const FILE_TIME: &str = "%Y-%m-%dT%H-%M-%SZ";

/// Saves `scan` as `<state>/scans/<started_at>.json`, such as `2026-12-23T06-00-12Z.json`.
pub fn save(state: &Path, scan: &Scan) -> Result<PathBuf> {
    let started: Timestamp = scan
        .started_at
        .parse()
        .map_err(|error| format!("the scan's start {} isn't a time: {error}", scan.started_at))?;
    let path = state
        .join(state::SCANS)
        .join(format!("{}.json", started.strftime(FILE_TIME)));
    let text = serde_json::to_string(scan).expect("a scan is JSON");
    eevee_os::fs::write_atomic(&path, text.as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", path.display()))?;
    Ok(path)
}

/// The scan files with when each scan started, read from its name, oldest first. A file whose
/// name isn't a time is left out.
pub fn files(state: &Path) -> Result<Vec<(Timestamp, PathBuf)>> {
    let folder = state.join(state::SCANS);
    let names = match fs::read_dir(&folder) {
        Ok(names) => names,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("can't read {}: {error}", folder.display())),
    };
    let mut files: Vec<(Timestamp, PathBuf)> = names
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.strip_suffix(".json")?;
            let time = jiff::civil::DateTime::strptime(FILE_TIME, name)
                .ok()?
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .ok()?
                .timestamp();
            Some((time, path))
        })
        .collect();
    files.sort();
    Ok(files)
}

pub fn read(path: &Path) -> Result<Scan> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("can't read {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("{} is not a scan: {error}", path.display()))
}

/// The newest scan, or None before the first. A newest file it can't read or parse is an error
/// naming it, never a fall back to the scan before.
pub fn newest(state: &Path) -> Result<Option<Scan>> {
    Ok(newest_file(state)?.map(|(_, scan)| scan))
}

/// `newest`, with the file it's in.
pub fn newest_file(state: &Path) -> Result<Option<(PathBuf, Scan)>> {
    let Some((_, path)) = files(state)?.pop() else {
        return Ok(None);
    };
    let scan = read(&path)?;
    Ok(Some((path, scan)))
}

/// Takes the items a clean removed, by ID, out of `scan` without scanning again: each item, the
/// items inside it, and its folder in the tree go, and its sizes come off each folder and item
/// that held it, so the totals (`history::totals`) drop by what it held. Nothing else is measured
/// or checked again. An item the tree doesn't list on its own, deeper than the scan lists, comes
/// off its innermost listed folder by its own sizes.
pub fn drop_removed(scan: &mut Scan, removed: &[&str]) {
    for &id in removed {
        // An item, or else a part of one (`Item::parts`), which the tree always lists.
        let (sizes, old) = match scan.items.iter().position(|item| item.id == id) {
            Some(at) => {
                let item = scan.items.remove(at);
                ((item.private, item.blocks, 0), item.old_files)
            }
            None => match scan.items.iter().find_map(|item| part_of(item, id)) {
                Some(part) => ((0, 0, 0), part.old_files),
                None => continue,
            },
        };
        if !id.starts_with('/') {
            // Docker's items hold no path, and nothing holds them.
            continue;
        }
        let path = Path::new(id);
        let (private, blocks, files) = scan
            .roots
            .iter_mut()
            .find_map(|root| take_node(root, path))
            .unwrap_or(sizes);
        scan.items
            .retain(|inner| !Path::new(&inner.id).starts_with(path));
        for outer in &mut scan.items {
            if outer.id.starts_with('/') && path.starts_with(&outer.id) {
                outer.private = outer.private.saturating_sub(private);
                outer.blocks = outer.blocks.saturating_sub(blocks);
                outer.old_files = less_old(outer.old_files, old);
                let item = Path::new(&outer.id);
                outer
                    .parts
                    .retain(|part| !item.join(&part.path).starts_with(path));
            }
        }
        for root in &mut scan.roots {
            if let Ok(rest) = path.strip_prefix(&root.name)
                && !rest.as_os_str().is_empty()
            {
                shrink(root, rest, (private, blocks, files));
            }
        }
    }
    scan.items.sort_by(|a, b| {
        (b.private, b.blocks)
            .cmp(&(a.private, a.blocks))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Takes the old files a clean removed from the folder at `path` (`clean::How::OldFiles`), `freed`
/// by the scan, out of `scan`: off each listed folder on the way to it, and off each item and part
/// holding it, whose old files went with them, as `drop_removed` does for what went whole.
pub fn drop_old_files(scan: &mut Scan, path: &Path, freed: OldFiles) {
    for root in &mut scan.roots {
        if let Ok(rest) = path.strip_prefix(&root.name) {
            shrink(root, rest, (freed.private, freed.private, freed.files));
        }
    }
    for item in scan
        .items
        .iter_mut()
        .filter(|item| item.id.starts_with('/'))
    {
        let at = PathBuf::from(&item.id);
        if !path.starts_with(&at) {
            continue;
        }
        item.private = item.private.saturating_sub(freed.private);
        item.blocks = item.blocks.saturating_sub(freed.private);
        item.old_files = less_old(item.old_files, Some(freed));
        for part in &mut item.parts {
            let part_at = at.join(&part.path);
            if part_at.starts_with(path) {
                part.old_files = None;
            } else if path.starts_with(&part_at) {
                part.old_files = less_old(part.old_files, Some(freed));
            }
        }
    }
    scan.items.sort_by(|a, b| {
        (b.private, b.blocks)
            .cmp(&(a.private, a.blocks))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// `old` less `gone`, None once no old file is left.
fn less_old(old: Option<OldFiles>, gone: Option<OldFiles>) -> Option<OldFiles> {
    let (old, gone) = (old?, gone.unwrap_or_default());
    let files = old.files.saturating_sub(gone.files);
    (files > 0).then(|| OldFiles {
        private: old.private.saturating_sub(gone.private),
        files,
    })
}

/// The part of `item` whose path is `id`, if any.
pub fn part_of<'a>(item: &'a Item, id: &str) -> Option<&'a Part> {
    let below = Path::new(id).strip_prefix(&item.id).ok()?;
    item.parts
        .iter()
        .find(|part| Path::new(&part.path) == below)
}

/// The node the tree lists at `path`, if any.
pub fn node_at<'a>(roots: &'a [Node], path: &Path) -> Option<&'a Node> {
    roots.iter().find_map(|root| {
        let rest = path.strip_prefix(&root.name).ok()?;
        rest.components().try_fold(root, |node, name| {
            node.children
                .iter()
                .find(|child| child.name.as_str() == name.as_os_str())
        })
    })
}

/// Removes the node at `path` beneath `root`, returning its private, block, and file counts; None
/// when the tree doesn't list it on its own, or it is the root.
fn take_node(root: &mut Node, path: &Path) -> Option<(u64, u64, u64)> {
    let rest = path.strip_prefix(&root.name).ok()?;
    let names: Vec<String> = rest
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    let (last, folders) = names.split_last()?;
    let mut node = root;
    for name in folders {
        node = node.children.iter_mut().find(|child| &child.name == name)?;
    }
    let at = node.children.iter().position(|child| &child.name == last)?;
    let gone = node.children.remove(at);
    Some((gone.private, gone.blocks, gone.files))
}

/// Takes `sizes` off `node` and each listed folder beneath it on the way to `path`, which the tree
/// no longer lists, keeping each one's children largest first.
fn shrink(node: &mut Node, path: &Path, sizes: (u64, u64, u64)) {
    let (private, blocks, files) = sizes;
    node.private = node.private.saturating_sub(private);
    node.blocks = node.blocks.saturating_sub(blocks);
    node.files = node.files.saturating_sub(files);
    let Some(name) = path.components().next() else {
        return;
    };
    let name = name.as_os_str().to_string_lossy();
    if let Some(child) = node.children.iter_mut().find(|child| child.name == name) {
        shrink(child, path.strip_prefix(&*name).unwrap_or(path), sizes);
    }
    node.children.sort_by(|a, b| {
        (b.private, b.blocks)
            .cmp(&(a.private, a.blocks))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// `item-tree`: what `scan`'s tree lists in the item `id`, at any depth, each folder a clean may
/// take on its own, a part of the item or an item inside it, with its verdict.
pub fn item_tree(scan: &Scan, id: &str) -> Result<ItemTreeResponse> {
    let item = scan
        .items
        .iter()
        .find(|item| item.id == id)
        .ok_or_else(|| format!("{id} isn't an item in Trubbish's newest scan"))?;
    let whole_only = (!kinds::by_id(&item.kind).is_some_and(|kind| kind.parts))
        .then(|| format!("{}: only the whole item goes", item.label));
    let tree = id
        .starts_with('/')
        .then(|| node_at(&scan.roots, Path::new(id)))
        .flatten()
        .map(|node| tree_node(node, Path::new(id), item, scan));
    Ok(ItemTreeResponse {
        format: 1,
        id: id.to_owned(),
        whole_only,
        tree,
    })
}

/// `node`, at `path` in `item`, as `item_tree` prints it.
fn tree_node(node: &Node, path: &Path, item: &Item, scan: &Scan) -> TreeNode {
    let id = path.display().to_string();
    let mut old_files = None;
    let judged = if node.kind != NodeKind::Folder || id == item.id {
        None
    } else if let Some(part) = part_of(item, &id) {
        old_files = crate::clean::old_files_offer(scan, &id)
            .ok()
            .map(|offer| offer.old);
        Some((part.verdict.clone(), part.written_recently.clone()))
    } else {
        scan.items
            .iter()
            .find(|inner| inner.id == id)
            .map(|inner| (inner.verdict.clone(), inner.written_recently.clone()))
    };
    let (verdict, written_recently) = judged.unzip();
    TreeNode {
        name: node.name.clone(),
        kind: node.kind,
        private: node.private,
        blocks: node.blocks,
        files: node.files,
        modified: node.modified,
        verdict,
        written_recently: written_recently.flatten(),
        old_files,
        children: node
            .children
            .iter()
            .map(|child| tree_node(child, &path.join(&child.name), item, scan))
            .collect(),
        path: id,
    }
}

/// The newest scan, its verdicts judged again with the Keep list as it is now, so `keep` and
/// `unkeep` show at once rather than at the next scan.
pub fn newest_judged(state: &Path, home: &Path) -> Result<Option<Scan>> {
    let Some(mut scan) = newest(state)? else {
        return Ok(None);
    };
    let keep = crate::keep::load(state, home, &crate::keep::shared_file(home))?;
    judge(&mut scan, &keep);
    Ok(Some(scan))
}

/// Judges every item of `scan` again from its checks, with the Keep list `keep`.
fn judge(scan: &mut Scan, keep: &Keep) {
    for item in &mut scan.items {
        if let Some(kind) = kinds::by_id(&item.kind) {
            let kept = keep.why(&item.id);
            checks::judge_item(item, &kind.if_unused, kept, scan.recent_hours);
            checks::judge_parts(item, &kind.if_unused, keep, scan.recent_hours);
        }
    }
    checks::judge_nested(&mut scan.items);
}

/// The folder `id` names in `scan`, an item or a folder judged in one (`Item::parts`): its item's
/// index, the item's kind, and what its checks look at, in the project the scan found the item in.
/// Docker's items hold no folder.
pub fn checked_at(scan: &Scan, id: &str) -> Result<(usize, &'static Kind, Target)> {
    let at = (scan.items.iter())
        .position(|item| item.id == id)
        .or_else(|| (scan.items.iter()).position(|item| part_of(item, id).is_some()))
        .ok_or_else(|| {
            format!(
                "{id} isn't an item in Trubbish's newest scan, nor a folder judged in one; \
                 list_items and item_tree name them"
            )
        })?;
    let item = &scan.items[at];
    if !item.id.starts_with('/') {
        return Err(format!(
            "{id} is Docker's, which only a scan checks again; call scan_now"
        ));
    }
    let kind = kinds::by_id(&item.kind)
        .ok_or_else(|| format!("{id} is of a kind this Trubbish doesn't know; scan again"))?;
    let target = Target::Path {
        path: PathBuf::from(id),
        project: project_of(scan, Path::new(&item.id)),
        main_checkout: id == item.id && matches!(kind.matches, kinds::Match::GitClone),
    };
    Ok((at, kind, target))
}

/// The project of the item at `path`, as `kinds::recognize` found it: the checkout above it, which
/// is always an item, else the folder holding it.
fn project_of(scan: &Scan, path: &Path) -> PathBuf {
    let checkout = |folder: &Path| {
        (scan.items.iter()).any(|item| {
            Path::new(&item.id) == folder
                && kinds::by_id(&item.kind).is_some_and(|kind| kind.is_checkout())
        })
    };
    (path.ancestors().skip(1))
        .find(|folder| checkout(folder))
        .or(path.parent())
        .unwrap_or(path)
        .to_owned()
}

/// Runs again, against `machine` now, the checks of the item of `scan` that is, or holds, the folder
/// `id` names, and of every folder judged in that item, keeping what a clean refuses of each
/// (`checks::UNOFFERED`), which the machine doesn't change; then judges `scan` again with `keep`.
/// Nothing is walked or measured again, so a recent write counts from the scan's last write.
pub fn recheck_in(scan: &mut Scan, id: &str, machine: &Machine, keep: &Keep) -> Result<()> {
    let (at, kind, _) = checked_at(scan, id)?;
    let path = PathBuf::from(&scan.items[at].id);
    let project = project_of(scan, &path);
    let target = Target::Path {
        path: path.clone(),
        project: project.clone(),
        main_checkout: matches!(kind.matches, kinds::Match::GitClone),
    };
    let refused = |checks: &[CheckResult]| -> Vec<CheckResult> {
        (checks.iter())
            .filter(|check| check.check == checks::UNOFFERED)
            .cloned()
            .collect()
    };
    let item = &mut scan.items[at];
    let mut checked = checks::run(kind, &target, item.modified, machine);
    checked.extend(refused(&item.checks));
    item.checks = checked;
    for part in &mut item.parts {
        let target = Target::Path {
            path: path.join(&part.path),
            project: project.clone(),
            main_checkout: false,
        };
        let mut in_use: Vec<CheckResult> = checks::run(kind, &target, part.modified, machine)
            .into_iter()
            .filter(|check| check.in_use)
            .collect();
        in_use.extend(refused(&part.in_use));
        part.in_use = in_use;
    }
    judge(scan, keep);
    Ok(())
}

/// `recheck`: `recheck_in` on the newest scan with the machine now, saved in place in that scan's
/// file, as a clean's `drop_removed` is, rather than scanning again. Returns the scan.
///
/// It takes no lock: a clean finishing at the same moment rewrites the same file, and one of the
/// two writes is lost until the next scan. The agent rechecks and cleans one after the other; if a
/// lost write is ever seen, take a lock both hold.
pub fn recheck(state: &Path, home: &Path, id: &str) -> Result<Scan> {
    let (file, mut scan) = newest_file(state)?
        .ok_or_else(|| "Trubbish hasn't scanned yet; call scan_now".to_string())?;
    let keep = crate::keep::load(state, home, &crate::keep::shared_file(home))?;
    let (_, kind, _) = checked_at(&scan, id)?;
    let disk = crate::disk::choose(home)?;
    let needs_docker =
        (kind.checks.iter()).any(|check| matches!(check, checks::Check::ContainerUses));
    let machine = Machine {
        disk: disk.as_ref(),
        holders: disk.holders(),
        docker: if needs_docker {
            disk.docker()
        } else {
            Ok(None)
        },
        now: Timestamp::now().as_second(),
        recent_hours: scan.recent_hours,
    };
    recheck_in(&mut scan, id, &machine, &keep)?;
    let text = serde_json::to_string(&scan).expect("a scan is JSON");
    eevee_os::fs::write_atomic(&file, text.as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", file.display()))?;
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::disk::{Direct, Fake};
    use crate::page_types::Verdict;

    const MIB: u64 = 1 << 20;

    /// A scan with the default settings but `smallest`, the home folder `/home`, and an empty
    /// Keep list.
    fn scan(disk: &dyn Disk, roots: &[PathBuf], smallest: u64) -> Scan {
        let settings = Settings {
            smallest,
            ..Settings::default()
        };
        super::scan(
            disk,
            Path::new("/home"),
            roots,
            &settings,
            &Keep::default(),
            &mut Progress::unwritten(Path::new("/home")),
        )
    }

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
    fn a_newest_scan_it_cant_parse_is_an_error_naming_it() {
        let state = tempfile::tempdir().unwrap();
        let disk = fake(json!([
            folder("/home"),
            file("/home/a", 300 * MIB, 300 * MIB)
        ]));
        let mut readable = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        readable.started_at = "2026-12-23T06:00:00Z".into();
        save(state.path(), &readable).unwrap();
        fs::write(
            state
                .path()
                .join(state::SCANS)
                .join("2026-12-23T17-38-21Z.json"),
            r#"{"started_at":"2026-12-23T17:38:21Z"}"#,
        )
        .unwrap();
        let Err(error) = newest(state.path()) else {
            panic!("a newest scan it can't parse read as a scan");
        };
        assert!(
            error.contains("2026-12-23T17-38-21Z.json is not a scan"),
            "{error}"
        );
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

    /// A worktree with a Rust project in it, its Cargo.toml and .git file too small to list, and a
    /// Docker volume: each is an item with its checks' results and verdict.
    #[test]
    fn items_are_recognized_checked_and_judged() {
        let now = Timestamp::now().as_second();
        let disk = Fake::from_json(
            &json!({
                "entries": [
                    folder("/home"),
                    folder("/home/wt"),
                    {"path": "/home/wt/.git", "kind": "file", "private": 100, "blocks": 4096},
                    {"path": "/home/wt/Cargo.toml", "kind": "file", "private": 100, "blocks": 4096, "mtime": now - 9 * 86_400},
                    folder("/home/wt/target"),
                    {"path": "/home/wt/target/a", "kind": "file", "private": 300 * MIB, "blocks": 300 * MIB, "mtime": now - 9 * 86_400},
                ],
                "git": {"/home/wt": {"unpushed": 2}},
                "docker": {"volumes": [{"name": "a".repeat(64), "size": 200 * MIB}, {"name": "tiny", "size": MIB}]}
            })
            .to_string(),
        )
        .unwrap();
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let items: Vec<(&str, &str, &Verdict)> = scan
            .items
            .iter()
            .map(|item| (item.id.as_str(), item.kind.as_str(), &item.verdict))
            .collect();
        let volume = format!("docker:volume:{}", "a".repeat(64));
        assert_eq!(
            items,
            [
                (
                    "/home/wt",
                    "git-worktree",
                    &Verdict::InUse {
                        reasons: vec!["holds 2 commits on no remote".into()]
                    }
                ),
                ("/home/wt/target", "cargo-target", &Verdict::CanBeDeleted),
                (
                    volume.as_str(),
                    "docker-volume-unnamed",
                    &Verdict::CanBeDeleted
                ),
            ]
        );
        assert_eq!(
            scan.items[1]
                .checks
                .iter()
                .map(|check| check.check.as_str())
                .collect::<Vec<_>>(),
            [
                "processes",
                "project_processes",
                "containers",
                "recent_writes"
            ]
        );
        assert!(scan.items[1].temporary);
        assert!(!scan.items[0].temporary);
    }

    /// A Rust project whose `target/debug` was written an hour ago and `target/release` 9 days
    /// ago, each 300 MiB, with `machine`'s processes, and `prefix` its folder in `/home`.
    fn build_output(prefix: &str, processes: serde_json::Value) -> Fake {
        build_output_and(prefix, processes, Vec::new())
    }

    /// `build_output`, with `extra` entries too.
    fn build_output_and(
        prefix: &str,
        processes: serde_json::Value,
        extra: Vec<serde_json::Value>,
    ) -> Fake {
        let now = Timestamp::now().as_second();
        let file = |path: &str, mtime: i64| json!({"path": format!("/home/{prefix}/{path}"), "kind": "file", "private": 300 * MIB, "blocks": 300 * MIB, "mtime": mtime});
        let folder =
            |path: &str| json!({"path": format!("/home/{prefix}/{path}"), "kind": "folder"});
        let mut entries = vec![json!({"path": "/home", "kind": "folder"})];
        let mut at = String::new();
        for name in prefix.split('/') {
            at = if at.is_empty() {
                name.to_owned()
            } else {
                format!("{at}/{name}")
            };
            entries.push(json!({"path": format!("/home/{at}"), "kind": "folder"}));
        }
        entries.extend([
            json!({"path": format!("/home/{prefix}/Cargo.toml"), "kind": "file", "private": 100, "blocks": 4096, "mtime": now - 9 * 86_400}),
            folder("target"),
            folder("target/debug"),
            folder("target/debug/deps"),
            file("target/debug/deps/a", now - 3600),
            folder("target/release"),
            file("target/release/b", now - 9 * 86_400),
        ]);
        entries.extend(extra);
        Fake::from_json(&json!({"entries": entries, "processes": processes}).to_string()).unwrap()
    }

    /// Each part's path and verdict.
    fn parts(item: &Item) -> Vec<(&str, &Verdict)> {
        item.parts
            .iter()
            .map(|part| (part.path.as_str(), &part.verdict))
            .collect()
    }

    /// A folder in build output is judged alone, by its own last write: `release` can go while
    /// `debug` is written to. With no process in it or its project, a recent write makes the
    /// target and `debug` Check first, written recently, saying what cleaning them costs.
    #[test]
    fn each_folder_in_build_output_is_judged_by_its_own_last_write() {
        let scan = scan(
            &build_output("app", json!([])),
            &[PathBuf::from("/home")],
            100 * MIB,
        );
        let target = &scan.items[0];
        assert_eq!(target.id, "/home/app/target");
        assert_eq!(target.verdict, Verdict::CheckFirst);
        assert!(target.written_recently.is_some());
        let recent = (target.checks.iter())
            .find(|check| check.check == checks::RECENT_WRITES)
            .unwrap();
        assert!(recent.in_use);
        assert_eq!(
            recent.says,
            "written 1 h ago — something may still be building here; cleaning means the next \
             build starts from scratch"
        );
        assert_eq!(
            parts(target),
            [
                ("debug", &Verdict::CheckFirst),
                ("debug/deps", &Verdict::CheckFirst),
                ("release", &Verdict::CanBeDeleted)
            ]
        );
        assert!(target.parts[0].written_recently.is_some());
        // Only folders are parts, and only in a kind whose folders go on their own.
        assert!(scan.items.iter().skip(1).all(|item| item.parts.is_empty()));
    }

    /// The scan counts the files written before the recent-write window in build output and each
    /// folder in it, and a clean offers to take them from what only a recent write holds back:
    /// the whole `target/` and `debug`, written to an hour ago, but not `release`, which goes
    /// whole, nor `debug/deps`, which holds no old file.
    #[test]
    fn old_files_are_counted_and_offered_where_only_a_recent_write_holds_it_back() {
        let old = Timestamp::now().as_second() - 9 * 86_400;
        let disk = build_output_and(
            "app",
            json!([]),
            vec![
                json!({"path": "/home/app/target/debug/old", "kind": "file", "private": 200 * MIB, "blocks": 200 * MIB, "mtime": old}),
            ],
        );
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let target = &scan.items[0];
        let old = |mib: u64, files: u64| {
            Some(OldFiles {
                private: mib * MIB,
                files,
            })
        };
        assert_eq!(target.old_files, old(500, 2));
        let part = |path: &str| target.parts.iter().find(|part| part.path == path).unwrap();
        assert_eq!(part("debug").old_files, old(200, 1));
        assert_eq!(part("debug/deps").old_files, None);
        assert_eq!(part("release").old_files, old(300, 1));
        let offered = |id: &str| crate::clean::old_files_offered(&scan, id);
        assert_eq!(offered("/home/app/target"), Some((500 * MIB, 300 * MIB)));
        assert_eq!(
            offered("/home/app/target/debug"),
            Some((200 * MIB, 300 * MIB))
        );
        assert_eq!(offered("/home/app/target/debug/deps"), None);
        assert_eq!(offered("/home/app/target/release"), None);
        // Only a kind whose old files may go alone counts them.
        assert!(
            scan.items
                .iter()
                .skip(1)
                .all(|item| item.old_files.is_none())
        );
    }

    /// A checkout in build output, such as one a build script cloned, keeps the folder holding it
    /// from going on its own, but says nothing more of the item, which goes whole as before.
    #[test]
    fn a_checkout_in_a_part_keeps_only_that_part_from_going_alone() {
        let old = Timestamp::now().as_second() - 9 * 86_400;
        let file = |path: &str, size: u64| json!({"path": path, "kind": "file", "private": size, "blocks": size, "mtime": old});
        let disk = Fake::from_json(
            &json!({
                "entries": [
                    folder("/home"),
                    folder("/home/app"),
                    file("/home/app/Cargo.toml", 100),
                    folder("/home/app/target"),
                    folder("/home/app/target/debug"),
                    folder("/home/app/target/debug/repo"),
                    folder("/home/app/target/debug/repo/.git"),
                    file("/home/app/target/debug/repo/.git/HEAD", 100),
                    file("/home/app/target/debug/a", 300 * MIB),
                    folder("/home/app/target/release"),
                    file("/home/app/target/release/b", 300 * MIB),
                ],
                "git": {"/home/app/target/debug/repo": {}}
            })
            .to_string(),
        )
        .unwrap();
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let target = scan
            .items
            .iter()
            .find(|item| item.id == "/home/app/target")
            .unwrap();
        // As before parts: Check first, as the clean checkout it holds is.
        assert_eq!(target.verdict, Verdict::CheckFirst);
        assert_eq!(
            parts(target),
            [
                (
                    "debug",
                    &Verdict::InUse {
                        reasons: vec![
                            "/home/app/target/debug/repo is a checkout, which goes only with the whole Rust build output".into()
                        ]
                    }
                ),
                ("release", &Verdict::CanBeDeleted),
            ]
        );
    }

    /// cargo working in the project above `target/` keeps it In use, written an hour ago or not:
    /// a recent write makes build output Check first only when nothing else uses it.
    #[test]
    fn a_cargo_in_the_project_keeps_build_output_written_recently_in_use() {
        let disk = build_output(
            "app",
            json!([{"pid": 7, "name": "cargo", "cwd": "/home/app", "files": []}]),
        );
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let target = &scan.items[0];
        let Verdict::InUse { reasons } = &target.verdict else {
            panic!("{:?}", target.verdict)
        };
        assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("cargo (process 7)")),
            "{reasons:?}"
        );
        assert_eq!(target.written_recently, None);
        assert!(crate::clean::old_files_offered(&scan, &target.id).is_none());
    }

    /// Once the cargo in the project ends, a recheck runs the target's checks and its folders'
    /// again without scanning: the target becomes Check first, written recently, with its old files
    /// offered; `holding` names the cargo while it runs.
    #[test]
    fn a_recheck_judges_an_item_again_from_the_processes_now() {
        let cargo = json!([{"pid": 7, "name": "cargo", "cwd": "/home/app/crates/x", "files": []}]);
        let busy = build_output("app", cargo);
        let mut scan = scan(&busy, &[PathBuf::from("/home")], 100 * MIB);
        let id = scan.items[0].id.clone();
        assert!(matches!(scan.items[0].verdict, Verdict::InUse { .. }));
        let recent_hours = scan.recent_hours;
        fn machine(disk: &Fake, recent_hours: u32) -> Machine<'_> {
            Machine {
                disk,
                holders: disk.holders(),
                docker: Ok(None),
                now: Timestamp::now().as_second(),
                recent_hours,
            }
        }
        let (_, kind, target) = checked_at(&scan, &id).unwrap();
        let held = checks::holding(kind, &target, &busy.holders().unwrap()).unwrap();
        assert_eq!(
            held.iter().map(|holder| holder.pid).collect::<Vec<_>>(),
            [7]
        );

        let ended = build_output("app", json!([]));
        let release = format!("{id}/release");
        recheck_in(
            &mut scan,
            &release,
            &machine(&ended, recent_hours),
            &Keep::default(),
        )
        .unwrap();
        let target = &scan.items[0];
        assert_eq!(target.verdict, Verdict::CheckFirst, "{target:?}");
        assert!(target.written_recently.is_some());
        assert!(crate::clean::old_files_offered(&scan, &id).is_some());
        assert_eq!(
            part_of(target, &release).unwrap().verdict,
            Verdict::CanBeDeleted
        );
        assert!(
            checked_at(&scan, "docker:volume:db").is_err()
                && recheck_in(
                    &mut scan,
                    "/home/nowhere",
                    &machine(&ended, recent_hours),
                    &Keep::default()
                )
                .is_err()
        );
    }

    /// A process holding a file in `release`, working outside the project, holds only `release`.
    #[test]
    fn a_process_holding_a_file_in_a_part_holds_only_that_part() {
        let disk = build_output(
            "app",
            json!([{"pid": 41, "name": "lldb", "cwd": "/home/elsewhere", "files": ["/home/app/target/release/b"]}]),
        );
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let target = &scan.items[0];
        let held = "lldb (process 41) holds b";
        assert_eq!(
            parts(target)[2],
            (
                "release",
                &Verdict::InUse {
                    reasons: vec![held.into()]
                }
            )
        );
        let Verdict::InUse { reasons } = &target.verdict else {
            panic!("{:?}", target.verdict)
        };
        assert!(
            reasons.contains(&format!("holds release, which is in use: {held}")),
            "{reasons:?}"
        );
        // `debug` is held by its own recent write alone, not by the process.
        assert!(
            target.parts[0]
                .in_use
                .iter()
                .all(|check| check.check == checks::RECENT_WRITES)
        );
    }

    /// A part in a place Trubbish never deletes from is never offered, as its item isn't.
    #[test]
    fn a_part_in_a_protected_place_is_not_offered() {
        let disk = build_output("Library/Mobile Documents/app", json!([]));
        let scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let target = &scan.items[0];
        assert_eq!(target.id, "/home/Library/Mobile Documents/app/target");
        let release = &target.parts[2];
        assert_eq!(release.path, "release");
        let Verdict::InUse { reasons } = &release.verdict else {
            panic!("{:?}", release.verdict)
        };
        assert_eq!(
            reasons,
            &[
                "it is in or holds /home/Library/Mobile Documents, which Trubbish never deletes from"
            ]
        );
    }

    /// After a clean, a removed item, the items in it, and its folder leave the scan, and its
    /// sizes come off the folders and items that held it; Docker's item goes on its own.
    #[test]
    fn dropping_removed_items_takes_their_sizes_off_what_held_them() {
        let old = Timestamp::now().as_second() - 9 * 86_400;
        let disk = Fake::from_json(
            &json!({
                "space": {"total": 1000 * MIB, "free": 400 * MIB},
                "entries": [
                    folder("/home"),
                    folder("/home/wt"),
                    {"path": "/home/wt/.git", "kind": "file", "private": 100, "blocks": 4096},
                    {"path": "/home/wt/Cargo.toml", "kind": "file", "private": 100, "blocks": 4096, "mtime": old},
                    {"path": "/home/wt/data", "kind": "file", "private": 150 * MIB, "blocks": 150 * MIB, "mtime": old},
                    folder("/home/wt/target"),
                    {"path": "/home/wt/target/a", "kind": "file", "private": 300 * MIB, "blocks": 300 * MIB, "mtime": old},
                    folder("/home/app"),
                    {"path": "/home/app/Cargo.toml", "kind": "file", "private": 100, "blocks": 4096, "mtime": old},
                    folder("/home/app/target"),
                    {"path": "/home/app/target/a", "kind": "file", "private": 200 * MIB, "blocks": 200 * MIB, "mtime": old},
                ],
                "git": {"/home/wt": {}},
                "docker": {"volumes": [{"name": "a".repeat(64), "size": 200 * MIB}]}
            })
            .to_string(),
        )
        .unwrap();
        let mut scan = scan(&disk, &[PathBuf::from("/home")], 100 * MIB);
        let ids = |scan: &Scan| -> Vec<String> {
            scan.items.iter().map(|item| item.id.clone()).collect()
        };
        let volume = format!("docker:volume:{}", "a".repeat(64));
        assert_eq!(
            ids(&scan),
            [
                "/home/wt",
                "/home/wt/target",
                "/home/app/target",
                volume.as_str()
            ]
        );
        let before = crate::history::totals(&scan.items);

        drop_removed(&mut scan, &["/home/wt/target", volume.as_str()]);
        // Still largest first, the worktree now after the other target/.
        assert_eq!(ids(&scan), ["/home/app/target", "/home/wt"]);
        assert_eq!(
            outline(&scan.roots[0]),
            [
                "/home 350/350",
                "  app 200/200",
                "    target 200/200",
                "      a 200/200",
                "  wt 150/150",
                "    data 150/150",
            ]
        );
        assert_eq!(scan.roots[0].files, 5);
        // The worktree holds what it held less its target/.
        assert_eq!(scan.items[1].private / MIB, 150);
        let after = crate::history::totals(&scan.items);
        assert_eq!(
            before.can_be_deleted - after.can_be_deleted,
            500 * MIB,
            "the target/ and the volume"
        );
        assert_eq!(after.check_first, before.check_first);

        // An ID that isn't an item changes nothing; the worktree goes with what's in it.
        drop_removed(&mut scan, &["/home/app"]);
        drop_removed(&mut scan, &["/home/wt"]);
        assert_eq!(ids(&scan), ["/home/app/target"]);
        assert_eq!(
            outline(&scan.roots[0]),
            [
                "/home 200/200",
                "  app 200/200",
                "    target 200/200",
                "      a 200/200"
            ]
        );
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
        // The file's blocks once, and the folders' own, which ext4 counts and APFS doesn't.
        let blocks: u64 = [root.join("a/file"), root.join("a"), root.clone()]
            .iter()
            .map(|path| std::os::unix::fs::MetadataExt::blocks(&fs::metadata(path).unwrap()) * 512)
            .sum();

        let scan = scan(&Direct::new(&root), std::slice::from_ref(&root), MIB);
        assert_eq!(scan.roots[0].blocks, blocks);
        assert_eq!(scan.roots[0].files, 1);
    }
}
