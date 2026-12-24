//! A running scan's progress, `<state>/scan-progress.json`: the step it's on and when each
//! started, the root and the folder being read, the folders and files seen so far, the bytes on
//! disk they hold, how many files a second it counts, the disk map so far, and a log of what it
//! has seen. The walk calls `Progress` for every entry; it writes the file at most once a second,
//! and as each root and step starts and ends, so the page (`scan-progress`) and Trubbish's status
//! line show a first scan, which takes minutes on a full disk, getting on. There is no total to
//! measure it against, so nothing here is a percentage.
//!
//! The map holds the folders in each root and the folders in those, from their entries, which the
//! walk gives after everything beneath them; a folder in a root still being walked is a busy tile
//! with what is counted in it so far. The file stays small however many folders there are: at most
//! `MAX_TILES` tiles, the smallest folded into their root's or their folder's tile, and the last
//! `MAX_LOG` lines of the log.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use prompting_time_plugin::{RUN_LOCK, run_lock};

use crate::page_types::{
    Item, ScanLogLine, ScanProgress, ScanProgressResponse, ScanStep, ScanStepStart, ScanTile,
    Verdict,
};
use crate::{Result, state};

/// The most often the walk rewrites the progress file, which Prompting Time watches.
const EVERY: Duration = Duration::from_secs(1);
/// The most tiles the progress file holds, the folders in the roots and in those together.
pub const MAX_TILES: usize = 150;
/// The most lines of the log the progress file holds, the newest.
pub const MAX_LOG: usize = 50;
/// The files-per-second rate counts the files of about this long before the last write.
const RATE_WINDOW: Duration = Duration::from_secs(5);
/// A folder in a root goes in the log as it's finished when it holds at least this much; most
/// smaller ones, such as `/tmp`'s many small folders, would push everything else out of it.
const LOG_TOP: u64 = 1 << 20;
/// A folder in a folder in a root goes in the log when it holds at least this much.
const LOG_INNER: u64 = 1 << 30;
/// The checks' progress goes in the log after each this many items.
const CHECKED_EVERY: usize = 10;

/// A folder's sizes, as the scan counts them (`scan::Sizes`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Counted {
    pub private: u64,
    pub blocks: u64,
    pub files: u64,
}

/// A tile on the map, with the root it is in, as shown, such as `~`.
#[derive(Clone, Debug)]
struct Top {
    root: String,
    tile: ScanTile,
}

impl Top {
    /// The tile standing for the smaller folders in `root`.
    fn is_rest(&self) -> bool {
        self.tile.rest
    }
}

/// The root the walk is in, and what was counted when it started.
struct Walking {
    path: PathBuf,
    shown: String,
    files: u64,
    bytes: u64,
    started: Instant,
}

/// What a scan has counted so far, and when it last wrote it.
pub struct Progress {
    /// None when nothing reads it, as in unit tests.
    file: Option<PathBuf>,
    home: PathBuf,
    started: Instant,
    throttle: Throttle,
    now: ScanProgress,
    walking: Option<Walking>,
    /// The finished folders in the roots, folded down to about `MAX_TILES` as they come.
    tops: Vec<Top>,
    /// The folders in the root the walk is in that it hasn't finished, as busy tiles, by path.
    open: Vec<(PathBuf, ScanTile)>,
    /// The place in `open` of the folder the last entry was in, where the next one most likely is.
    last: usize,
    log: VecDeque<ScanLogLine>,
    /// Files counted at each write, for the rate.
    rate: VecDeque<(Instant, u64)>,
    to_check: usize,
    checked: usize,
}

impl Progress {
    /// Progress written to `<state>/scan-progress.json`, its paths shown from `home`.
    pub fn new(state: &Path, home: &Path) -> Progress {
        Progress::to(Some(state.join(state::SCAN_PROGRESS)), home)
    }

    /// Progress counted and never written.
    #[cfg(test)]
    pub fn unwritten(home: &Path) -> Progress {
        Progress::to(None, home)
    }

    fn to(file: Option<PathBuf>, home: &Path) -> Progress {
        let mut progress = Progress {
            file,
            home: home.to_owned(),
            started: Instant::now(),
            throttle: Throttle::new(EVERY),
            now: ScanProgress {
                started_at: Timestamp::now().to_string(),
                step: ScanStep::Walking,
                root: None,
                folders: 0,
                files: 0,
                bytes: 0,
                elapsed_seconds: 0,
                steps: Vec::new(),
                current: None,
                files_per_second: 0,
                tiles: Vec::new(),
                log: Vec::new(),
            },
            walking: None,
            tops: Vec::new(),
            open: Vec::new(),
            last: 0,
            log: VecDeque::new(),
            rate: VecDeque::new(),
            to_check: 0,
            checked: 0,
        };
        progress.step(ScanStep::Walking);
        progress
    }

    /// `path` as the page shows it: from the home folder, such as `~/repos`, else whole.
    fn shown(&self, path: &Path) -> String {
        shown(&self.home, path)
    }

    fn step(&mut self, step: ScanStep) {
        self.now.step = step;
        self.now.steps.push(ScanStepStart {
            step,
            at: second_now(),
            after_seconds: self.started.elapsed().as_secs(),
        });
    }

    fn say(&mut self, text: String) {
        if self.log.len() == MAX_LOG {
            self.log.pop_front();
        }
        self.log.push_back(ScanLogLine {
            at: second_now(),
            text,
        });
    }

    /// The walk starts on `root`.
    pub fn root(&mut self, root: &Path) {
        let shown = self.shown(root);
        self.say(format!("Walking {shown}"));
        self.walking = Some(Walking {
            path: root.to_owned(),
            shown,
            files: self.now.files,
            bytes: self.now.bytes,
            started: Instant::now(),
        });
        self.now.root = Some(root.display().to_string());
        self.write();
    }

    /// The busy tile of the folder in the root that holds `path`, which is deeper than that
    /// folder; None for the root and what's directly in it.
    fn open_for(&mut self, path: &Path) -> Option<&mut ScanTile> {
        // Entries come a folder's listing at a time, so most are in the last entry's folder.
        if self
            .open
            .get(self.last)
            .is_some_and(|(open, _)| path.starts_with(open) && path != open)
        {
            return Some(&mut self.open[self.last].1);
        }
        let root = &self.walking.as_ref()?.path;
        let mut parts = path.strip_prefix(root).ok()?.components();
        let top = root.join(parts.next()?);
        parts.next()?;
        self.last = match self.open.iter().position(|(open, _)| *open == top) {
            Some(at) => at,
            None => {
                let tile = tile(self.shown(&top), Counted::default(), true);
                self.open.push((top, tile));
                self.open.len() - 1
            }
        };
        Some(&mut self.open[self.last].1)
    }

    /// The walk finished a folder `depth` below its root, whose own entry takes `own` and which
    /// holds `whole`, its own entry included.
    pub fn folder(&mut self, path: &Path, depth: usize, own: Counted, whole: Counted) {
        self.now.folders += 1;
        self.now.bytes += own.blocks;
        match depth {
            0 => {}
            1 => {
                let shown = self.shown(path);
                let (children, folded) = match self.open.iter().position(|(open, _)| open == path) {
                    Some(at) => {
                        let (_, open) = self.open.swap_remove(at);
                        self.last = 0;
                        (open.children, open.folded)
                    }
                    None => (Vec::new(), 0),
                };
                if whole.private.max(whole.blocks) >= LOG_TOP {
                    self.say(format!("{shown}: {}", sizes_words(whole)));
                }
                let mut finished = tile(shown, whole, false);
                finished.children = children;
                finished.folded = folded;
                let root = self
                    .walking
                    .as_ref()
                    .map_or_else(String::new, |walking| walking.shown.clone());
                self.tops.push(Top {
                    root,
                    tile: finished,
                });
                let held: usize = self
                    .tops
                    .iter()
                    .map(|top| 1 + top.tile.children.len())
                    .sum();
                if held > 2 * MAX_TILES {
                    self.tops = bound(std::mem::take(&mut self.tops), MAX_TILES);
                }
            }
            _ => {
                let shown = (depth == 2).then(|| self.shown(path));
                if let Some(top) = self.open_for(path) {
                    top.private += own.private;
                    top.blocks += own.blocks;
                    if let Some(shown) = &shown {
                        top.children.push(tile(shown.clone(), whole, false));
                        if top.children.len() > 2 * MAX_TILES {
                            fold_children(top, MAX_TILES);
                        }
                    }
                }
                if let Some(shown) = shown
                    && whole.private.max(whole.blocks) >= LOG_INNER
                {
                    self.say(format!("{shown}: {}", sizes_words(whole)));
                }
            }
        }
        self.tick(path);
    }

    /// The walk counted a file (or link) at `path` that frees `private` and takes `blocks`.
    pub fn file(&mut self, path: &Path, private: u64, blocks: u64) {
        self.now.files += 1;
        self.now.bytes += blocks;
        if let Some(top) = self.open_for(path) {
            top.private += private;
            top.blocks += blocks;
            top.files += 1;
        }
        self.tick(path);
    }

    /// The walk couldn't read the folder at `path`.
    pub fn unreadable(&mut self, path: &Path) {
        let shown = self.shown(path);
        self.say(format!("{shown}: Not readable"));
    }

    /// The walk of a root is done.
    pub fn walked(&mut self) {
        if let Some(walking) = self.walking.take() {
            // A walk that failed partway leaves folders it never finished.
            for (_, mut open) in std::mem::take(&mut self.open) {
                open.busy = false;
                self.tops.push(Top {
                    root: walking.shown.clone(),
                    tile: open,
                });
            }
            self.tops = bound(std::mem::take(&mut self.tops), MAX_TILES);
            self.say(format!(
                "Walked {}: {}, {} in {}",
                walking.shown,
                count(self.now.files - walking.files, "file"),
                size(self.now.bytes - walking.bytes),
                duration(walking.started.elapsed().as_secs())
            ));
        }
        self.now.current = None;
        self.write();
    }

    /// The walk is done; the scan checks what uses each item it recognized.
    pub fn checking(&mut self) {
        self.step(ScanStep::Checking);
        self.now.root = None;
        self.now.current = None;
        self.write();
    }

    /// The scan recognized `items` to check.
    pub fn checks_items(&mut self, items: usize) {
        self.to_check = items;
        self.say(format!(
            "Checking what uses {}",
            count(items as u64, "item")
        ));
        self.write();
    }

    /// The checks of `item` are done: the log gets the checks' progress every `CHECKED_EVERY`
    /// items, and the items found in use by a program and the large ones that can be deleted.
    pub fn checked(&mut self, item: &Item) {
        self.checked += 1;
        let name = if item.id.starts_with('/') {
            self.shown(Path::new(&item.name))
        } else {
            item.name.clone()
        };
        if let Some(verdict) = notable(item) {
            self.say(format!("{name}: {verdict}"));
        }
        if self.checked.is_multiple_of(CHECKED_EVERY) || self.checked == self.to_check {
            self.say(format!(
                "Checked {} of {}",
                self.checked,
                count(self.to_check as u64, "item")
            ));
        }
        if self.throttle.due(Instant::now()) {
            self.put();
        }
    }

    /// The checks are done; the scan is being saved.
    pub fn saving(&mut self) {
        self.step(ScanStep::Saving);
        self.write();
    }

    /// The scan is saved with `items` items.
    pub fn saved(&mut self, items: usize) {
        self.say(format!("Saved the scan: {}", count(items as u64, "item")));
        self.write();
    }

    /// Writes the progress when a second has passed since it last did, the folder being read being
    /// the one holding `path`.
    fn tick(&mut self, path: &Path) {
        if self.throttle.due(Instant::now()) {
            self.now.current = path.parent().map(|folder| self.shown(folder));
            self.put();
        }
    }

    /// Writes the progress now, as a step changes.
    fn write(&mut self) {
        self.throttle.wrote(Instant::now());
        self.put();
    }

    /// Brings the rate, the map, and the log up to date in `now`.
    fn snapshot(&mut self) -> &ScanProgress {
        let at = Instant::now();
        self.now.elapsed_seconds = self.started.elapsed().as_secs();
        self.rate.push_back((at, self.now.files));
        // The rate is from the last write before the window, or the oldest in it.
        while self
            .rate
            .get(1)
            .is_some_and(|(then, _)| at.saturating_duration_since(*then) >= RATE_WINDOW)
        {
            self.rate.pop_front();
        }
        self.now.files_per_second = match (self.now.step, self.rate.front()) {
            (ScanStep::Walking, Some((then, files))) => {
                let seconds = at.saturating_duration_since(*then).as_secs_f64();
                if seconds >= 0.5 {
                    ((self.now.files - files) as f64 / seconds).round() as u64
                } else {
                    self.now.files_per_second
                }
            }
            _ => 0,
        };
        let mut tops = self.tops.clone();
        let root = self
            .walking
            .as_ref()
            .map_or_else(String::new, |walking| walking.shown.clone());
        tops.extend(self.open.iter().map(|(_, tile)| Top {
            root: root.clone(),
            tile: tile.clone(),
        }));
        self.now.tiles = bound(tops, MAX_TILES)
            .into_iter()
            .map(|top| top.tile)
            .collect();
        self.now.log = self.log.iter().cloned().collect();
        &self.now
    }

    fn put(&mut self) {
        if self.file.is_none() {
            return;
        }
        let text = serde_json::to_string(self.snapshot()).expect("progress is JSON");
        // Progress that can't be written leaves the page saying a scan runs, without its counts.
        if let Some(file) = &self.file {
            let _ = eevee_os::fs::write_atomic(file, text.as_bytes(), 0o600);
        }
    }

    #[cfg(test)]
    pub fn counted(&mut self) -> &ScanProgress {
        self.snapshot()
    }
}

/// A tile for the folder shown as `path` holding `sizes`.
fn tile(path: String, sizes: Counted, busy: bool) -> ScanTile {
    ScanTile {
        path,
        private: sizes.private,
        blocks: sizes.blocks,
        files: sizes.files,
        rest: false,
        busy,
        folded: 0,
        children: Vec::new(),
    }
}

/// Largest first, then by path.
fn larger(a: &ScanTile, b: &ScanTile) -> std::cmp::Ordering {
    (b.private, b.blocks)
        .cmp(&(a.private, a.blocks))
        .then_with(|| a.path.cmp(&b.path))
}

/// Keeps the `keep` largest of `tile`'s children, folding the rest into it.
fn fold_children(tile: &mut ScanTile, keep: usize) {
    if tile.children.len() <= keep {
        return;
    }
    tile.children.sort_by(larger);
    tile.folded += (tile.children.len() - keep) as u64;
    tile.children.truncate(keep);
}

/// `tops` with at most about `max` tiles in all, each child a tile, largest first. A third of
/// them at most are folders in a root: the smallest of those fold into one `rest` tile per root;
/// a busy one never does. Then the smallest folders in those fold into
/// their folder's tile, which keeps their sizes, until the rest fit.
fn bound(tops: Vec<Top>, max: usize) -> Vec<Top> {
    let (rests, mut folders): (Vec<Top>, Vec<Top>) = tops.into_iter().partition(Top::is_rest);
    let mut rests: Vec<Top> = rests.into_iter().fold(Vec::new(), |mut merged, rest| {
        match merged
            .iter_mut()
            .find(|kept: &&mut Top| kept.root == rest.root)
        {
            Some(kept) => add(&mut kept.tile, &rest.tile, rest.tile.folded),
            None => merged.push(rest),
        }
        merged
    });
    folders.sort_by(|a, b| {
        b.tile
            .busy
            .cmp(&a.tile.busy)
            .then_with(|| larger(&a.tile, &b.tile))
    });
    let groups = max / 3;
    if folders.len() + rests.len() > groups {
        // A place for each root's tile of the folders folded.
        let mut roots: Vec<&str> = folders
            .iter()
            .chain(&rests)
            .map(|top| top.root.as_str())
            .collect();
        roots.sort_unstable();
        roots.dedup();
        let room = groups.saturating_sub(roots.len()).max(1);
        let folded: Vec<Top> = folders.split_off(room.min(folders.len()));
        for top in folded {
            if top.tile.busy {
                folders.push(top);
                continue;
            }
            match rests.iter_mut().find(|rest| rest.root == top.root) {
                Some(rest) => add(&mut rest.tile, &top.tile, 1),
                None => {
                    let mut rest = tile(top.root.clone(), Counted::default(), false);
                    rest.rest = true;
                    add(&mut rest, &top.tile, 1);
                    rests.push(Top {
                        root: top.root,
                        tile: rest,
                    });
                }
            }
        }
    }
    let room = max.saturating_sub(folders.len() + rests.len());
    let mut children: Vec<(usize, usize, &ScanTile)> = folders
        .iter()
        .enumerate()
        .flat_map(|(top, folder)| {
            folder
                .tile
                .children
                .iter()
                .enumerate()
                .map(move |(at, child)| (top, at, child))
        })
        .collect();
    if children.len() > room {
        children.sort_by(|a, b| larger(a.2, b.2));
        let kept: HashSet<(usize, usize)> = children[..room]
            .iter()
            .map(|&(top, at, _)| (top, at))
            .collect();
        for (top, folder) in folders.iter_mut().enumerate() {
            let before = folder.tile.children.len();
            let mut at = 0;
            folder.tile.children.retain(|_| {
                at += 1;
                kept.contains(&(top, at - 1))
            });
            folder.tile.folded += (before - folder.tile.children.len()) as u64;
        }
    }
    let mut bounded = folders;
    bounded.extend(rests);
    for top in &mut bounded {
        top.tile.children.sort_by(larger);
    }
    bounded.sort_by(|a, b| larger(&a.tile, &b.tile));
    bounded
}

/// Adds `tile`'s sizes into `into`, which then stands for `folders` more folders.
fn add(into: &mut ScanTile, tile: &ScanTile, folders: u64) {
    into.private += tile.private;
    into.blocks += tile.blocks;
    into.files += tile.files;
    into.folded += folders;
}

/// What the log says of a checked item, if it's worth saying: in use by a program, or 1 GiB or
/// more that can be deleted.
fn notable(item: &Item) -> Option<String> {
    match &item.verdict {
        Verdict::CanBeDeleted if item.private >= LOG_INNER => {
            Some(format!("can be deleted, frees {}", size(item.private)))
        }
        Verdict::InUse { .. } => item
            .checks
            .iter()
            .find(|check| {
                check.in_use
                    && matches!(
                        check.check.as_str(),
                        "processes" | "project_processes" | "containers"
                    )
            })
            .map(|check| format!("in use: {}", check.says)),
        _ => None,
    }
}

/// `path` from `home`, such as `~/repos`, or whole when it isn't in it.
pub fn shown(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Now, to the second, RFC 3339.
fn second_now() -> String {
    Timestamp::from_second(Timestamp::now().as_second())
        .map_or_else(|_| Timestamp::now().to_string(), |at| at.to_string())
}

/// A folder's size and files, such as `12.0 GiB, 340,112 files`.
fn sizes_words(sizes: Counted) -> String {
    format!(
        "{}, {}",
        size(sizes.private.max(sizes.blocks)),
        count(sizes.files, "file")
    )
}

/// Bytes as the page shows them (`page/src/format.ts`), such as `34.5 MiB` or `2.0 GiB`.
pub fn size(bytes: u64) -> String {
    const MIB: f64 = (1u64 << 20) as f64;
    const GIB: f64 = (1u64 << 30) as f64;
    let bytes_f = bytes as f64;
    if bytes == 0 {
        "0 bytes".into()
    } else if bytes_f < MIB {
        "under 1 MiB".into()
    } else if bytes_f < GIB {
        format!("{:.1} MiB", bytes_f / MIB)
    } else if bytes_f / GIB < 100.0 {
        format!("{:.1} GiB", bytes_f / GIB)
    } else {
        format!("{:.0} GiB", bytes_f / GIB)
    }
}

/// A count of things as the page writes one, such as `1 file`, `48,210 files`, or `1.2 million
/// files`.
fn count(n: u64, thing: &str) -> String {
    let things = if n == 1 {
        thing.to_owned()
    } else {
        format!("{thing}s")
    };
    if n >= 1_000_000 {
        return format!("{:.1} million {things}", n as f64 / 1e6);
    }
    let digits = n.to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped} {things}")
}

/// Seconds as words, such as `48 s`, `1 min 52 s`, or `1 h 4 min`.
fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

/// Says when something done often may happen again: at most once per `every`.
struct Throttle {
    every: Duration,
    last: Option<Instant>,
}

impl Throttle {
    fn new(every: Duration) -> Throttle {
        Throttle { every, last: None }
    }

    /// Whether it may happen at `now`, the first time or `every` after it last did; if so, it
    /// counts as done at `now`.
    fn due(&mut self, now: Instant) -> bool {
        let due = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= self.every);
        if due {
            self.last = Some(now);
        }
        due
    }

    /// It happened at `now` regardless, so the next is `every` after.
    fn wrote(&mut self, now: Instant) {
        self.last = Some(now);
    }
}

/// The running scan's progress, or None when no scan runs or it wrote none yet. A scan runs only
/// while `trubbish run` does, so a file a stopped one left says nothing.
pub fn read(state: &Path) -> Result<Option<ScanProgress>> {
    if run_lock::holder(state, RUN_LOCK, state::NAME).is_none() {
        return Ok(None);
    }
    let file = state.join(state::SCAN_PROGRESS);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("can't read {}: {error}", file.display())),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| format!("{} isn't a scan's progress: {error}", file.display()))
}

/// `scan-progress`: the running scan's progress as JSON.
pub fn print() -> Result<()> {
    let state = state::dir()?;
    let response = ScanProgressResponse {
        format: 1,
        progress: read(&state)?,
    };
    println!(
        "{}",
        serde_json::to_string(&response).expect("progress is JSON")
    );
    Ok(())
}

/// In a debug build, waits after the walk of each root until `<TRUBBISH_TEST_SCAN_GATE>/go`
/// exists, so a test can read the progress of a scan under way.
pub fn test_gate() {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(gate) = std::env::var_os("TRUBBISH_TEST_SCAN_GATE") else {
        return;
    };
    let file = Path::new(&gate).join("go");
    let started = Instant::now();
    while !file.exists() && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_types::CheckResult;

    #[test]
    fn the_throttle_lets_one_write_through_per_second() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut throttle = Throttle::new(Duration::from_secs(1));
        assert!(throttle.due(at(0)), "the first write goes at once");
        assert!(!throttle.due(at(1)));
        assert!(!throttle.due(at(999)));
        assert!(throttle.due(at(1000)));
        // A second from the last write, not from the first.
        assert!(!throttle.due(at(1500)));
        assert!(throttle.due(at(2600)));
        // A write a step forces moves the next one on.
        throttle.wrote(at(3000));
        assert!(!throttle.due(at(3600)));
        assert!(throttle.due(at(4000)));
    }

    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    fn sized(private: u64, files: u64) -> Counted {
        Counted {
            private,
            blocks: private,
            files,
        }
    }

    /// The tiles as `path size-MiB [busy] [+folded]`, each child indented under its folder.
    fn outline(tiles: &[ScanTile]) -> Vec<String> {
        let line = |tile: &ScanTile, indent: &str| {
            format!(
                "{indent}{} {}{}{}",
                tile.path,
                tile.private / MIB,
                if tile.busy { " busy" } else { "" },
                if tile.folded > 0 {
                    format!(" +{}", tile.folded)
                } else {
                    String::new()
                }
            )
        };
        tiles
            .iter()
            .flat_map(|tile| {
                std::iter::once(line(tile, ""))
                    .chain(tile.children.iter().map(|child| line(child, "  ")))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn texts(progress: &mut Progress) -> Vec<String> {
        progress
            .counted()
            .log
            .iter()
            .map(|line| line.text.clone())
            .collect()
    }

    #[test]
    fn progress_counts_every_entry_whatever_it_writes() {
        let mut progress = Progress::unwritten(Path::new("/home/me"));
        progress.root(Path::new("/home/me"));
        progress.file(Path::new("/home/me/a"), 4096, 4096);
        progress.file(Path::new("/home/me/b"), 8192, 8192);
        progress.folder(Path::new("/home/me"), 0, sized(128, 0), sized(12_416, 2));
        let counted = progress.counted();
        assert_eq!(
            (counted.files, counted.folders, counted.bytes),
            (2, 1, 12_416)
        );
        assert_eq!(counted.root.as_deref(), Some("/home/me"));
        progress.walked();
        progress.checking();
        assert_eq!(progress.counted().step, ScanStep::Checking);
        assert_eq!(progress.counted().root, None);
        progress.saving();
        let steps: Vec<ScanStep> = progress
            .counted()
            .steps
            .iter()
            .map(|step| step.step)
            .collect();
        assert_eq!(
            steps,
            [ScanStep::Walking, ScanStep::Checking, ScanStep::Saving]
        );
    }

    /// The map as the walk gives entries: a folder in the root is busy, with the folders in it it
    /// finished, until its own entry; what's directly in the root is in no tile.
    #[test]
    fn the_map_holds_finished_folders_and_the_one_being_walked() {
        let mut progress = Progress::unwritten(Path::new("/home/me"));
        progress.root(Path::new("/home/me"));
        progress.file(Path::new("/home/me/notes.txt"), MIB, MIB);
        progress.file(Path::new("/home/me/repos/app/target/a"), 2 * GIB, 2 * GIB);
        progress.folder(
            Path::new("/home/me/repos/app/target"),
            3,
            sized(0, 0),
            sized(2 * GIB, 1),
        );
        progress.folder(
            Path::new("/home/me/repos/app"),
            2,
            sized(0, 0),
            sized(2 * GIB, 1),
        );
        progress.file(Path::new("/home/me/repos/b"), 3 * MIB, 3 * MIB);
        assert_eq!(
            outline(&progress.counted().tiles),
            ["~/repos 2051 busy", "  ~/repos/app 2048"]
        );
        progress.folder(
            Path::new("/home/me/repos"),
            1,
            sized(0, 0),
            sized(2 * GIB + 3 * MIB, 2),
        );
        progress.unreadable(Path::new("/home/me/Library/Mail"));
        progress.walked();
        assert_eq!(
            outline(&progress.counted().tiles),
            ["~/repos 2051", "  ~/repos/app 2048"]
        );
        assert_eq!(
            texts(&mut progress),
            [
                "Walking ~",
                "~/repos/app: 2.0 GiB, 1 file",
                "~/repos: 2.0 GiB, 2 files",
                "~/Library/Mail: Not readable",
                "Walked ~: 3 files, 2.0 GiB in 0 s",
            ]
        );
    }

    #[test]
    fn the_map_keeps_the_largest_folders_and_folds_the_rest() {
        // 100 folders in a root, the nth holding n MiB and ten folders of n KiB … n + 9 KiB,
        // and the smallest still being walked.
        let tops: Vec<Top> = (1..=100u64)
            .map(|n| {
                let mut top = tile(format!("~/f{n}"), sized(n * MIB, n), n == 1);
                top.children = (0..10u64)
                    .map(|k| tile(format!("~/f{n}/c{k}"), sized(n * 1024 + k, 1), false))
                    .collect();
                Top {
                    root: "~".into(),
                    tile: top,
                }
            })
            .collect();
        let whole: u64 = tops.iter().map(|top| top.tile.private).sum();
        let bounded = bound(tops, MAX_TILES);
        let tiles: usize = bounded.iter().map(|top| 1 + top.tile.children.len()).sum();
        assert_eq!(tiles, MAX_TILES);
        assert_eq!(
            bounded.iter().map(|top| top.tile.private).sum::<u64>(),
            whole
        );
        // A third of the tiles are folders in the root: the busy one, the 48 largest, and the
        // root's tile of the other 51.
        assert_eq!(bounded.len(), 50);
        assert!(
            bounded
                .iter()
                .any(|top| top.tile.path == "~/f1" && top.tile.busy)
        );
        let rest = bounded.iter().find(|top| top.is_rest()).unwrap();
        assert_eq!((rest.tile.folded, rest.tile.children.len()), (51, 0));
        assert!(bounded.iter().any(|top| top.tile.path == "~/f53"));
        assert!(!bounded.iter().any(|top| top.tile.path == "~/f52"));
        // The 100 largest children are kept, those of the largest folders; the rest are folded.
        let largest = &bounded
            .iter()
            .find(|top| top.tile.path == "~/f100")
            .unwrap()
            .tile;
        assert_eq!(
            (
                largest.path.as_str(),
                largest.children.len(),
                largest.folded
            ),
            ("~/f100", 10, 0)
        );
        let folded: u64 = bounded.iter().map(|top| top.tile.folded).sum();
        assert_eq!(folded, 51 + (49 * 10 - 100));
        // Bounding again changes nothing, and the root's tiles merge into one.
        let twice = bound(bounded.clone(), MAX_TILES);
        assert_eq!(
            outline(&twice.iter().map(|top| top.tile.clone()).collect::<Vec<_>>()),
            outline(
                &bounded
                    .iter()
                    .map(|top| top.tile.clone())
                    .collect::<Vec<_>>()
            )
        );
    }

    fn item(id: &str, private: u64, verdict: Verdict, checks: Vec<CheckResult>) -> Item {
        Item {
            id: id.into(),
            name: id.into(),
            kind: "cargo-target".into(),
            label: "Rust build output".into(),
            private,
            blocks: private,
            modified: 0,
            temporary: true,
            why: String::new(),
            verdict,
            written_recently: None,
            checks,
            change: None,
            parts: Vec::new(),
            old_files: None,
        }
    }

    #[test]
    fn the_log_keeps_the_last_lines_and_says_what_the_checks_found() {
        let mut progress = Progress::unwritten(Path::new("/home/me"));
        for n in 0..60 {
            progress.unreadable(Path::new(&format!("/home/me/f{n}")));
        }
        let lines = texts(&mut progress);
        assert_eq!(lines.len(), MAX_LOG);
        assert_eq!(lines[0], "~/f10: Not readable");
        assert_eq!(lines[MAX_LOG - 1], "~/f59: Not readable");

        let mut progress = Progress::unwritten(Path::new("/home/me"));
        progress.checking();
        progress.checks_items(11);
        let used = CheckResult {
            check: "processes".into(),
            in_use: true,
            says: "cargo test runs in it".into(),
        };
        let written = CheckResult {
            check: "recent_writes".into(),
            in_use: true,
            says: "last written 3 h ago".into(),
        };
        progress.checked(&item(
            "/home/me/x/target",
            MIB,
            Verdict::InUse {
                reasons: vec![used.says.clone()],
            },
            vec![used],
        ));
        progress.checked(&item(
            "/home/me/y/node_modules",
            2 * GIB,
            Verdict::CanBeDeleted,
            vec![],
        ));
        progress.checked(&item(
            "/home/me/z/target",
            MIB,
            Verdict::InUse {
                reasons: vec![written.says.clone()],
            },
            vec![written],
        ));
        progress.checked(&item("/home/me/small", MIB, Verdict::CanBeDeleted, vec![]));
        for n in 0..7 {
            progress.checked(&item(
                &format!("docker:volume:{n}"),
                MIB,
                Verdict::CheckFirst,
                vec![],
            ));
        }
        assert_eq!(
            texts(&mut progress),
            [
                "Checking what uses 11 items",
                "~/x/target: in use: cargo test runs in it",
                "~/y/node_modules: can be deleted, frees 2.0 GiB",
                "Checked 10 of 11 items",
                "Checked 11 of 11 items",
            ]
        );
    }
}
