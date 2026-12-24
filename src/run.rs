//! `trubbish run`, Prompting Time's start command, and `scan-now`, which asks it to scan now.
//!
//! `trubbish run` holds `<state>/run.lock` and scans each time `scan-now` writes `scan-now` (Scan
//! now on the page, and the agent's `scan_now` tool), never as it starts, one scan at a time: a
//! request while a scan runs counts that scan, and a scan holds the scan lock (`scan::lock`), so
//! another process's scan of the same state folder skips meanwhile. With `scan_every_hours` set
//! above 0 (0, off, by default) it also scans once that many hours have passed since the last scan
//! started, or since it started. The schedule counts clock time, not the process's, so a Mac that slept past a
//! scan's time scans within a minute of waking.
//! A scan runs on a thread of its own, so SIGTERM ends `run` within a tick even mid-scan; the scan
//! file is written whole or not at all, then its line in the history (`history.rs`). It also
//! works through a clean `clean --expect` confirmed, or the chat's agent asked for with its `clean`
//! tool (`agent_clean.rs`), one at a time on a thread of its own (`clean.rs`), which then drops what
//! it removed from the newest scan rather than scanning again. A thread of its own reads memory
//! every 10 s (`memory/sample.rs`), and carries out the chat's agent's `memory_stop` from its own
//! verdicts (`memory/stop.rs`).

use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{env, fs};

use eevee_os::signals;
use jiff::Timestamp;
use prompting_time_plugin::{RUN_LOCK, progress, run_lock};

use crate::{
    Result, agent_clean, chat, clean, disk, history, keep, memory, scan, scan_progress, settings,
    state,
};

/// How often the loop looks at the stop flag, `scan-now`, and the running scan.
const TICK: Duration = Duration::from_millis(200);
/// How long `scan-now` waits for `trubbish run` to take its request.
const SCAN_NOW_WAIT: Duration = Duration::from_secs(10);
/// How often the loop reads the settings to see whether a scan is due, so a changed
/// `scan_every_hours` applies within this.
const SCHEDULE_CHECK: Duration = Duration::from_secs(30);

pub fn run() -> Result<()> {
    let state = state::dir()?;
    let home = home()?;
    signals::catch();
    let _lock = match run_lock::take(&state, RUN_LOCK, state::NAME, |_| Ok(())) {
        Ok(lock) => lock,
        Err(run_lock::Taken::Held { pid }) => {
            return Err(format!(
                "process {pid} is already running Trubbish; see {}",
                state.join(RUN_LOCK).join("pid").display()
            ));
        }
        Err(run_lock::Taken::Io(error)) => {
            return Err(format!(
                "can't take {}: {error}",
                state.join(RUN_LOCK).display()
            ));
        }
    };
    // A scan that ended with the process that ran it, and a clean.
    let _ = fs::remove_file(state.join(state::SCANNING));
    let _ = fs::remove_file(state.join(state::SCAN_PROGRESS));
    clean::recover(&state);
    agent_clean::recover(&state);
    memory::stop::recover(&state);
    let mut cleaning: Option<JoinHandle<()>> = None;
    let chats = {
        let (state, home) = (state.clone(), home.clone());
        thread::Builder::new()
            .name("chat".into())
            .spawn(move || chat::serve(state, home))
            .map_err(|error| format!("can't start the chat's thread: {error}"))?
    };
    let sampling = memory::sample::start(state.clone(), home.clone())
        .map_err(|error| format!("can't start the memory sampler's thread: {error}"))?;
    println!("{} running, state in {}", Timestamp::now(), state.display());
    // Nothing scans until Scan now, the agent, or the schedule asks.
    let mut due = false;
    let mut scanning: Option<JoinHandle<()>> = None;
    // When the last scan started, or `run` did, which the schedule counts from.
    let mut last_started = Timestamp::now();
    let mut checked = Instant::now();
    while !signals::stopping() {
        if fs::remove_file(state.join(state::SCAN_NOW)).is_ok() {
            due = true;
        }
        if !due && scanning.is_none() && checked.elapsed() >= SCHEDULE_CHECK {
            checked = Instant::now();
            // A settings file that doesn't load fails the scan with why; the default keeps the
            // schedule going meanwhile.
            let every = settings::load(&state).unwrap_or_default().scan_every_hours;
            due = is_due(last_started, every, Timestamp::now());
        }
        if scanning.as_ref().is_some_and(JoinHandle::is_finished)
            && scanning.take().is_some_and(|scan| scan.join().is_err())
        {
            eprintln!("{} the scan crashed; see the line above", Timestamp::now());
        }
        if cleaning.as_ref().is_some_and(JoinHandle::is_finished)
            && cleaning.take().is_some_and(|clean| clean.join().is_err())
        {
            eprintln!("{} the clean crashed; see the line above", Timestamp::now());
        }
        if cleaning.is_none() && clean::take(&state) {
            let (state, home) = (state.clone(), home.clone());
            cleaning = Some(
                thread::Builder::new()
                    .name("clean".into())
                    .spawn(move || clean::work(&state, &home))
                    .map_err(|error| format!("can't start the clean's thread: {error}"))?,
            );
        } else if cleaning.is_none()
            && let Some(ids) = agent_clean::take(&state)
        {
            let (state, home) = (state.clone(), home.clone());
            cleaning = Some(
                thread::Builder::new()
                    .name("clean".into())
                    .spawn(move || agent_clean::work(&state, &home, ids))
                    .map_err(|error| format!("can't start the clean's thread: {error}"))?,
            );
        }
        if due {
            due = false;
            if scanning.is_none() {
                last_started = Timestamp::now();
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
    if cleaning.is_some() {
        // The remover stops before its next item; the next start ends the clean's progress.
        let _ = eevee_os::fs::write_atomic(
            &state.join(clean::FOLDER).join(clean::STOP),
            format!("{}\n", Timestamp::now()).as_bytes(),
            0o600,
        );
    }
    if sampling.join().is_err() {
        eprintln!(
            "{} the memory sampler crashed; see the line above",
            Timestamp::now()
        );
    }
    // The chat's host stops its agents' sessions once it sees the stop flag.
    if chats.join().is_err() {
        eprintln!("{} the chat crashed; see the line above", Timestamp::now());
    }
    println!("{} stopped", Timestamp::now());
    Ok(())
}

/// Whether a scan is due `every_hours` after the last one started at `last`: also when the clock
/// is now before `last`, having been set back, rather than waiting for it to catch up. Never when
/// `every_hours` is 0, the schedule off.
fn is_due(last: Timestamp, every_hours: u32, now: Timestamp) -> bool {
    if every_hours == 0 {
        return false;
    }
    let since = now.as_second() - last.as_second();
    since < 0 || since >= i64::from(every_hours) * 60 * 60
}

pub fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| "can't find the home folder: set an absolute HOME".into())
}

/// One scan, saved in `scans/`; `scanning` says it runs meanwhile, and `scan-progress.json` what
/// it has counted (`scan_progress.rs`). A failure is logged, and the
/// next request scans again. It holds the scan lock (`scan::lock`) throughout, and while another
/// process holds it, it logs that and scans nothing: a scan of 7 million files reads the disk hard
/// for minutes, and two at once only double that.
fn scan_once(state: &Path, home: &Path) {
    let _lock = match scan::lock(state) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            eprintln!(
                "{} another process is scanning {}, so this request counts that scan",
                Timestamp::now(),
                state.display()
            );
            return;
        }
        Err(error) => {
            eprintln!("{} the scan failed: {error}", Timestamp::now());
            return;
        }
    };
    let scanning = state.join(state::SCANNING);
    if let Err(error) = eevee_os::fs::write_atomic(
        &scanning,
        format!("{}\n", Timestamp::now()).as_bytes(),
        0o600,
    ) {
        eprintln!(
            "{} can't write {}: {error}",
            Timestamp::now(),
            scanning.display()
        );
    }
    let result = settings::load(state).and_then(|settings| {
        let disk = disk::choose(home)?;
        let keep = keep::load(state, home, &keep::shared_file(home))?;
        let mut progress = scan_progress::Progress::new(state, home);
        let mut scan = scan::scan(
            disk.as_ref(),
            home,
            &scan::roots(home),
            &settings,
            &keep,
            &mut progress,
        );
        progress.saving();
        history::compare(state, &mut scan);
        let path = scan::save(state, &scan)?;
        progress.saved(scan.items.len());
        // The scan is saved; a history that can't be written is logged with its problems, and
        // the chart goes without this scan's point.
        if let Err(error) = history::record(state, &scan) {
            scan.problems.push(format!("the history: {error}"));
        }
        Ok((scan, path))
    });
    let _ = fs::remove_file(state.join(state::SCAN_PROGRESS));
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
/// a scan is under way, saying so. While a scan runs, it says so and asks for none, since that scan
/// counts. Refuses when Trubbish isn't running, since nothing would scan. The agent's `scan_now`
/// tool calls it too.
pub fn scan_now() -> Result<String> {
    let state = state::dir()?;
    let Some(pid) = run_lock::holder(&state, RUN_LOCK, state::NAME) else {
        return Err(
            "Trubbish isn't running, so nothing can scan; start it in Prompting Time".into(),
        );
    };
    // `scanning`, not the scan lock: taking the lock to look would make a scan starting meanwhile
    // find it held and skip.
    if let Ok(since) = fs::read_to_string(state.join(state::SCANNING)) {
        return Ok(format!(
            "Trubbish is already scanning, since {}; that scan counts, so it starts no other.",
            since.trim()
        ));
    }
    let _ = progress::report("Asking Trubbish to scan");
    let path = state.join(state::SCAN_NOW);
    eevee_os::fs::write_atomic(&path, format!("{}\n", Timestamp::now()).as_bytes(), 0o600)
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
    Ok("Trubbish is scanning now.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * 60;

    #[test]
    fn a_scan_is_due_once_the_hours_have_passed_since_the_last_started() {
        let last = Timestamp::from_second(1_800_000_000).unwrap();
        let at = |hours: f64| {
            Timestamp::from_second(last.as_second() + (hours * 3600.0) as i64).unwrap()
        };
        assert!(!is_due(last, 6, at(0.0)));
        assert!(!is_due(last, 6, at(5.99)));
        assert!(is_due(last, 6, at(6.0)));
        // A Mac that slept 9 hours: due as soon as the loop looks.
        assert!(is_due(last, 6, at(9.0)));
        assert!(!is_due(last, 12, at(9.0)));
        // The clock set back an hour.
        assert!(is_due(
            last,
            6,
            Timestamp::from_second(last.as_second() - HOUR).unwrap()
        ));
    }

    #[test]
    fn the_schedule_is_off_by_default_and_at_0() {
        let last = Timestamp::from_second(1_800_000_000).unwrap();
        let later = Timestamp::from_second(last.as_second() + 365 * 24 * HOUR).unwrap();
        let earlier = Timestamp::from_second(last.as_second() - HOUR).unwrap();
        let every = settings::Settings::default().scan_every_hours;
        assert_eq!(every, 0);
        assert!(!is_due(last, every, later));
        assert!(!is_due(last, every, earlier));
        // Turned on, it scans again.
        assert!(is_due(last, 1, later));
    }
}
