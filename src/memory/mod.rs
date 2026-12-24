//! Memory: what uses this Mac's memory, which group of processes holds it, and which can be
//! stopped.
//!
//! ```text
//! machine.rs (libproc, sysctl, host_statistics64; or a fixture) ── sample.rs, every 10 s in `trubbish run`
//!   ── groups.rs (each process to an app, an agent session, a build, a server, Docker, system)
//!   ── verdict.rs (Can be stopped, Check first, Never)
//!   ──► memory/now.json (the newest reading, its groups and verdicts) and memory/samples.jsonl (ring.rs)
//! `memory` (the page), `status` (the warning), the agent's tools ◄── memory/now.json
//! `memory-stop --print/--expect`, the agent's `memory_stop` ── stop.rs ──► SIGTERM, SIGKILL, or Quit
//! ```
//!
//! Only two paths signal a process: a `memory-stop` Matt confirmed in Prompting Time, and the
//! agent's `memory_stop` of groups rated Can be stopped (Matt decided on 2026-12-23), which
//! `trubbish run` carries out from the sampler's own verdicts, never from `now.json`, which the
//! agent's shell could rewrite. Each checks every group again just before: the same first process
//! (its ID and start time, so a reused ID is never signalled), the same verdict, and, from the
//! processes then, not one never stopped.

pub mod groups;
pub mod machine;
pub mod ring;
pub mod sample;
pub mod stop;
pub mod verdict;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::page_types::{MemoryGroup, MemoryResponse, Pressure};
use crate::{Result, state};

/// The folder in the state folder that holds memory's files.
pub const FOLDER: &str = "memory";
/// The newest reading, its groups judged (`Current`).
pub const NOW: &str = "now.json";
/// How old a reading may be for a stop, the agent's tools, and the warning: the sampler reads every
/// 10 s, so an older one means `trubbish run` isn't sampling.
pub const FRESH_SECONDS: i64 = 60;

/// One process as `machine.rs` reads it. A fixture gives only what a test needs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Proc {
    pub pid: u32,
    #[serde(default)]
    pub ppid: u32,
    /// When it started, seconds since 1970: with the pid, what names this process and no later
    /// one that reuses its ID.
    #[serde(default)]
    pub start: i64,
    /// The user's own; another user's gets no details and counts as the system's.
    #[serde(default = "yes")]
    pub mine: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub exe: Option<PathBuf>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub args: Vec<String>,
    /// `ri_phys_footprint`, what Activity Monitor shows as Memory; bytes.
    #[serde(default)]
    pub footprint: u64,
    /// CPU time used so far, user and system; nanoseconds.
    #[serde(default)]
    pub cpu_ns: u64,
    /// The folder it works in no longer exists, as when a test ran it from a temporary folder
    /// since deleted. `machine.rs` looks only for a process of the user's that launchd holds,
    /// from the disk as it is now, a fixture's too.
    #[serde(skip)]
    pub cwd_deleted: bool,
    /// The folder of the script it runs no longer exists, as `cwd_deleted` looks for it. Weaker
    /// evidence than a deleted working folder: the script's path is the one it started with, so
    /// a folder renamed since reads as missing too.
    #[serde(skip)]
    pub script_folder_missing: bool,
}

fn yes() -> bool {
    true
}

/// The machine's memory and its processes at one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    #[serde(default)]
    pub pressure: Pressure,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub compressed: u64,
    #[serde(default)]
    pub swap_used: u64,
    #[serde(default)]
    pub swap_total: u64,
    #[serde(default)]
    pub processes: Vec<Proc>,
    /// A fixture's app bundles' IDs, by the bundle's path, which a Mac reads from its Info.plist.
    #[serde(default)]
    pub bundle_ids: BTreeMap<PathBuf, String>,
    /// The Mac's CPU tick counters, summed over its cores; None where they can't be read.
    #[serde(default)]
    pub cpu: Option<CpuTicks>,
}

/// The Mac's CPU tick counters since it started, summed over its cores
/// (`host_processor_info`): the share of `total` that is `busy` between two readings is the
/// Mac's CPU then, as Activity Monitor shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuTicks {
    /// User, system, and nice ticks.
    pub busy: u64,
    /// `busy` and idle ticks.
    pub total: u64,
    pub cores: u32,
}

/// What a build or server process was started under while its parent lived, so once it is left
/// behind its verdict can say what ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// An agent session, such as `claude in ~/repos/app`, and its process: the session ended
    /// only once that process no longer runs.
    Agent {
        session: String,
        pid: u32,
        start: i64,
    },
    /// Anything else, such as `Terminal`.
    From(String),
}

/// A group as `now.json` keeps it: what the page shows, and what a stop checks again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tracked {
    #[serde(flatten)]
    pub group: MemoryGroup,
    /// Its first process: the app's main process, or the command that started the rest.
    pub root_pid: u32,
    pub root_start: i64,
    /// An app's bundle ID, which Quit names.
    #[serde(default)]
    pub bundle_id: Option<String>,
}

impl Tracked {
    /// Such as `cargo test in ~/repos/app`, or `Google Chrome`.
    pub fn named(&self) -> String {
        named(&self.group)
    }
}

/// Such as `cargo test in ~/repos/app`, or `Google Chrome`.
pub fn named(group: &MemoryGroup) -> String {
    match &group.where_ {
        Some(place) => format!("{} in {place}", group.label),
        None => group.label.clone(),
    }
}

/// `memory/now.json`: the newest reading, its groups judged, and what the next sample carries on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Current {
    /// Seconds since 1970.
    pub sampled_at: i64,
    pub pressure: Pressure,
    pub total: u64,
    pub used: u64,
    pub compressed: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    /// Since when pressure has been at warning or critical without a break; None at normal.
    #[serde(default)]
    pub elevated_since: Option<i64>,
    /// The Mac's CPU since the sample before, 0 to 100 of the whole Mac; 0 unless `cpu_known`.
    pub cpu_percent: f64,
    /// False on a first sample, after a gap, or where the counters can't be read.
    pub cpu_known: bool,
    /// The Mac's cores; 0 where the counters can't be read.
    pub cores: u32,
    /// Largest footprint first.
    pub groups: Vec<Tracked>,
    /// What each build or server process (`<pid>:<start>`) was started under, carried to the
    /// next sample, also after `trubbish run` starts again.
    #[serde(default)]
    pub origins: BTreeMap<String, Origin>,
}

impl Current {
    pub fn group(&self, id: &str) -> Option<&Tracked> {
        self.groups.iter().find(|tracked| tracked.group.id == id)
    }

    /// The largest group but the system's.
    pub fn biggest(&self) -> Option<&Tracked> {
        (self.groups.iter())
            .filter(|tracked| tracked.group.kind != crate::page_types::MemoryKind::System)
            .max_by_key(|tracked| tracked.group.footprint)
    }
}

pub fn folder(state: &Path) -> PathBuf {
    state.join(FOLDER)
}

/// The newest reading; None before the sampler's first.
pub fn read_current(state: &Path) -> Result<Option<Current>> {
    let path = folder(state).join(NOW);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(|error| {
            format!(
                "{} isn't Trubbish's memory reading: {error}",
                path.display()
            )
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("can't read {}: {error}", path.display())),
    }
}

/// The newest reading if it is at most `FRESH_SECONDS` old at `now`, else why not.
pub fn fresh(state: &Path, now: i64) -> Result<Current> {
    let current = read_current(state)?.ok_or_else(|| {
        "Trubbish hasn't read memory yet; it does every 10 s while it runs".to_string()
    })?;
    let age = now - current.sampled_at;
    if age > FRESH_SECONDS {
        return Err(format!(
            "Trubbish's newest memory reading is {} old, so it isn't running or can't read memory; start it in Prompting Time",
            duration_words(age)
        ));
    }
    Ok(current)
}

pub fn write_current(state: &Path, current: &Current) -> io::Result<()> {
    eevee_os::fs::write_atomic(
        &folder(state).join(NOW),
        serde_json::to_string(current)
            .expect("a reading is JSON")
            .as_bytes(),
        0o600,
    )
}

/// Seconds since 1970 now.
pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// The most characters a group's label or folder keeps: `exec -a` can make a program's name any
/// length, and the ring's 1 MiB would hold only a few samples of it.
pub const LONGEST: usize = 200;

/// `text` cut to `LONGEST` characters, ending `…` where it was cut.
pub fn cap(text: String) -> String {
    if text.chars().count() <= LONGEST {
        return text;
    }
    let mut cut: String = text.chars().take(LONGEST - 1).collect();
    cut.push('…');
    cut
}

/// Such as `40 s`, `12 min`, `3 h`, or `2 days`.
pub fn duration_words(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        format!("{seconds} s")
    } else if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else if seconds < 2 * 86_400 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{} days", seconds / 86_400)
    }
}

/// `memory`: the newest reading for the page, with the last 24 hours and the stop under way.
pub fn print() -> Result<()> {
    let state = state::dir()?;
    let response = response(&state, now())?;
    println!(
        "{}",
        serde_json::to_string(&response).expect("a reading is JSON")
    );
    Ok(())
}

fn response(state: &Path, now: i64) -> Result<MemoryResponse> {
    let current = read_current(state)?.ok_or_else(|| {
        if cfg!(target_os = "macos") || machine::faked() {
            "Trubbish hasn't read memory yet; it does every 10 s while it runs".to_string()
        } else {
            machine::UNSUPPORTED.to_string()
        }
    })?;
    Ok(MemoryResponse {
        format: 1,
        sampled_at: current.sampled_at,
        pressure: current.pressure,
        total: current.total,
        used: current.used,
        compressed: current.compressed,
        swap_used: current.swap_used,
        swap_total: current.swap_total,
        cpu_percent: current.cpu_percent,
        cpu_known: current.cpu_known,
        cores: current.cores,
        groups: current
            .groups
            .into_iter()
            .map(|tracked| tracked.group)
            .collect(),
        history: ring::history(&ring::read(state), now),
        stopping: stop::shown(state, now),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `now.json` as a build before the CPU wrote it is an error naming the file, not a reading
    /// at 0% CPU; the sampler rewrites it within 10 s.
    #[test]
    fn a_reading_without_the_cpu_is_an_error() {
        let state = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder(state.path())).unwrap();
        let current = Current {
            sampled_at: 1_798_050_000,
            cpu_percent: 31.0,
            cpu_known: true,
            cores: 12,
            ..Current::default()
        };
        write_current(state.path(), &current).unwrap();
        assert_eq!(read_current(state.path()).unwrap(), Some(current.clone()));
        for field in ["cpu_percent", "cpu_known", "cores"] {
            let mut old = serde_json::to_value(&current).unwrap();
            old.as_object_mut().unwrap().remove(field);
            fs::write(folder(state.path()).join(NOW), old.to_string()).unwrap();
            let error = read_current(state.path()).unwrap_err();
            assert!(
                error.contains("isn't Trubbish's memory reading") && error.contains(field),
                "{error}"
            );
        }
    }

    #[test]
    fn a_group_without_busy_seconds_is_an_error() {
        let group = serde_json::json!({
            "id": "build:1:1", "kind": "build", "label": "cargo test", "where": null,
            "footprint": 1, "cpu_percent": 0.0, "idle_seconds": 0, "processes": [],
            "verdict": {"is": "check_first", "reasons": []}, "how": "stop",
        });
        let error = serde_json::from_value::<MemoryGroup>(group).unwrap_err();
        assert!(error.to_string().contains("busy_seconds"), "{error}");
    }

    #[test]
    fn durations_read_in_the_largest_whole_unit() {
        assert_eq!(duration_words(40), "40 s");
        assert_eq!(duration_words(12 * 60 + 5), "12 min");
        assert_eq!(duration_words(3 * 3600 + 100), "3 h");
        assert_eq!(duration_words(3 * 86_400), "3 days");
    }
}
