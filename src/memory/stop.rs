//! Stopping groups: `memory-stop <group id>… (--print | --expect <fingerprint>)`, which Matt
//! confirms in Prompting Time, and the agent's `memory_stop`, which stops only groups rated Can be
//! stopped. Nothing else in Trubbish signals a process. Either takes a group by its ID, or by
//! `pid:<pid>` the group a process is in, however small, which `memory_list` may not list:
//! `memory-stop` finds it in the processes now, the agent's in the sampler's last sample.
//!
//! The agent's `memory_stop` runs in `trubbish mcp`, which the agent's CLI starts, so it stops
//! nothing itself and never reads a verdict from a file: the agent's shell could rewrite
//! `now.json`. It writes `memory/agent-stop.json` naming the groups and waits (`ask`); `trubbish
//! run`'s sampler takes it (`take`), samples at once, and stops only the groups that sample and
//! the one before rate Can be stopped (`for_agent`), from its own state, then answers in
//! `memory/agent-stopped.json`.
//!
//! `--print` builds the request from the newest reading (each group, its footprint, verdict, and
//! how it goes), saves it as `memory/stop-request.json` with the fingerprint of its text, and
//! prints that text for Prompting Time to show. `--expect` takes the saved request only when its
//! text, rendered again, has the fingerprint Matt confirmed and it names the same groups: a
//! reading 10 s later has other footprints and idle times, so building it again would never match.
//! What keeps the stop to what Matt saw is the check just before each group goes: its first
//! process has the same ID and start time, so a reused ID is never signalled, and its verdict in
//! the newest reading is the same; a group that changed is skipped, saying why.
//!
//! A stop sends SIGTERM to the first process and every process it started, and SIGKILL 10 s later
//! to what still runs, each checked by start time again; an app is asked to quit with AppleScript,
//! which lets it save, and is never killed. `memory/stopping.json` holds the stop's progress for
//! the page (`stopping` in `memory`), and its summary for 10 minutes after.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use prompting_time_plugin::confirm::{self, Mode, Outcome, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use jiff::Timestamp;
use prompting_time_plugin::{RUN_LOCK, run_lock};

use super::{Current, groups, machine, verdict};
use crate::clean::{self, Error};
use crate::page_types::{
    MemoryStopping, Pressure, StopHow, StopVerdict, StoppingGroup, StoppingState,
};
use crate::scan_progress::size;
use crate::{Result, state, status};

/// The stop under way, or the last one's summary.
const STOPPING: &str = "stopping.json";
/// The request `--print` saved, which `--expect` takes.
const REQUEST: &str = "stop-request.json";
/// Where `--print` saves the text Prompting Time shows.
const SHOWN: &str = "requests/memory-stop.txt";
/// How long a stopped group has after SIGTERM before SIGKILL, and an app to quit.
pub const WAIT: Duration = Duration::from_secs(10);
/// How long the page shows a finished stop's summary.
const SHOW_FOR: i64 = 10 * 60;
/// The most groups one stop takes.
pub const MOST: usize = 50;
/// The agent's request, until `trubbish run` takes it.
const ASK: &str = "agent-stop.json";
/// `trubbish run`'s answer to it.
const ANSWER: &str = "agent-stopped.json";
/// How long the agent's `memory_stop` waits for `trubbish run` to take its request.
const TAKE_WAIT: Duration = Duration::from_secs(15);
/// How long it waits for the answer: a sample, then the stop's `WAIT` and SIGKILL's 2 s.
const ANSWER_WAIT: Duration = Duration::from_secs(45);

/// The agent's request: the groups, and a token its answer repeats.
#[derive(Serialize, Deserialize)]
pub struct Ask {
    pub token: String,
    pub ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    token: String,
    #[serde(default)]
    reply: Option<Value>,
    #[serde(default)]
    error: Option<String>,
}

/// One group a stop takes, as the reading had it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Planned {
    pub id: String,
    /// Such as `cargo test in ~/repos/app`.
    pub name: String,
    pub footprint: u64,
    pub is: StopVerdict,
    pub reasons: Vec<String>,
    pub how: StopHow,
    pub root_pid: u32,
    pub root_start: i64,
    pub bundle_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// When the reading it was built from was taken.
    pub sampled_at: i64,
    pub groups: Vec<Planned>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    fingerprint: String,
    request: Request,
}

fn verdict_words(is: StopVerdict) -> &'static str {
    match is {
        StopVerdict::CanBeStopped => "Can be stopped",
        StopVerdict::CheckFirst => "Check first",
        StopVerdict::Never => "Never",
    }
}

/// How a stop names a process rather than a group: `pid:<process ID>`, which names the group that
/// process is in, however small, such as a script holding a folder the agent would clean.
pub const PID: &str = "pid:";

/// The group `id` names: itself, or for `pid:<pid>` the group `group_of` says that process is in.
fn group_named(id: &str, group_of: &impl Fn(u32) -> Option<String>) -> Result<String> {
    let Some(pid) = id.strip_prefix(PID) else {
        return Ok(id.to_owned());
    };
    let pid: u32 =
        (pid.parse()).map_err(|_| format!("{id} names no process; give pid:<process ID>"))?;
    group_of(pid).ok_or_else(|| format!("process {pid} isn't running"))
}

/// `ids` with each `pid:<pid>` replaced by the ID of the group that process is in now, by the
/// processes now: for `memory-stop`, which runs apart from `trubbish run`'s sampler.
fn named_now(ids: &[String]) -> Result<Vec<String>> {
    if !ids.iter().any(|id| id.starts_with(PID)) {
        return Ok(ids.to_vec());
    }
    let procs = machine::processes()?;
    let by_pid = groups::ids(&groups::group(&procs), &procs);
    (ids.iter())
        .map(|id| group_named(id, &|pid| by_pid.get(&pid).cloned()))
        .collect()
}

/// The request for the groups `ids` names in `current`; refused for a group the reading doesn't
/// have, and for one never stopped.
pub fn plan(current: &Current, ids: &[String]) -> Result<Request> {
    let ids = once_each(ids);
    if ids.len() > MOST {
        return Err(format!("a stop takes at most {MOST} groups"));
    }
    let mut groups = Vec::new();
    for id in ids {
        let tracked = current.group(id).ok_or_else(|| {
            format!("{id} isn't a group in Trubbish's newest memory reading; the page shows the groups now")
        })?;
        let verdict = &tracked.group.verdict;
        if verdict.is == StopVerdict::Never {
            return Err(format!(
                "{} is never stopped: {}",
                tracked.named(),
                verdict.reasons.join("; ")
            ));
        }
        groups.push(Planned {
            id: id.clone(),
            name: tracked.named(),
            footprint: tracked.group.footprint,
            is: verdict.is,
            reasons: verdict.reasons.clone(),
            how: tracked.group.how,
            root_pid: tracked.root_pid,
            root_start: tracked.root_start,
            bundle_id: tracked.bundle_id.clone(),
        });
    }
    Ok(Request {
        sampled_at: current.sampled_at,
        groups,
    })
}

/// `ids` without repeats, in their order.
fn once_each(ids: &[String]) -> Vec<&String> {
    let mut seen = HashSet::new();
    ids.iter().filter(|id| seen.insert(id.as_str())).collect()
}

fn word(how: StopHow) -> &'static str {
    match how {
        StopHow::Stop => "Stop",
        StopHow::Quit => "Quit",
    }
}

/// The text Prompting Time shows, which the fingerprint covers: every field of the request.
pub fn render(request: &Request) -> String {
    let count = request.groups.len();
    let total: u64 = request.groups.iter().map(|planned| planned.footprint).sum();
    let mut text = format!(
        "Stop {count} {}, {} of memory by Trubbish's reading at {}:\n",
        if count == 1 { "group" } else { "groups" },
        size(total),
        status::local_seconds(request.sampled_at)
    );
    for planned in &request.groups {
        text.push_str(&format!(
            "- {} {} ({}): {}, {}\n",
            word(planned.how),
            clean::shown(&planned.name),
            size(planned.footprint),
            verdict_words(planned.is),
            clean::shown(&planned.reasons.join("; "))
        ));
    }
    text.push_str(
        "Trubbish checks each again just before: it skips one whose first process ended or whose \
         verdict changed.\n\nHow each goes:\n",
    );
    for planned in &request.groups {
        text.push('\n');
        text.push_str(&format!(
            "{} {}\n  ID {}: process {}, started {}\n",
            word(planned.how),
            clean::shown(&planned.name),
            clean::shown(&planned.id),
            planned.root_pid,
            status::local_seconds(planned.root_start)
        ));
        match (planned.how, &planned.bundle_id) {
            (StopHow::Quit, Some(bundle)) => text.push_str(&format!(
                "  Asks the app ({}) to quit with AppleScript, which lets it save; never killed\n",
                clean::shown(bundle)
            )),
            _ => text.push_str(
                "  SIGTERM to it and every process it started, then SIGKILL after 10 s to what \
                 still runs\n",
            ),
        }
    }
    text
}

/// `memory-stop <group id>… --print | --expect <fingerprint>`.
pub fn confirmed(ids: &[String], mode: &Mode) -> std::result::Result<(), Error> {
    if matches!(mode, Mode::Expect(_)) && eevee_os::agent::started_by_agent() {
        return Err(Error::Refused(
            "a chat's agent started this stop; only you can confirm one, on Trubbish's page".into(),
        ));
    }
    let state = state::dir()?;
    if let Some(running) = running(&state) {
        return Err(Error::Refused(format!(
            "a stop is under way (process {}); wait for it to end",
            running.pid
        )));
    }
    let folder = super::folder(&state);
    let shown = state.join(SHOWN);
    let saved_file = folder.join(REQUEST);
    let request = match mode {
        Mode::Print => plan(&super::fresh(&state, super::now())?, &named_now(ids)?)?,
        Mode::Expect(_) => {
            let saved: Saved = fs::read_to_string(&saved_file)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .ok_or(Error::Changed)?;
            let named: Vec<&str> = saved.request.groups.iter().map(|g| g.id.as_str()).collect();
            // A process named by its ID must still be in the group the request names.
            let ids = named_now(ids).map_err(|_| Error::Changed)?;
            let mut asked: Vec<&str> = Vec::new();
            for id in &ids {
                if !asked.contains(&id.as_str()) {
                    asked.push(id);
                }
            }
            if named != asked || confirm::fingerprint(&render(&saved.request)) != saved.fingerprint
            {
                return Err(Error::Changed);
            }
            saved.request
        }
    };
    let text = render(&request);
    if let Some(parent) = shown.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("can't make {}: {error}", parent.display()))?;
    }
    match confirm::confirm(mode, &text, &state, Path::new(SHOWN), &mut io::stdout()) {
        Ok(Outcome::Printed) => {
            let saved = Saved {
                fingerprint: confirm::fingerprint(&text),
                request,
            };
            eevee_os::fs::write_atomic(
                &saved_file,
                serde_json::to_string(&saved)
                    .expect("a request is JSON")
                    .as_bytes(),
                0o600,
            )
            .map_err(|error| format!("can't write {}: {error}", saved_file.display()))?;
            Ok(())
        }
        Ok(Outcome::Confirmed) => {
            let _ = fs::remove_file(&saved_file);
            let current = super::fresh(&state, super::now())?;
            let stopping = stop(&state, &current, &request.groups, false)?;
            println!("{}", summary(&stopping));
            Ok(())
        }
        Err(Refusal::Changed) => Err(Error::Changed),
        Err(Refusal::TooLarge { bytes }) => Err(Error::Refused(format!(
            "the request is {bytes} bytes, more than Prompting Time shows; choose fewer groups"
        ))),
        Err(Refusal::Io(error)) => Err(Error::Refused(format!(
            "can't save {}: {error}",
            shown.display()
        ))),
        Err(refusal) => Err(Error::Refused(refusal.to_string())),
    }
}

/// The agent's `memory_stop`, in `trubbish mcp`: asks the running Trubbish to stop the groups
/// `ids` names, waits for it to, and says what it stopped and skipped, and why.
pub fn ask(ids: &[String]) -> Result<Value> {
    let ids: Vec<String> = once_each(ids).into_iter().cloned().collect();
    if ids.is_empty() {
        return Err("name the groups to stop".into());
    }
    if ids.len() > MOST {
        return Err(format!("a stop takes at most {MOST} groups"));
    }
    let state = state::dir()?;
    if run_lock::holder(&state, RUN_LOCK, state::NAME).is_none() {
        return Err(
            "Trubbish isn't running, so nothing would stop; the user starts it in Prompting Time"
                .into(),
        );
    }
    super::fresh(&state, super::now())?;
    let folder = super::folder(&state);
    let file = folder.join(ASK);
    if file.exists() || running(&state).is_some() {
        return Err("a stop is under way; wait for it to end and ask again".into());
    }
    let token = format!(
        "{}-{}",
        std::process::id(),
        Timestamp::now().as_nanosecond()
    );
    let text = serde_json::to_string(&Ask {
        token: token.clone(),
        ids,
    })
    .expect("a request is JSON");
    eevee_os::fs::write_atomic(&file, text.as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", file.display()))?;
    let started = Instant::now();
    while file.exists() {
        if started.elapsed() > TAKE_WAIT {
            let _ = fs::remove_file(&file);
            return Err(format!(
                "Trubbish didn't take the stop within {} s, so nothing was stopped",
                TAKE_WAIT.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let started = Instant::now();
    loop {
        let answer = fs::read_to_string(folder.join(ANSWER))
            .ok()
            .and_then(|text| serde_json::from_str::<Answer>(&text).ok())
            .filter(|answer| answer.token == token);
        match answer {
            Some(Answer {
                error: Some(error), ..
            }) => return Err(error),
            Some(Answer {
                reply: Some(reply), ..
            }) => return Ok(reply),
            _ if started.elapsed() > ANSWER_WAIT => {
                return Err(
                    "Trubbish took the stop but hasn't said how it went; the page shows it".into(),
                );
            }
            _ => thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// For `trubbish run`'s sampler: the agent's request, if it asked.
pub fn take(state: &Path) -> Option<Ask> {
    let file = super::folder(state).join(ASK);
    let text = fs::read_to_string(&file).ok()?;
    let _ = fs::remove_file(&file);
    match serde_json::from_str(&text) {
        Ok(ask) => Some(ask),
        Err(error) => {
            eprintln!(
                "{} the agent's stop isn't a request: {error}",
                Timestamp::now()
            );
            None
        }
    }
}

/// For `trubbish run` as it starts: drops a request the last run never took.
pub fn recover(state: &Path) {
    let _ = fs::remove_file(super::folder(state).join(ASK));
}

/// For `trubbish run`'s sampler: answers `ask`.
pub fn answer(state: &Path, ask: &Ask, result: Result<Value>) {
    let (reply, error) = match result {
        Ok(reply) => (Some(reply), None),
        Err(error) => (None, Some(error)),
    };
    let answer = Answer {
        token: ask.token.clone(),
        reply,
        error,
    };
    let path = super::folder(state).join(ANSWER);
    if let Err(error) = eevee_os::fs::write_atomic(
        &path,
        serde_json::to_string(&answer)
            .expect("an answer is JSON")
            .as_bytes(),
        0o600,
    ) {
        eprintln!(
            "{} can't write {}: {error}",
            Timestamp::now(),
            path.display()
        );
    }
}

/// For `trubbish run`'s sampler: stops the groups `ids` names that `current`, its sample just
/// now, rates Can be stopped, and `may_stop`, the sampler, says the samples before did too; skips
/// the rest saying why. A `pid:<pid>` names the group `group_of`, the sampler, says that process
/// was in at that sample.
pub fn for_agent(
    state: &Path,
    current: &Current,
    may_stop: impl Fn(&str) -> bool,
    group_of: impl Fn(u32) -> Option<String>,
    ids: &[String],
) -> Result<Value> {
    let mut skipped = Vec::new();
    let mut named = Vec::new();
    for id in once_each(ids) {
        match group_named(id, &group_of) {
            Ok(group) => named.push(group),
            Err(why) => skipped.push(json!({"id": id, "why": why})),
        }
    }
    let mut take = Vec::new();
    for id in once_each(&named) {
        match current.group(id) {
            None => skipped.push(
                json!({"id": id, "why": "no such group in the newest reading; call memory_list"}),
            ),
            Some(tracked) if tracked.group.verdict.is != StopVerdict::CanBeStopped => {
                let verdict = &tracked.group.verdict;
                let then = if verdict.is == StopVerdict::Never {
                    "never stopped"
                } else {
                    "only the user can stop it: propose it on a card with target memory:[…]"
                };
                skipped.push(json!({
                    "id": id,
                    "group": tracked.named(),
                    "why": format!("{}: {}; {then}", verdict_words(verdict.is), verdict.reasons.join("; ")),
                }));
            }
            Some(tracked) if !may_stop(id) => skipped.push(json!({
                "id": id,
                "group": tracked.named(),
                "why": "rated Can be stopped only in the newest reading; Trubbish stops a group \
                        once two readings 10 s apart in a row rate it so: ask again in 10 s",
            })),
            Some(_) => take.push(id.clone()),
        }
    }
    let stopping = if take.is_empty() {
        None
    } else {
        Some(stop(state, current, &plan(current, &take)?.groups, true)?)
    };
    let mut out = json!({"skipped": skipped});
    if let Some(stopping) = &stopping {
        out["stopped"] = (stopping.items.iter())
            .filter(|group| group.state == StoppingState::Stopped)
            .map(|group| json!({"group": group.name, "footprint": status::gib(group.footprint)}))
            .collect();
        for group in &stopping.items {
            if group.state != StoppingState::Stopped {
                skipped.push(json!({"id": group.id, "group": group.name, "why": group.says}));
            }
        }
        out["skipped"] = json!(skipped);
        out["freed"] = json!(status::gib(stopping.freed));
        out["pressure"] = json!(format!(
            "{} → {}",
            pressure_word(stopping.pressure_before),
            stopping.pressure_after.map_or("unknown", pressure_word)
        ));
    }
    out["memory_used_before"] = json!(status::gib(current.used));
    Ok(out)
}

pub fn pressure_word(pressure: Pressure) -> &'static str {
    match pressure {
        Pressure::Normal => "normal",
        Pressure::Warning => "warning",
        Pressure::Critical => "critical",
    }
}

/// Such as `Stopped 2 groups, 7.4 GiB; skipped 1: …`.
fn summary(stopping: &MemoryStopping) -> String {
    let stopped = (stopping.items.iter())
        .filter(|group| group.state == StoppingState::Stopped)
        .count();
    let mut text = format!(
        "Stopped {stopped} of {}, freeing {}.",
        stopping.items.len(),
        size(stopping.freed)
    );
    for group in &stopping.items {
        if let Some(says) = &group.says {
            text.push_str(&format!("\n{}: {says}", group.name));
        }
    }
    text
}

fn read_stopping(state: &Path) -> Option<MemoryStopping> {
    let text = fs::read_to_string(super::folder(state).join(STOPPING)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_stopping(state: &Path, stopping: &MemoryStopping) {
    let _ = eevee_os::fs::write_atomic(
        &super::folder(state).join(STOPPING),
        serde_json::to_string(stopping)
            .expect("a stop is JSON")
            .as_bytes(),
        0o600,
    );
}

fn alive(pid: u32) -> bool {
    let Some(pid) = machine::pid_t(pid) else {
        return false;
    };
    // SAFETY: signal 0 only asks whether the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    exists || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// The stop under way: one not finished whose process still runs.
fn running(state: &Path) -> Option<MemoryStopping> {
    read_stopping(state).filter(|stopping| {
        stopping.finished_at.is_none() && stopping.pid != 0 && alive(stopping.pid)
    })
}

/// The stop for the page: under way, or ended within 10 minutes; one whose process ended without
/// finishing shows as ended then.
pub fn shown(state: &Path, now: i64) -> Option<MemoryStopping> {
    let mut stopping = read_stopping(state)?;
    if stopping.finished_at.is_none() && !(stopping.pid != 0 && alive(stopping.pid)) {
        stopping.finished_at = Some(stopping.started_at.clone());
    }
    let finished = (stopping.finished_at.as_deref())
        .and_then(|at| at.parse::<jiff::Timestamp>().ok())
        .map(|at| at.as_second());
    match finished {
        Some(finished) if now - finished > SHOW_FOR => None,
        _ => Some(stopping),
    }
}

/// A process to signal: its ID and start time.
type Named = (u32, i64);

/// The process `root` names and every process it started, now.
fn tree(procs: &[super::Proc], root: Named) -> Vec<Named> {
    let mut children: HashMap<u32, Vec<&super::Proc>> = HashMap::new();
    for proc in procs {
        children.entry(proc.ppid).or_default().push(proc);
    }
    let mut found = vec![root];
    let mut seen: HashSet<u32> = HashSet::from([root.0]);
    let mut at = 0;
    while at < found.len() {
        for child in children.get(&found[at].0).into_iter().flatten() {
            if child.pid > 1 && seen.insert(child.pid) {
                found.push((child.pid, child.start));
            }
        }
        at += 1;
    }
    found
}

/// Whether the process `named` names still runs: the same ID with the same start time.
fn runs(named: Named) -> bool {
    machine::started(named.0) == Some(named.1)
}

/// Sends `signal` to `named` if it is still the same process: never to process 1 or below, one
/// whose ID `kill` can't name as one process, or this one.
fn signal(named: Named, signal: libc::c_int) {
    let Some(pid) = machine::pid_t(named.0) else {
        return;
    };
    if pid > 1 && named.0 != std::process::id() && runs(named) {
        // SAFETY: kill only sends a signal, to the one process `pid` names.
        unsafe { libc::kill(pid, signal) };
    }
}

/// Why the group whose first process is `root` is never stopped, judged from the processes now,
/// not from any file: the system's, another user's, Prompting Time's, Trubbish's, or what either
/// started; also when `root` no longer starts a group of its own.
fn never(procs: &[super::Proc], root: Named, me: u32) -> Option<String> {
    let by_pid = groups::index(procs);
    let found = groups::group(procs).into_iter().find(|group| {
        group
            .root
            .is_some_and(|at| (procs[at].pid, procs[at].start) == root)
    });
    let Some(group) = found else {
        return Some("its process no longer starts a group of its own".into());
    };
    if group.kind == crate::page_types::MemoryKind::System {
        return Some("never stopped: macOS's own, or another user's".into());
    }
    verdict::protected(&group, procs, &by_pid, me).map(|why| format!("never stopped: {why}"))
}

/// Stops `planned`, checking each again just before against `current` and the processes then, and
/// records the progress in `memory/stopping.json`.
pub fn stop(
    state: &Path,
    current: &Current,
    planned: &[Planned],
    by_agent: bool,
) -> Result<MemoryStopping> {
    if let Some(running) = running(state) {
        return Err(format!(
            "a stop is under way (process {}); wait for it to end",
            running.pid
        ));
    }
    // `trubbish run`, whose chats' agents are never stopped.
    let run = run_lock::holder(state, RUN_LOCK, state::NAME).unwrap_or(std::process::id());
    let mut stopping = MemoryStopping {
        started_at: jiff::Timestamp::now().to_string(),
        finished_at: None,
        by_agent,
        problem: None,
        items: (planned.iter())
            .map(|planned| StoppingGroup {
                id: planned.id.clone(),
                name: planned.name.clone(),
                footprint: planned.footprint,
                how: planned.how,
                state: StoppingState::Waiting,
                says: None,
            })
            .collect(),
        freed: 0,
        pressure_before: current.pressure,
        pressure_after: None,
        pid: std::process::id(),
    };
    write_stopping(state, &stopping);
    let procs = match machine::processes() {
        Ok(procs) => procs,
        Err(problem) => {
            stopping.problem = Some(problem.clone());
            stopping.finished_at = Some(jiff::Timestamp::now().to_string());
            write_stopping(state, &stopping);
            return Err(problem);
        }
    };
    // This process and those above it: what runs this stop is never stopped by it.
    let by_pid: HashMap<u32, &super::Proc> = procs.iter().map(|proc| (proc.pid, proc)).collect();
    let mut mine = HashSet::from([std::process::id()]);
    let mut here = std::process::id();
    while let Some(proc) = by_pid.get(&here) {
        if proc.ppid <= 1 || !mine.insert(proc.ppid) {
            break;
        }
        here = proc.ppid;
    }
    let mut signalled: Vec<(usize, Vec<Named>)> = Vec::new();
    let mut quitting: Vec<(usize, std::process::Child)> = Vec::new();
    for (at, planned) in planned.iter().enumerate() {
        let group = &mut stopping.items[at];
        let root = (planned.root_pid, planned.root_start);
        let skip = if !runs(root) {
            Some("it ended, or its process ID is now another program's".to_string())
        } else if let Some(why) = changed(current, planned) {
            Some(why)
        } else if let Some(why) = never(&procs, root, run) {
            Some(why)
        } else if mine.contains(&planned.root_pid) {
            Some("it runs this stop".into())
        } else {
            None
        };
        if let Some(why) = skip {
            group.state = StoppingState::Skipped;
            group.says = Some(why);
            continue;
        }
        group.state = StoppingState::Working;
        match (planned.how, &planned.bundle_id) {
            (StopHow::Quit, Some(bundle)) => match quit(bundle) {
                Ok(child) => quitting.push((at, child)),
                Err(why) => {
                    group.state = StoppingState::Failed;
                    group.says = Some(why);
                }
            },
            _ => {
                let members: Vec<Named> = tree(&procs, root)
                    .into_iter()
                    .filter(|(pid, _)| !mine.contains(pid))
                    .collect();
                for &named in members.iter().rev() {
                    signal(named, libc::SIGTERM);
                }
                signalled.push((at, members));
            }
        }
    }
    write_stopping(state, &stopping);
    let all_ended = |signalled: &[(usize, Vec<Named>)]| {
        signalled
            .iter()
            .all(|(_, members)| !members.iter().any(|&named| runs(named)))
            && quitting
                .iter()
                .all(|(at, _)| !runs((planned[*at].root_pid, planned[*at].root_start)))
    };
    wait_until(WAIT, || all_ended(&signalled));
    let mut killed = false;
    for (_, members) in &signalled {
        for &named in members {
            if runs(named) {
                signal(named, libc::SIGKILL);
                killed = true;
            }
        }
    }
    if killed {
        wait_until(Duration::from_secs(2), || {
            signalled
                .iter()
                .all(|(_, members)| !members.iter().any(|&named| runs(named)))
        });
    }
    for (at, members) in &signalled {
        let group = &mut stopping.items[*at];
        if members.iter().any(|&named| runs(named)) {
            group.state = StoppingState::Failed;
            group.says = Some("it still runs after SIGKILL".into());
        } else {
            group.state = StoppingState::Stopped;
        }
    }
    for (at, mut child) in quitting {
        let group = &mut stopping.items[at];
        if runs((planned[at].root_pid, planned[at].root_start)) {
            group.state = StoppingState::Failed;
            group.says = Some(
                "asked it to quit; it still runs, perhaps waiting for you to save something".into(),
            );
        } else {
            group.state = StoppingState::Stopped;
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    stopping.freed = (stopping.items.iter())
        .filter(|group| group.state == StoppingState::Stopped)
        .map(|group| group.footprint)
        .sum();
    stopping.pressure_after = machine::pressure();
    stopping.finished_at = Some(jiff::Timestamp::now().to_string());
    write_stopping(state, &stopping);
    Ok(stopping)
}

/// Why `planned` isn't what the newest reading says now, if it isn't.
fn changed(current: &Current, planned: &Planned) -> Option<String> {
    let Some(tracked) = current.group(&planned.id) else {
        return Some("it isn't in Trubbish's newest reading any more".into());
    };
    let verdict = &tracked.group.verdict;
    if verdict.is != planned.is {
        return Some(format!(
            "its verdict changed to {}: {}",
            verdict_words(verdict.is),
            verdict.reasons.join("; ")
        ));
    }
    if verdict.is == StopVerdict::Never {
        return Some(format!("never stopped: {}", verdict.reasons.join("; ")));
    }
    None
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() && started.elapsed() < limit {
        thread::sleep(Duration::from_millis(100));
    }
}

/// Asks the app `bundle` names to quit, with AppleScript.
fn quit(bundle: &str) -> Result<std::process::Child> {
    if bundle.is_empty()
        || !(bundle.chars()).all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return Err(format!("{bundle} isn't a bundle ID Trubbish can name"));
    }
    if !cfg!(target_os = "macos") {
        return Err("quitting an app works only on macOS".into());
    }
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &format!("tell application id \"{bundle}\" to quit")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("can't run osascript: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_types::{MemoryGroup, MemoryKind, MemoryVerdict};

    fn tracked(id: &str, is: StopVerdict, how: StopHow) -> super::super::Tracked {
        super::super::Tracked {
            group: MemoryGroup {
                id: id.into(),
                kind: MemoryKind::Build,
                label: "cargo test".into(),
                where_: Some("~/repos/app".into()),
                footprint: 6_500_000_000,
                cpu_percent: 180.0,
                idle_seconds: 0,
                processes: Vec::new(),
                verdict: MemoryVerdict {
                    is,
                    reasons: vec!["using CPU now".into()],
                },
                how,
            },
            root_pid: 41234,
            root_start: 1_798_040_000,
            bundle_id: None,
        }
    }

    #[test]
    fn the_request_names_each_group_its_footprint_verdict_and_how_and_refuses_never() {
        let current = Current {
            sampled_at: 1_798_050_000,
            groups: vec![
                tracked(
                    "build:41234:1798040000",
                    StopVerdict::CheckFirst,
                    StopHow::Stop,
                ),
                tracked("system", StopVerdict::Never, StopHow::Stop),
            ],
            ..Current::default()
        };
        let request = plan(&current, &["build:41234:1798040000".into()]).unwrap();
        let text = render(&request);
        assert!(
            text.starts_with("Stop 1 group, 6.1 GiB of memory by Trubbish's reading at "),
            "{text}"
        );
        assert!(
            text.contains(
                "- Stop cargo test in ~/repos/app (6.1 GiB): Check first, using CPU now\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("  ID build:41234:1798040000: process 41234, started "),
            "{text}"
        );
        assert!(text.contains("then SIGKILL after 10 s"), "{text}");
        assert!(
            plan(&current, &["system".into()])
                .unwrap_err()
                .contains("never stopped")
        );
        assert!(
            plan(&current, &["build:1:1".into()])
                .unwrap_err()
                .contains("isn't a group")
        );
    }

    #[test]
    fn a_group_named_twice_counts_once_toward_the_most() {
        let current = Current {
            sampled_at: 1_798_050_000,
            groups: vec![tracked(
                "build:41234:1798040000",
                StopVerdict::CheckFirst,
                StopHow::Stop,
            )],
            ..Current::default()
        };
        let ids = vec!["build:41234:1798040000".to_string(); MOST + 1];
        assert_eq!(plan(&current, &ids).unwrap().groups.len(), 1);
    }

    #[test]
    fn what_prompting_time_trubbish_or_the_system_runs_is_never_stopped_by_the_processes_now() {
        use crate::memory::groups::tests::proc;
        let pt = "/Applications/Prompting Time.app/Contents/MacOS/prompting-time";
        let mut logd = proc(5, 1, &["/usr/libexec/logd"], "/");
        logd.mine = false;
        let procs = [
            logd,
            proc(10, 1, &[pt], "/"),
            proc(
                11,
                10,
                &["/home/me/.cargo/bin/cargo", "build"],
                "/home/me/repos/app",
            ),
            proc(
                20,
                1,
                &["/home/me/plugins/trubbish/libexec/trubbish", "run"],
                "/",
            ),
            proc(
                21,
                20,
                &["/home/me/.local/bin/devin"],
                "/home/me/.cache/trubbish/chats/1",
            ),
            proc(
                30,
                1,
                &["/home/me/.cargo/bin/cargo", "test"],
                "/home/me/repos/lib",
            ),
        ];
        let never = |pid: u32| never(&procs, (pid, i64::from(pid) * 10), 20);
        assert_eq!(
            never(5).as_deref(),
            Some("its process no longer starts a group of its own")
        );
        assert_eq!(
            never(11).as_deref(),
            Some("never stopped: Prompting Time started it")
        );
        assert_eq!(never(20).as_deref(), Some("never stopped: Trubbish itself"));
        assert_eq!(
            never(21).as_deref(),
            Some("never stopped: this chat's own agent, which Trubbish runs")
        );
        assert_eq!(never(30), None);
        // A reused process ID: another start time names no group.
        assert!(super::never(&procs, (30, 1), 20).is_some());
    }
}
