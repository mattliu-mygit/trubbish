//! A running scan's progress, `<state>/scan-progress.json`: the root being walked, the folders and
//! files seen so far, the bytes on disk they hold, and how long the scan has run. The walk calls
//! `Progress` for every entry; it writes the file at most once a second, and as each root starts
//! and ends, so the page (`scan-progress`) and Trubbish's status line show a first scan,
//! which takes minutes on a full disk, getting on. There is no total to measure it against, so
//! nothing here is a percentage.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use prompting_time_plugin::run_lock;

use crate::page_types::{ScanProgress, ScanProgressResponse, ScanStep};
use crate::{Result, state};

/// The most often the walk rewrites the progress file, which Prompting Time watches.
const EVERY: Duration = Duration::from_secs(1);

/// What a scan has counted so far, and when it last wrote it.
pub struct Progress {
    /// None when nothing reads it, as in unit tests.
    file: Option<PathBuf>,
    started: Instant,
    throttle: Throttle,
    now: ScanProgress,
}

impl Progress {
    /// Progress written to `<state>/scan-progress.json`.
    pub fn new(state: &Path) -> Progress {
        Progress::to(Some(state.join(state::SCAN_PROGRESS)))
    }

    /// Progress counted and never written.
    #[cfg(test)]
    pub fn unwritten() -> Progress {
        Progress::to(None)
    }

    fn to(file: Option<PathBuf>) -> Progress {
        Progress {
            file,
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
            },
        }
    }

    /// The walk starts on `root`.
    pub fn root(&mut self, root: &Path) {
        self.now.root = Some(root.display().to_string());
        self.write();
    }

    /// The walk finished a folder whose own entry takes `bytes`.
    pub fn folder(&mut self, bytes: u64) {
        self.now.folders += 1;
        self.now.bytes += bytes;
        self.tick();
    }

    /// The walk counted a file (or link) that takes `bytes`.
    pub fn file(&mut self, bytes: u64) {
        self.now.files += 1;
        self.now.bytes += bytes;
        self.tick();
    }

    /// The walk of a root is done.
    pub fn walked(&mut self) {
        self.write();
    }

    /// The walk is done; the scan checks what uses each item it recognized.
    pub fn checking(&mut self) {
        self.now.step = ScanStep::Checking;
        self.now.root = None;
        self.write();
    }

    /// Writes the progress when a second has passed since it last did.
    fn tick(&mut self) {
        if self.throttle.due(Instant::now()) {
            self.put();
        }
    }

    /// Writes the progress now, as a step changes.
    fn write(&mut self) {
        self.throttle.wrote(Instant::now());
        self.put();
    }

    fn put(&mut self) {
        let Some(file) = &self.file else {
            return;
        };
        self.now.elapsed_seconds = self.started.elapsed().as_secs();
        // Progress that can't be written leaves the page saying a scan runs, without its counts.
        let _ = state::write_atomic(
            file,
            &serde_json::to_string(&self.now).expect("progress is JSON"),
        );
    }

    #[cfg(test)]
    pub fn counted(&self) -> &ScanProgress {
        &self.now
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
    if run_lock::holder(state, state::NAME).is_none() {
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

    #[test]
    fn progress_counts_every_entry_whatever_it_writes() {
        let mut progress = Progress::unwritten();
        progress.root(Path::new("/home/me"));
        progress.file(4096);
        progress.file(8192);
        progress.folder(128);
        let counted = progress.counted();
        assert_eq!(
            (counted.files, counted.folders, counted.bytes),
            (2, 1, 12_416)
        );
        assert_eq!(counted.root.as_deref(), Some("/home/me"));
        progress.checking();
        assert_eq!(progress.counted().step, ScanStep::Checking);
        assert_eq!(progress.counted().root, None);
    }
}
