//! `trubbish run`, Prompting Time's start command, and `scan-now`, which asks it to scan now.
//!
//! `trubbish run` holds `<state>/run.lock`, scans once when it starts, and again each time
//! `scan-now` writes `scan-now`, one scan at a time: a request while a scan runs counts that scan.
//! A scan runs on a thread of its own, so SIGTERM ends `run` within a tick even mid-scan; the scan
//! file is written whole or not at all. Phase 3 adds the schedule.

use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{env, fs};

use jiff::Timestamp;
use prompting_time_plugin::{progress, run_lock};

use crate::{Result, disk, keep, scan, settings, signals, state};

/// How often the loop looks at the stop flag, `scan-now`, and the running scan.
const TICK: Duration = Duration::from_millis(200);
/// How long `scan-now` waits for `trubbish run` to take its request.
const SCAN_NOW_WAIT: Duration = Duration::from_secs(10);

pub fn run() -> Result<()> {
    let state = state::dir()?;
    let home = home()?;
    signals::catch();
    let _lock = match run_lock::take(&state, state::NAME) {
        Ok(lock) => lock,
        Err(run_lock::TakeError::Held(pid)) => {
            return Err(format!(
                "process {pid} is already running Trubbish; see {}",
                state.join("run.lock/pid").display()
            ));
        }
        Err(run_lock::TakeError::Raced) => {
            return Err("another copy of Trubbish took the run lock first".into());
        }
        Err(run_lock::TakeError::Io(error)) => {
            return Err(format!(
                "can't take {}: {error}",
                state.join("run.lock").display()
            ));
        }
    };
    // A scan that ended with the process that ran it.
    let _ = fs::remove_file(state.join(state::SCANNING));
    println!("{} running, state in {}", Timestamp::now(), state.display());
    let mut due = true;
    let mut scanning: Option<JoinHandle<()>> = None;
    while !signals::stopping() {
        if fs::remove_file(state.join(state::SCAN_NOW)).is_ok() {
            due = true;
        }
        if scanning.as_ref().is_some_and(JoinHandle::is_finished)
            && scanning.take().is_some_and(|scan| scan.join().is_err())
        {
            eprintln!("{} the scan crashed; see the line above", Timestamp::now());
        }
        if due {
            due = false;
            if scanning.is_none() {
                let (state, home) = (state.clone(), home.clone());
                scanning = Some(
                    thread::Builder::new()
                        .name("scan".into())
                        .spawn(move || scan_once(&state, &home))
                        .map_err(|error| format!("can't start the scan's thread: {error}"))?,
                );
            }
        }
        thread::sleep(TICK);
    }
    println!("{} stopped", Timestamp::now());
    Ok(())
}

pub fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| "can't find the home folder: set an absolute HOME".into())
}

/// One scan, saved in `scans/`; `scanning` says it runs meanwhile. A failure is logged, and the
/// next request scans again.
fn scan_once(state: &Path, home: &Path) {
    let scanning = state.join(state::SCANNING);
    if let Err(error) = state::write_atomic(&scanning, &format!("{}\n", Timestamp::now())) {
        eprintln!(
            "{} can't write {}: {error}",
            Timestamp::now(),
            scanning.display()
        );
    }
    let result = settings::load(state).and_then(|settings| {
        let disk = disk::choose(home)?;
        let keep = keep::load(state, home, &keep::shared_file(home))?;
        let scan = scan::scan(disk.as_ref(), home, &scan::roots(home), &settings, &keep);
        let path = scan::save(state, &scan)?;
        Ok((scan, path))
    });
    let _ = fs::remove_file(&scanning);
    match result {
        Ok((scan, path)) => {
            println!("{} scanned into {}", Timestamp::now(), path.display());
            for problem in scan.problems {
                eprintln!("{} {problem}", Timestamp::now());
            }
        }
        Err(error) => eprintln!("{} the scan failed: {error}", Timestamp::now()),
    }
}

/// `scan-now`: writes `scan-now` for the running `trubbish run`, and returns once it takes it, so
/// a scan is under way. Refuses when Trubbish isn't running, since nothing would scan.
pub fn scan_now() -> Result<()> {
    let state = state::dir()?;
    let Some(pid) = run_lock::holder(&state, state::NAME) else {
        return Err(
            "Trubbish isn't running, so nothing can scan; start it in Prompting Time".into(),
        );
    };
    let _ = progress::report("Asking Trubbish to scan");
    let path = state.join(state::SCAN_NOW);
    state::write_atomic(&path, &format!("{}\n", Timestamp::now()))
        .map_err(|error| format!("can't write {}: {error}", path.display()))?;
    let started = Instant::now();
    while path.exists() {
        if started.elapsed() > SCAN_NOW_WAIT {
            return Err(format!(
                "Trubbish (process {pid}) didn't take the scan request within {} s; it scans once it does",
                SCAN_NOW_WAIT.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    println!("Trubbish is scanning now.");
    Ok(())
}
