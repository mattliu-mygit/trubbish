//! The sampler `trubbish run` runs on a thread of its own: every 10 s it reads the machine
//! (`machine.rs`), groups the processes (`groups.rs`), works out each group's CPU since the sample
//! before and how long it has been idle, judges it (`verdict.rs`), and writes `memory/now.json`
//! and a line of `memory/samples.jsonl` (`ring.rs`). What it carries from one sample to the next
//! (each process's CPU time, when each group last used CPU, what each build was started under,
//! since when pressure is up) it also finds in `now.json` when `trubbish run` starts again soon
//! after.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;

use super::groups::{self, Group};
use super::machine::Machine;
use super::verdict::{self, BUSY_PERCENT, Facts};
use super::{Current, Origin, Proc, Reading, Tracked, ring};
use crate::page_types::{MemoryGroup, MemoryKind, MemoryProcess, Pressure};
use crate::signals;

/// How often the sampler reads the machine.
pub const EVERY: Duration = Duration::from_secs(10);
/// How often it rewrites the ring.
const COMPACT_EVERY: Duration = Duration::from_secs(5 * 60);
/// The longest break after which `now.json`'s idle times and origins still count.
const RESUME_WITHIN: i64 = 5 * 60;
/// The most processes a group lists.
const LISTED: usize = 20;

/// What the sampler carries from one sample to the next.
pub struct Sampler {
    home: PathBuf,
    /// `trubbish run`'s own process, whose chats' agents are never stopped.
    me: u32,
    /// Each process's CPU time at the sample before, and when that was, in milliseconds.
    cpu: HashMap<(u32, i64), u64>,
    last_ms: Option<i64>,
    /// When each group last used CPU, seconds.
    busy: HashMap<String, i64>,
    origins: BTreeMap<String, Origin>,
    elevated_since: Option<i64>,
}

impl Sampler {
    pub fn new(home: PathBuf, me: u32) -> Sampler {
        Sampler {
            home,
            me,
            cpu: HashMap::new(),
            last_ms: None,
            busy: HashMap::new(),
            origins: BTreeMap::new(),
            elevated_since: None,
        }
    }

    /// Takes on what `previous` carried, if it was written within `RESUME_WITHIN` of `now`.
    pub fn resume(&mut self, previous: &Current, now: i64) {
        if now - previous.sampled_at > RESUME_WITHIN || previous.sampled_at > now {
            return;
        }
        for tracked in &previous.groups {
            (self.busy).insert(
                tracked.group.id.clone(),
                previous.sampled_at - tracked.group.idle_seconds,
            );
        }
        self.origins = previous.origins.clone();
        self.elevated_since = previous.elevated_since;
    }

    /// One sample: `reading` at `now_ms`, milliseconds since 1970, with each app's bundle ID from
    /// `bundle_id`.
    pub fn step(
        &mut self,
        reading: &Reading,
        now_ms: i64,
        mut bundle_id: impl FnMut(&Path) -> Option<String>,
    ) -> Current {
        let now = now_ms.div_euclid(1000);
        let procs = &reading.processes;
        let by_pid = groups::index(procs);
        let cpu_percent: Vec<f64> = procs
            .iter()
            .map(|proc| self.cpu_percent(proc, now_ms))
            .collect();
        self.cpu = (procs.iter())
            .map(|proc| ((proc.pid, proc.start), proc.cpu_ns))
            .collect();
        self.last_ms = Some(now_ms);
        self.remember_origins(procs, &by_pid);
        self.elevated_since = match reading.pressure {
            Pressure::Normal => None,
            _ => Some(self.elevated_since.unwrap_or(now)),
        };

        let mut tracked: Vec<Tracked> = groups::group(procs)
            .iter()
            .map(|group| self.track(group, reading, &by_pid, &cpu_percent, now, &mut bundle_id))
            .collect();
        tracked.sort_by_key(|tracked| std::cmp::Reverse(tracked.group.footprint));
        let live: std::collections::HashSet<&str> = tracked
            .iter()
            .map(|tracked| tracked.group.id.as_str())
            .collect();
        self.busy.retain(|id, _| live.contains(id.as_str()));
        Current {
            sampled_at: now,
            pressure: reading.pressure,
            total: reading.total,
            used: reading.used,
            compressed: reading.compressed,
            swap_used: reading.swap_used,
            swap_total: reading.swap_total,
            elevated_since: self.elevated_since,
            groups: tracked,
            origins: self.origins.clone(),
        }
    }

    /// CPU since the sample before, 100 a core; for a process new since then, its average since
    /// it started.
    fn cpu_percent(&self, proc: &Proc, now_ms: i64) -> f64 {
        let (used, over_ms) = match (self.cpu.get(&(proc.pid, proc.start)), self.last_ms) {
            (Some(&before), Some(last)) => (proc.cpu_ns.saturating_sub(before), now_ms - last),
            _ => (proc.cpu_ns, now_ms - proc.start * 1000),
        };
        if over_ms <= 0 {
            return 0.0;
        }
        used as f64 / (over_ms as f64 * 1e6) * 100.0
    }

    /// For each build or server process whose parent lives, what it was started under: the
    /// nearest agent session above it, else the app or program that started the shell it runs in.
    fn remember_origins(&mut self, procs: &[Proc], by_pid: &HashMap<u32, usize>) {
        let mut origins = BTreeMap::new();
        for (at, proc) in procs.iter().enumerate() {
            if !proc.mine || !groups::is_tool(proc) {
                continue;
            }
            let key = format!("{}:{}", proc.pid, proc.start);
            let above = groups::ancestors(procs, by_pid, at);
            let origin = if proc.ppid <= 1 || above.is_empty() {
                self.origins.get(&key).cloned()
            } else if let Some(&agent) = above.iter().find(|&&up| groups::is_agent(&procs[up])) {
                let agent = &procs[agent];
                let name = (groups::programs(agent).into_iter())
                    .find(|name| groups::AGENTS.contains(&name.as_str()))
                    .unwrap_or_else(|| agent.name.clone());
                Some(Origin::Agent(match &agent.cwd {
                    Some(cwd) => format!("{name} in {}", groups::from_home(cwd, &self.home)),
                    None => name,
                }))
            } else {
                let top = &procs[*above.last().expect("not empty")];
                let from = (above.iter())
                    .find_map(|&up| groups::bundle(&procs[up]))
                    .and_then(|bundle| {
                        bundle
                            .file_stem()
                            .map(|name| name.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| top.name.clone());
                Some(Origin::From(from))
            };
            if let Some(origin) = origin {
                origins.insert(key, origin);
            }
        }
        self.origins = origins;
    }

    fn track(
        &mut self,
        group: &Group,
        reading: &Reading,
        by_pid: &HashMap<u32, usize>,
        cpu_percent: &[f64],
        now: i64,
        bundle_id: &mut impl FnMut(&Path) -> Option<String>,
    ) -> Tracked {
        let procs = &reading.processes;
        let root = group.root.map(|at| &procs[at]);
        let id = match (group.kind, root) {
            (MemoryKind::System, _) | (_, None) => "system".to_string(),
            (kind, Some(root)) => format!("{}:{}:{}", kind_word(kind), root.pid, root.start),
        };
        let (label, place) = groups::label(group, procs, &self.home);
        let footprint = group.members.iter().map(|&at| procs[at].footprint).sum();
        let cpu: f64 = group.members.iter().map(|&at| cpu_percent[at]).sum();
        let last_busy = self.busy.entry(id.clone()).or_insert(now);
        if cpu >= BUSY_PERCENT {
            *last_busy = now;
        }
        let idle_seconds = if cpu >= BUSY_PERCENT {
            0
        } else {
            now - *last_busy
        };
        let bundle_id = group.bundle.as_ref().and_then(|bundle| bundle_id(bundle));
        let origin =
            root.and_then(|root| self.origins.get(&format!("{}:{}", root.pid, root.start)));
        let facts = Facts {
            kind: group.kind,
            protected: verdict::protected(group, procs, by_pid, self.me),
            left_behind: root.is_some_and(|root| root.ppid <= 1),
            origin,
            cpu_percent: cpu,
            idle_seconds,
        };
        let mut members = group.members.clone();
        members.sort_by(|&a, &b| procs[b].footprint.cmp(&procs[a].footprint));
        let processes = members
            .iter()
            .filter(|&&at| procs[at].mine)
            .take(LISTED)
            .map(|&at| MemoryProcess {
                pid: procs[at].pid,
                name: procs[at].name.clone(),
                footprint: procs[at].footprint,
                cpu_percent: round(cpu_percent[at]),
            })
            .collect();
        Tracked {
            group: MemoryGroup {
                id,
                kind: group.kind,
                label,
                where_: place,
                footprint,
                cpu_percent: round(cpu),
                idle_seconds,
                processes,
                verdict: verdict::judge(&facts),
                how: verdict::how(group.kind, bundle_id.as_deref()),
            },
            root_pid: root.map_or(0, |root| root.pid),
            root_start: root.map_or(0, |root| root.start),
            bundle_id,
        }
    }
}

fn round(percent: f64) -> f64 {
    (percent * 10.0).round() / 10.0
}

pub fn kind_word(kind: MemoryKind) -> &'static str {
    match kind {
        MemoryKind::App => "app",
        MemoryKind::Agent => "agent",
        MemoryKind::Build => "build",
        MemoryKind::Server => "server",
        MemoryKind::Docker => "docker",
        MemoryKind::System => "system",
        MemoryKind::Other => "other",
    }
}

/// The ring's line for a sample.
pub fn line(current: &Current) -> ring::Line {
    ring::Line {
        at: current.sampled_at,
        pressure: current.pressure,
        used: current.used,
        compressed: current.compressed,
        swap_used: current.swap_used,
        top: (current.groups.iter())
            .take(ring::TOP_RECENT)
            .map(|tracked| ring::Top {
                label: tracked.named(),
                footprint: tracked.group.footprint,
            })
            .collect(),
    }
}

/// Starts the sampler's thread, which reads the machine every 10 s until the stop flag is set.
/// Where Trubbish can't read memory, it says so once and ends.
pub fn start(state: PathBuf, home: PathBuf) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("memory".into())
        .spawn(move || run(&state, home))
}

fn run(state: &Path, home: PathBuf) {
    let mut machine = Machine::default();
    let mut sampler = Sampler::new(home, std::process::id());
    if let Ok(Some(previous)) = super::read_current(state) {
        sampler.resume(&previous, super::now());
    }
    let _ = ring::rewrite(state, super::now());
    let mut compacted = Instant::now();
    let mut said = None::<String>;
    while !signals::stopping() {
        let started = Instant::now();
        match machine.read() {
            Ok(reading) => {
                let now_ms = Timestamp::now().as_millisecond();
                let current = sampler.step(&reading, now_ms, |bundle| machine.bundle_id(bundle));
                let written = super::write_current(state, &current)
                    .and_then(|()| ring::append(state, &line(&current)));
                if let Err(error) = written {
                    complain(&mut said, format!("can't save the memory reading: {error}"));
                }
                if compacted.elapsed() >= COMPACT_EVERY {
                    compacted = Instant::now();
                    let _ = ring::rewrite(state, super::now());
                }
            }
            Err(error) => {
                complain(&mut said, format!("can't read memory: {error}"));
                if error == super::machine::UNSUPPORTED {
                    return;
                }
            }
        }
        while !signals::stopping() && started.elapsed() < EVERY {
            thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Logs a problem once until it changes.
fn complain(said: &mut Option<String>, problem: String) {
    if said.as_ref() != Some(&problem) {
        eprintln!("{} {problem}", Timestamp::now());
        *said = Some(problem);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::groups::tests::proc;
    use crate::page_types::StopVerdict;

    const START: i64 = 1_798_040_000;

    fn reading(procs: Vec<Proc>) -> Reading {
        Reading {
            processes: procs,
            ..Reading::default()
        }
    }

    fn group<'a>(current: &'a Current, label: &str) -> &'a MemoryGroup {
        &(current.groups.iter())
            .find(|tracked| tracked.group.label == label)
            .unwrap_or_else(|| panic!("no {label} in {:?}", current.groups))
            .group
    }

    #[test]
    fn a_build_its_agent_left_behind_becomes_a_leftover_and_an_idle_one_after_10_minutes() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let agent = proc(40, 1, &["/home/me/.local/bin/claude"], "/home/me/repos/app");
        let mut cargo = proc(
            42,
            40,
            &["/home/me/.cargo/bin/cargo", "test"],
            "/home/me/repos/app",
        );
        let other = proc(
            50,
            1,
            &["/home/me/.cargo/bin/cargo", "build"],
            "/home/me/repos/lib",
        );
        let ms = |seconds: i64| (START + seconds) * 1000;
        let first = sampler.step(
            &reading(vec![agent, cargo.clone(), other.clone()]),
            ms(0),
            |_| None,
        );
        assert_eq!(group(&first, "claude").verdict.is, StopVerdict::CheckFirst);
        // The agent ends; launchd takes its cargo, which keeps compiling.
        cargo.ppid = 1;
        cargo.cpu_ns = 5_000_000_000;
        let second = sampler.step(&reading(vec![cargo.clone(), other.clone()]), ms(10), |_| {
            None
        });
        let left = group(&second, "cargo test");
        assert_eq!(left.id, "build:42:420");
        assert_eq!(left.cpu_percent, 50.0);
        assert_eq!(
            left.verdict.reasons,
            ["using CPU now, its agent session (claude in ~/repos/app) ended"]
        );
        assert_eq!(left.verdict.is, StopVerdict::CanBeStopped);
        // The other was left by a terminal: a leftover once idle 10 minutes.
        assert_eq!(
            group(&second, "cargo build").verdict.is,
            StopVerdict::CheckFirst
        );
        let later = sampler.step(
            &reading(vec![cargo.clone(), other.clone()]),
            ms(10 + 600),
            |_| None,
        );
        let idle = group(&later, "cargo build");
        assert_eq!(idle.idle_seconds, 610);
        assert_eq!(idle.verdict.is, StopVerdict::CanBeStopped);
        assert_eq!(idle.verdict.reasons, ["idle 10 min, its terminal is gone"]);

        // `trubbish run` starts again within 5 minutes: the same idle time and origin.
        let mut again = Sampler::new(PathBuf::from("/home/me"), 1);
        again.resume(&later, START + 700);
        let resumed = again.step(&reading(vec![cargo, other]), ms(700), |_| None);
        assert_eq!(group(&resumed, "cargo build").idle_seconds, 700);
        assert_eq!(
            group(&resumed, "cargo test").verdict.is,
            StopVerdict::CanBeStopped
        );
    }

    #[test]
    fn pressure_counts_from_when_it_rose_and_an_app_quits_by_its_bundle_id() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let app = proc(
            10,
            1,
            &["/Applications/Slack.app/Contents/MacOS/Slack"],
            "/",
        );
        let at = |pressure| Reading {
            pressure,
            ..reading(vec![app.clone()])
        };
        let ids = |bundle: &Path| {
            (bundle == Path::new("/Applications/Slack.app"))
                .then(|| "com.example.slack".to_string())
        };
        let normal = sampler.step(&at(Pressure::Normal), START * 1000, ids);
        assert_eq!(normal.elevated_since, None);
        let slack = group(&normal, "Slack");
        assert_eq!(slack.how, crate::page_types::StopHow::Quit);
        assert_eq!(
            normal.groups[0].bundle_id.as_deref(),
            Some("com.example.slack")
        );
        let warning = sampler.step(&at(Pressure::Warning), (START + 10) * 1000, ids);
        assert_eq!(warning.elevated_since, Some(START + 10));
        let critical = sampler.step(&at(Pressure::Critical), (START + 20) * 1000, ids);
        assert_eq!(critical.elevated_since, Some(START + 10));
        let calm = sampler.step(&at(Pressure::Normal), (START + 30) * 1000, ids);
        assert_eq!(calm.elevated_since, None);
    }
}
