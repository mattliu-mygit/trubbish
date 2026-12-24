//! The sampler `trubbish run` runs on a thread of its own: every 10 s it reads the machine
//! (`machine.rs`), groups the processes (`groups.rs`), works out each group's CPU since the sample
//! before and how long it has been idle, judges it (`verdict.rs`), and writes `memory/now.json`
//! and a line of `memory/samples.jsonl` (`ring.rs`). What it carries from one sample to the next
//! (each process's CPU time, when each group last used CPU, what each build was started under,
//! since when pressure is up) it also finds in `now.json` when `trubbish run` starts again soon
//! after.
//!
//! Idle time counts only across samples at most `GAP_MS` apart, by the wall clock: a Mac asleep, or
//! `trubbish run` stopped, leaves a gap no CPU was seen in. The sample after one is a new baseline:
//! no CPU is averaged over the gap, each group's idle time is what it was before, and each verdict
//! is carried from before. The agent's `memory_stop` takes a group only once two samples in a row
//! not after such a gap rate it Can be stopped (`may_stop`); `trubbish run` carries it out here,
//! from these verdicts (`stop::for_agent`).
//!
//! It also reads the Mac's CPU tick counters, whose share used since the sample before is the
//! Mac's CPU, and keeps, in memory only, since when each group has used at least 80% of a core in
//! every sample (`busy_seconds`): one sample below, a baseline, or a new group ID starts it over,
//! so a sleep or a restart of `trubbish run` never counts as busy time.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use eevee_os::signals;
use jiff::Timestamp;

use super::groups::{self, Group};
use super::machine::Machine;
use super::verdict::{self, BUSY_PERCENT, FULL_CORE_PERCENT, Facts};
use super::{CpuTicks, Current, Origin, Proc, Reading, Tracked, ring, stop};
use crate::page_types::{
    MemoryGroup, MemoryKind, MemoryProcess, MemoryVerdict, Pressure, StopVerdict,
};

/// How often the sampler reads the machine.
pub const EVERY: Duration = Duration::from_secs(10);
/// How often it rewrites the ring.
const COMPACT_EVERY: Duration = Duration::from_secs(5 * 60);
/// The longest break after which `now.json`'s idle times and origins still count.
const RESUME_WITHIN: i64 = 5 * 60;
/// The most processes a group lists.
const LISTED: usize = 20;
/// The longest time between two samples, by the wall clock, across which CPU is averaged and idle
/// time counts; after a longer one, or a clock set back, the sample is a new baseline.
const GAP_MS: i64 = 3 * EVERY.as_millis() as i64;
/// How many samples in a row, none a baseline, must rate a group Can be stopped before the agent
/// may stop it.
const STOPPABLE_IN_A_ROW: u32 = 2;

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
    /// Since when each group has been abandoned (`Facts::abandoned`) in every sample, seconds.
    abandoned_since: HashMap<String, i64>,
    origins: BTreeMap<String, Origin>,
    elevated_since: Option<i64>,
    /// When the sample before was taken, seconds, also one `resume` took on.
    last_at: Option<i64>,
    /// Each group's verdict and CPU at the sample before, which a baseline carries.
    before: HashMap<String, (MemoryVerdict, f64)>,
    /// How many samples in a row, none a baseline, have rated each group Can be stopped.
    stoppable: HashMap<String, u32>,
    /// Each process's group's ID at the last sample, by the process's ID, every process of the
    /// user's however small: what the agent's `memory_stop` of `pid:<pid>` names.
    members: HashMap<u32, String>,
    /// The Mac's CPU tick counters at the sample before.
    ticks: Option<CpuTicks>,
    /// Since when each group has used at least `FULL_CORE_PERCENT` in every sample, seconds;
    /// kept only in memory, and emptied by a baseline.
    full_core_since: HashMap<String, i64>,
}

impl Sampler {
    pub fn new(home: PathBuf, me: u32) -> Sampler {
        Sampler {
            home,
            me,
            cpu: HashMap::new(),
            last_ms: None,
            busy: HashMap::new(),
            abandoned_since: HashMap::new(),
            origins: BTreeMap::new(),
            elevated_since: None,
            last_at: None,
            before: HashMap::new(),
            stoppable: HashMap::new(),
            members: HashMap::new(),
            ticks: None,
            full_core_since: HashMap::new(),
        }
    }

    /// The ID of the group process `pid` was in at the last sample.
    pub fn group_of(&self, pid: u32) -> Option<String> {
        self.members.get(&pid).cloned()
    }

    /// Whether the agent's `memory_stop` may stop group `id`: the last `STOPPABLE_IN_A_ROW`
    /// samples, none a baseline, rated it Can be stopped.
    pub fn may_stop(&self, id: &str) -> bool {
        self.stoppable
            .get(id)
            .is_some_and(|&row| row >= STOPPABLE_IN_A_ROW)
    }

    /// Takes on how long pressure has been high from `previous`, if it was written within
    /// `RESUME_WITHIN` of `now`, and nothing a verdict rests on: `now.json` sits where the chat's
    /// agent's shell can write, so idle times, origins, and verdicts start afresh, and a leftover
    /// from before is Check first until Trubbish sees it go idle again.
    pub fn resume(&mut self, previous: &Current, now: i64) {
        if now - previous.sampled_at > RESUME_WITHIN || previous.sampled_at > now {
            return;
        }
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
        let baseline = self
            .last_ms
            .is_none_or(|last| now_ms < last || now_ms - last > GAP_MS);
        if baseline {
            // No idle time accrues across the gap: each group is as idle as it was before it.
            if let Some(last_at) = self.last_at {
                for since in self.busy.values_mut() {
                    *since += now - last_at;
                }
                for since in self.abandoned_since.values_mut() {
                    *since += now - last_at;
                }
            }
            self.stoppable.clear();
            // Nothing was seen across the gap, so no group has been busy through it.
            self.full_core_since.clear();
        }
        let cpu_percent: Vec<f64> = procs
            .iter()
            .map(|proc| {
                if baseline {
                    0.0
                } else {
                    self.cpu_percent(proc, now_ms)
                }
            })
            .collect();
        self.cpu = (procs.iter())
            .map(|proc| ((proc.pid, proc.start), proc.cpu_ns))
            .collect();
        let machine_cpu = match (baseline, self.ticks, reading.cpu) {
            (false, Some(before), Some(ticks)) => machine_cpu(before, ticks),
            _ => None,
        };
        self.ticks = reading.cpu;
        self.last_ms = Some(now_ms);
        self.last_at = Some(now);
        self.remember_origins(procs, &by_pid);
        self.elevated_since = match reading.pressure {
            Pressure::Normal => None,
            _ => Some(self.elevated_since.unwrap_or(now)),
        };

        let grouped = groups::group(procs);
        self.members = groups::ids(&grouped, procs);
        let mut tracked: Vec<Tracked> = grouped
            .iter()
            .map(|group| {
                let at = Sample {
                    by_pid: &by_pid,
                    cpu_percent: &cpu_percent,
                    now,
                    baseline,
                };
                self.track(group, reading, &at, &mut bundle_id)
            })
            .collect();
        tracked.sort_by_key(|tracked| std::cmp::Reverse(tracked.group.footprint));
        let live: std::collections::HashSet<&str> = tracked
            .iter()
            .map(|tracked| tracked.group.id.as_str())
            .collect();
        self.busy.retain(|id, _| live.contains(id.as_str()));
        (self.abandoned_since).retain(|id, _| live.contains(id.as_str()));
        (self.full_core_since).retain(|id, _| live.contains(id.as_str()));
        if !baseline {
            for tracked in &tracked {
                let id = &tracked.group.id;
                if tracked.group.verdict.is == StopVerdict::CanBeStopped {
                    *self.stoppable.entry(id.clone()).or_default() += 1;
                } else {
                    self.stoppable.remove(id);
                }
            }
            self.stoppable.retain(|id, _| live.contains(id.as_str()));
        }
        self.before = (tracked.iter())
            .map(|tracked| {
                let group = &tracked.group;
                (group.id.clone(), (group.verdict.clone(), group.cpu_percent))
            })
            .collect();
        Current {
            sampled_at: now,
            pressure: reading.pressure,
            total: reading.total,
            used: reading.used,
            compressed: reading.compressed,
            swap_used: reading.swap_used,
            swap_total: reading.swap_total,
            elevated_since: self.elevated_since,
            cpu_percent: machine_cpu.unwrap_or(0.0),
            cpu_known: machine_cpu.is_some(),
            cores: reading.cpu.map_or(0, |ticks| ticks.cores),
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
                Some(Origin::Agent {
                    session: super::cap(match &agent.cwd {
                        Some(cwd) => format!("{name} in {}", groups::from_home(cwd, &self.home)),
                        None => name,
                    }),
                    pid: agent.pid,
                    start: agent.start,
                })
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
                Some(Origin::From(super::cap(from)))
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
        at: &Sample,
        bundle_id: &mut impl FnMut(&Path) -> Option<String>,
    ) -> Tracked {
        let Sample {
            by_pid,
            cpu_percent,
            now,
            baseline,
        } = *at;
        let procs = &reading.processes;
        let root = group.root.map(|at| &procs[at]);
        let id = groups::id(group, procs);
        let (label, place) = groups::label(group, procs, &self.home);
        let (label, place) = (super::cap(label), place.map(super::cap));
        let footprint = group.members.iter().map(|&at| procs[at].footprint).sum();
        let cpu: f64 = group.members.iter().map(|&at| cpu_percent[at]).sum();
        let last_busy = self.busy.entry(id.clone()).or_insert(now);
        if cpu >= BUSY_PERCENT {
            *last_busy = now;
        }
        let idle_seconds = if cpu >= BUSY_PERCENT {
            0
        } else {
            (now - *last_busy).max(0)
        };
        // A baseline's CPU is 0, so it ends busy time too.
        let busy_seconds = if cpu >= FULL_CORE_PERCENT {
            now - *self.full_core_since.entry(id.clone()).or_insert(now)
        } else {
            self.full_core_since.remove(&id);
            0
        };
        let bundle_id = group.bundle.as_ref().and_then(|bundle| bundle_id(bundle));
        let origin =
            root.and_then(|root| self.origins.get(&format!("{}:{}", root.pid, root.start)));
        // launchd took its first process: left behind only if Trubbish saw what started it, and
        // that was no agent that still runs.
        let moved = root.is_some_and(|root| root.ppid <= 1);
        let agent_runs = match origin {
            Some(Origin::Agent { pid, start, .. }) => {
                (by_pid.get(pid)).is_some_and(|&at| procs[at].start == *start)
            }
            _ => false,
        };
        let cwd_deleted = root.is_some_and(|root| root.cwd_deleted);
        let abandoned = moved
            && (cwd_deleted || root.is_some_and(|root| root.script_folder_missing))
            && !agent_runs;
        let abandoned_seconds = if abandoned {
            now - *self.abandoned_since.entry(id.clone()).or_insert(now)
        } else {
            self.abandoned_since.remove(&id);
            0
        };
        let facts = Facts {
            kind: group.kind,
            protected: verdict::protected(group, procs, by_pid, self.me),
            left_behind: moved && origin.is_some() && !agent_runs,
            from_launchd: moved && origin.is_none(),
            abandoned,
            cwd_deleted: abandoned && cwd_deleted,
            abandoned_seconds,
            origin,
            cpu_percent: cpu,
            idle_seconds,
        };
        // A baseline carries the verdict from before the gap; a group new since is judged as idle
        // only from now.
        let (verdict, cpu) = match self.before.get(&id) {
            Some((verdict, cpu)) if baseline => (verdict.clone(), *cpu),
            _ => (verdict::judge(&facts), cpu),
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
                busy_seconds,
                processes,
                verdict,
                how: verdict::how(group.kind, bundle_id.as_deref()),
            },
            root_pid: root.map_or(0, |root| root.pid),
            root_start: root.map_or(0, |root| root.start),
            bundle_id,
        }
    }
}

/// What every group of one sample is tracked from.
#[derive(Clone, Copy)]
struct Sample<'a> {
    by_pid: &'a HashMap<u32, usize>,
    cpu_percent: &'a [f64],
    now: i64,
    /// After a gap: no CPU, and each verdict carried from before.
    baseline: bool,
}

/// The Mac's CPU between two readings of its counters, 0 to 100; None if they didn't move
/// forward, as when a core's counter wrapped.
fn machine_cpu(before: CpuTicks, now: CpuTicks) -> Option<f64> {
    let total = now
        .total
        .checked_sub(before.total)
        .filter(|&total| total > 0)?;
    let busy = now.busy.checked_sub(before.busy)?;
    Some(round((busy as f64 / total as f64 * 100.0).min(100.0)))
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
        cpu_percent: current.cpu_known.then_some(current.cpu_percent),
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
        if let Err(error) = sample(state, &mut machine, &mut sampler, &mut said)
            && error == super::machine::UNSUPPORTED
        {
            return;
        }
        if compacted.elapsed() >= COMPACT_EVERY {
            compacted = Instant::now();
            let _ = ring::rewrite(state, super::now());
        }
        while !signals::stopping() && started.elapsed() < EVERY {
            // The agent's `memory_stop`: judged by a sample now, from this sampler's own state.
            if let Some(ask) = stop::take(state) {
                let answer =
                    sample(state, &mut machine, &mut sampler, &mut said).and_then(|current| {
                        stop::for_agent(
                            state,
                            &current,
                            |id| sampler.may_stop(id),
                            |pid| sampler.group_of(pid),
                            &ask.ids,
                        )
                    });
                stop::answer(state, &ask, answer);
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

/// One sample, written to `now.json` and the ring.
fn sample(
    state: &Path,
    machine: &mut Machine,
    sampler: &mut Sampler,
    said: &mut Option<String>,
) -> crate::Result<Current> {
    match machine.read() {
        Ok(reading) => {
            let now_ms = Timestamp::now().as_millisecond();
            let current = sampler.step(&reading, now_ms, |bundle| machine.bundle_id(bundle));
            let written = super::write_current(state, &current)
                .and_then(|()| ring::append(state, &line(&current)));
            if let Err(error) = written {
                complain(said, format!("can't save the memory reading: {error}"));
            }
            Ok(current)
        }
        Err(error) => {
            complain(said, format!("can't read memory: {error}"));
            Err(error)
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
        let terminal = proc(49, 1, &["/bin/zsh"], "/home/me/repos/lib");
        let mut other = proc(
            50,
            49,
            &["/home/me/.cargo/bin/cargo", "build"],
            "/home/me/repos/lib",
        );
        let ms = |seconds: i64| (START + seconds) * 1000;
        let first = sampler.step(
            &reading(vec![agent, cargo.clone(), terminal, other.clone()]),
            ms(0),
            |_| None,
        );
        assert_eq!(group(&first, "claude").verdict.is, StopVerdict::CheckFirst);
        // The agent ends; launchd takes its cargo, which keeps compiling. The terminal closes.
        cargo.ppid = 1;
        cargo.cpu_ns = 5_000_000_000;
        other.ppid = 1;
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
        // Once in a row: the agent may not stop it yet.
        assert!(!sampler.may_stop("build:42:420"));
        // The other was left by a terminal: a leftover once idle 10 minutes.
        assert_eq!(
            group(&second, "cargo build").verdict.is,
            StopVerdict::CheckFirst
        );
        let later = every_10_s(&mut sampler, &[cargo.clone(), other.clone()], 20, 610);
        assert!(sampler.may_stop("build:42:420"));
        let idle = group(&later, "cargo build");
        assert_eq!(idle.idle_seconds, 610);
        assert_eq!(idle.verdict.is, StopVerdict::CanBeStopped);
        assert_eq!(
            idle.verdict.reasons,
            ["idle 10 min, zsh, which started it, is gone"]
        );

        // `trubbish run` starts again within 5 minutes: it takes nothing a verdict rests on from
        // the file, so the leftover is Check first again until Trubbish sees it idle itself.
        let mut again = Sampler::new(PathBuf::from("/home/me"), 1);
        again.resume(&later, START + 670);
        let resumed = again.step(
            &reading(vec![cargo.clone(), other.clone()]),
            ms(670),
            |_| None,
        );
        assert_ne!(
            group(&resumed, "cargo build").verdict.is,
            StopVerdict::CanBeStopped
        );
        every_10_s(&mut again, &[cargo, other], 680, 690);
        assert!(!again.may_stop("build:42:420"));
    }

    /// Samples `procs` every 10 s from `from` to `to` seconds after `START`, and returns the last.
    fn every_10_s(sampler: &mut Sampler, procs: &[Proc], from: i64, to: i64) -> Current {
        let mut last = None;
        for at in (from..=to).step_by(10) {
            last = Some(sampler.step(&reading(procs.to_vec()), (START + at) * 1000, |_| None));
        }
        last.expect("at least one sample")
    }

    #[test]
    fn a_build_a_running_agent_backgrounded_is_no_leftover_until_the_agent_ends() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let agent = proc(40, 1, &["/home/me/.local/bin/claude"], "/home/me/repos/app");
        let shell = proc(
            41,
            40,
            &["/bin/zsh", "-c", "node server.js &"],
            "/home/me/repos/app",
        );
        let mut node = proc(
            42,
            41,
            &["/opt/homebrew/bin/node", "build.js"],
            "/home/me/repos/app",
        );
        sampler.step(
            &reading(vec![agent.clone(), shell, node.clone()]),
            START * 1000,
            |_| None,
        );
        // The shell exits and launchd takes node; the agent works on.
        node.ppid = 1;
        let running = every_10_s(&mut sampler, &[agent.clone(), node.clone()], 10, 910);
        let build = group(&running, "build");
        assert_eq!(build.verdict.is, StopVerdict::CheckFirst, "{build:?}");
        assert_eq!(
            build.verdict.reasons,
            ["idle 15 min, its agent session (claude in ~/repos/app) still runs"]
        );
        // The agent ends: now its session did.
        let ended = every_10_s(&mut sampler, &[node], 920, 920);
        let build = group(&ended, "build");
        assert_eq!(build.verdict.is, StopVerdict::CanBeStopped, "{build:?}");
        assert_eq!(
            build.verdict.reasons,
            ["idle 15 min, its agent session (claude in ~/repos/app) ended"]
        );
    }

    #[test]
    fn what_launchd_started_from_the_first_sample_is_never_a_leftover() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        // Started at login: launchd was always their parent, so nothing that started them ended.
        let procs = [
            proc(
                60,
                1,
                &[
                    "/opt/homebrew/bin/node",
                    "/home/me/.local/share/sync/daemon.js",
                ],
                "/",
            ),
            proc(
                61,
                1,
                &["/opt/homebrew/bin/python3", "-m", "homeassistant"],
                "/home/me",
            ),
            proc(62, 1, &["/home/me/.cargo/bin/rust-analyzer"], "/home/me"),
        ];
        let later = every_10_s(&mut sampler, &procs, 0, 2 * 3600);
        for label in ["daemon", "homeassistant", "rust-analyzer"] {
            let group = group(&later, label);
            assert_eq!(group.idle_seconds, 2 * 3600, "{group:?}");
            assert_eq!(group.verdict.is, StopVerdict::CheckFirst, "{group:?}");
            assert!(
                group.verdict.reasons[0]
                    .ends_with("launchd started it, not a terminal or an agent"),
                "{group:?}"
            );
        }
    }

    #[test]
    fn what_launchd_holds_whose_folder_was_deleted_is_a_leftover_and_a_login_daemon_is_not() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        // A test's stand-in script, left looping on `sleep` once its test and temporary folder
        // ended; launchd was its parent from the first sample.
        let mut script = proc(
            70,
            1,
            &["/bin/sh", "/tmp/.tmpQ0/stand-in", "store", "build"],
            "/home/me/repos/app/crates/server",
        );
        script.script_folder_missing = true;
        let sleep = proc(
            71,
            70,
            &["/bin/sleep", "0.05"],
            "/home/me/repos/app/crates/server",
        );
        let daemon = proc(
            60,
            1,
            &[
                "/opt/homebrew/bin/node",
                "/home/me/.local/share/sync/daemon.js",
            ],
            "/",
        );
        let first = sampler.step(
            &reading(vec![script.clone(), sleep.clone(), daemon.clone()]),
            START * 1000,
            |_| None,
        );
        assert_eq!(group(&first, "sh").verdict.is, StopVerdict::CheckFirst);
        assert_eq!(sampler.group_of(71).as_deref(), Some("other:70:700"));
        let later = every_10_s(&mut sampler, &[script, sleep, daemon], 10, 3600);
        let left = group(&later, "sh");
        assert_eq!(left.id, "other:70:700");
        assert_eq!(left.verdict.is, StopVerdict::CanBeStopped, "{left:?}");
        assert_eq!(
            left.verdict.reasons,
            [
                "its script's folder is missing and whatever started it has exited, for 1 h; idle 1 h"
            ]
        );
        assert!(sampler.may_stop("other:70:700"));
        let daemon = group(&later, "daemon");
        assert_eq!(daemon.verdict.is, StopVerdict::CheckFirst, "{daemon:?}");
        assert!(
            daemon.verdict.reasons[0].ends_with("launchd started it, not a terminal or an agent"),
            "{daemon:?}"
        );
    }

    /// A training run at 4 cores, its terminal closed, launchd holding it, whose folder was
    /// renamed (`mv ml ml-old`): its working folder reads at the new name, and only the script's
    /// old absolute path is missing, so it stays Check first and the agent may not stop it. Its
    /// working folder deleted, it is a leftover at any CPU.
    #[test]
    fn a_busy_job_launchd_holds_whose_folder_was_renamed_is_checked_first() {
        let run = |cwd_deleted: bool| {
            let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
            let mut job = proc(
                80,
                1,
                &["/usr/bin/python3", "/home/me/repos/ml/train.py"],
                "/home/me/repos/ml-old",
            );
            job.script_folder_missing = true;
            job.cwd_deleted = cwd_deleted;
            let mut last = None;
            for at in (0..=610i64).step_by(10) {
                job.cpu_ns = at as u64 * 4_000_000_000;
                last =
                    Some(sampler.step(&reading(vec![job.clone()]), (START + at) * 1000, |_| None));
            }
            let group = last.unwrap().groups[0].group.clone();
            let may_stop = sampler.may_stop(&group.id);
            (group, may_stop)
        };
        let (renamed, may_stop) = run(false);
        assert_eq!(renamed.cpu_percent, 400.0, "{renamed:?}");
        assert_eq!(renamed.verdict.is, StopVerdict::CheckFirst, "{renamed:?}");
        assert!(!may_stop);
        let (deleted, may_stop) = run(true);
        assert_eq!(deleted.verdict.is, StopVerdict::CanBeStopped, "{deleted:?}");
        assert_eq!(
            deleted.verdict.reasons,
            [
                "its working folder was deleted and whatever started it has exited, for 10 min; using CPU now"
            ]
        );
        assert!(may_stop);
    }

    #[test]
    fn a_gap_between_samples_such_as_sleep_makes_nothing_idle_and_carries_the_verdicts() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let shell = proc(30, 1, &["/bin/zsh"], "/home/me/repos/app");
        let mut vite = proc(
            31,
            30,
            &["node", "/home/me/repos/app/node_modules/.bin/vite"],
            "/home/me/repos/app",
        );
        let mut cargo = proc(
            42,
            1,
            &["/home/me/.cargo/bin/cargo", "build"],
            "/home/me/repos/lib",
        );
        let terminal = proc(43, 1, &["/bin/zsh"], "/home/me/repos/lib");
        let mut cargo_seen = cargo.clone();
        cargo_seen.ppid = 43;
        let ms = |seconds: i64| (START + seconds) * 1000;
        sampler.step(
            &reading(vec![shell.clone(), vite.clone(), terminal, cargo_seen]),
            ms(0),
            |_| None,
        );
        vite.cpu_ns += 10_000_000_000;
        cargo.cpu_ns += 10_000_000_000;
        let before = sampler.step(
            &reading(vec![shell.clone(), vite.clone(), cargo.clone()]),
            ms(10),
            |_| None,
        );
        assert_eq!(group(&before, "vite").verdict.is, StopVerdict::CheckFirst);
        assert_eq!(
            group(&before, "cargo build").verdict.is,
            StopVerdict::CheckFirst
        );
        // The Mac sleeps 2 hours; each used 5 s of CPU in the 10 s after it woke.
        vite.cpu_ns += 5_000_000_000;
        cargo.cpu_ns += 5_000_000_000;
        let woke = sampler.step(
            &reading(vec![shell.clone(), vite.clone(), cargo.clone()]),
            ms(10 + 7200),
            |_| None,
        );
        for label in ["vite", "cargo build"] {
            let group = group(&woke, label);
            assert_eq!(
                group.verdict,
                before
                    .groups
                    .iter()
                    .find(|t| t.group.label == label)
                    .unwrap()
                    .group
                    .verdict
            );
            assert_eq!(group.idle_seconds, 0, "{group:?}");
        }
        // Idle counts again only across samples 10 s apart.
        let idle = every_10_s(&mut sampler, &[shell, vite, cargo], 7220, 7220 + 590);
        assert_eq!(group(&idle, "vite").idle_seconds, 600);
        assert_eq!(
            group(&idle, "cargo build").verdict.is,
            StopVerdict::CanBeStopped
        );
    }

    /// A reading with the Mac's CPU tick counters, and no processes.
    fn ticks(busy: u64, total: u64) -> Reading {
        Reading {
            cpu: Some(CpuTicks {
                busy,
                total,
                cores: 12,
            }),
            ..Reading::default()
        }
    }

    #[test]
    fn machine_cpu_is_the_share_of_ticks_used_since_the_sample_before() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        sampler.step(&ticks(1000, 10_000), START * 1000, |_| None);
        let current = sampler.step(&ticks(4100, 20_000), (START + 10) * 1000, |_| None);
        assert_eq!(current.cpu_percent, 31.0);
        assert!(current.cpu_known);
        assert_eq!(current.cores, 12);
        assert_eq!(line(&current).cpu_percent, Some(31.0));
    }

    #[test]
    fn machine_cpu_is_unknown_on_a_first_sample_and_after_a_gap() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let first = sampler.step(&ticks(1000, 10_000), START * 1000, |_| None);
        assert!(!first.cpu_known);
        assert_eq!(first.cpu_percent, 0.0);
        assert_eq!(first.cores, 12);
        // The ring keeps it as unknown, so the chart leaves a gap rather than a drop to 0%.
        assert_eq!(line(&first).cpu_percent, None);
        // The Mac sleeps 2 hours: the ticks since cover the sleep, so this sample is a baseline.
        let woke = sampler.step(&ticks(9000, 90_000), (START + 7200) * 1000, |_| None);
        assert!(!woke.cpu_known);
        assert_eq!(woke.cpu_percent, 0.0);
        let after = sampler.step(&ticks(9500, 100_000), (START + 7210) * 1000, |_| None);
        assert!(after.cpu_known);
        assert_eq!(after.cpu_percent, 5.0);
        // A reading without the counters, as on a Mac whose call failed.
        let none = sampler.step(&Reading::default(), (START + 7220) * 1000, |_| None);
        assert!(!none.cpu_known);
        assert_eq!(none.cpu_percent, 0.0);
        let next = sampler.step(&ticks(9600, 110_000), (START + 7230) * 1000, |_| None);
        assert!(!next.cpu_known, "no counters before it to compare with");
    }

    /// `procs` sampled every 10 s from `from` to `to` seconds after `START`, each using
    /// `percent` of a core since the sample before; returns the last.
    fn at_cpu(
        sampler: &mut Sampler,
        procs: &mut [Proc],
        percent: u64,
        from: i64,
        to: i64,
    ) -> Current {
        let mut last = None;
        for at in (from..=to).step_by(10) {
            for proc in procs.iter_mut() {
                proc.cpu_ns += percent * 100_000_000;
            }
            last = Some(sampler.step(&reading(procs.to_vec()), (START + at) * 1000, |_| None));
        }
        last.expect("at least one sample")
    }

    fn watcher() -> Proc {
        proc(
            42,
            1,
            &["/opt/homebrew/bin/node", "watch.js"],
            "/home/me/repos/app-old",
        )
    }

    #[test]
    fn a_group_at_a_full_core_counts_busy_time() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let mut procs = [watcher()];
        let first = at_cpu(&mut sampler, &mut procs, 100, 0, 0);
        assert_eq!(first.groups[0].group.busy_seconds, 0);
        let later = at_cpu(&mut sampler, &mut procs, 100, 10, 16 * 60);
        let busy = &later.groups[0].group;
        assert_eq!(busy.cpu_percent, 100.0);
        assert!(busy.busy_seconds >= 900, "{busy:?}");
        assert_eq!(busy.busy_seconds, 16 * 60 - 10);
        // 80% of a core is busy too.
        let still = at_cpu(&mut sampler, &mut procs, 80, 16 * 60 + 10, 16 * 60 + 10);
        assert_eq!(still.groups[0].group.busy_seconds, 16 * 60);
    }

    #[test]
    fn one_sample_below_ends_busy_time() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let mut procs = [watcher()];
        let busy = at_cpu(&mut sampler, &mut procs, 100, 0, 16 * 60);
        assert!(busy.groups[0].group.busy_seconds >= 900);
        let calm = at_cpu(&mut sampler, &mut procs, 50, 16 * 60 + 10, 16 * 60 + 10);
        assert_eq!(calm.groups[0].group.busy_seconds, 0);
        // Busy again starts from 0.
        let again = at_cpu(&mut sampler, &mut procs, 100, 16 * 60 + 20, 16 * 60 + 30);
        assert_eq!(again.groups[0].group.busy_seconds, 10);
    }

    #[test]
    fn busy_time_restarts_after_a_gap() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let mut procs = [watcher()];
        let before = at_cpu(&mut sampler, &mut procs, 100, 0, 10 * 60);
        assert_eq!(before.groups[0].group.busy_seconds, 10 * 60 - 10);
        // The Mac sleeps 2 hours and wakes with it still at a full core: the sleep doesn't count.
        let woke = at_cpu(
            &mut sampler,
            &mut procs,
            100,
            10 * 60 + 7200,
            10 * 60 + 7200,
        );
        assert_eq!(woke.groups[0].group.busy_seconds, 0);
        let next = at_cpu(
            &mut sampler,
            &mut procs,
            100,
            10 * 60 + 7210,
            10 * 60 + 7210,
        );
        assert_eq!(next.groups[0].group.busy_seconds, 0);
        let after = at_cpu(
            &mut sampler,
            &mut procs,
            100,
            10 * 60 + 7220,
            10 * 60 + 7220,
        );
        assert_eq!(after.groups[0].group.busy_seconds, 10);
    }

    #[test]
    fn a_new_group_id_starts_over() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let mut procs = [watcher()];
        let busy = at_cpu(&mut sampler, &mut procs, 100, 0, 16 * 60);
        assert_eq!(busy.groups[0].group.id, "build:42:420");
        assert!(busy.groups[0].group.busy_seconds >= 900);
        // It exits and another process takes over the same work, a new group.
        let mut procs = [proc(
            43,
            1,
            &["/opt/homebrew/bin/node", "watch.js"],
            "/home/me/repos/app-old",
        )];
        let taken = at_cpu(&mut sampler, &mut procs, 100, 16 * 60 + 10, 16 * 60 + 20);
        assert_eq!(taken.groups[0].group.id, "build:43:430");
        assert_eq!(taken.groups[0].group.busy_seconds, 0);
        assert!(!sampler.full_core_since.contains_key("build:42:420"));
    }

    #[test]
    fn a_label_or_folder_is_at_most_200_characters() {
        let mut sampler = Sampler::new(PathBuf::from("/home/me"), 1);
        let long = format!("/home/me/{}", "x".repeat(300 << 10));
        let cargo = proc(
            42,
            1,
            &[&format!("{long}/cargo{}", "y".repeat(300 << 10)), "build"],
            &long,
        );
        let current = sampler.step(&reading(vec![cargo]), START * 1000, |_| None);
        let group = &current.groups[0].group;
        assert!(group.label.chars().count() <= 200, "{}", group.label.len());
        assert!(group.label.ends_with('…'));
        assert!(group.where_.as_ref().unwrap().chars().count() <= 200);
        assert!(line(&current).top[0].label.len() < 1000);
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
