//! The in-use checks: whether anything on the machine uses an item now, judged from the machine
//! rather than any app's records, as the owner's past cleanup sessions did. A scan reads the
//! process table and Docker once (`Machine`) and runs each item's kind's checks against them; git
//! runs per checkout. A check that can't read what it needs, such as git failing, counts the item
//! as in use, so a failure never makes something look deletable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::disk::{Disk, Docker, Holder, Holders, How};
use crate::keep::Keep;
use crate::kinds::{Kind, Tool};
use crate::page_types::{CheckResult, Item, Verdict, WrittenRecently};

#[derive(Clone, Copy)]
pub enum Check {
    /// A process works in the item or holds a file in it.
    Processes,
    /// A process works in the item's project, the checkout holding it or else the folder holding
    /// it, such as cargo in the project above `target/` or a dev server beside `node_modules`.
    ProjectProcesses,
    /// Something in it was written within the recent-write window (a setting, 24 h by default).
    RecentWrites,
    /// Something in it was written in the last this many days: transcripts are offered only once
    /// they're this old.
    OlderThan(u32),
    /// The checkout holds uncommitted files, commits on no remote, or commits no branch holds.
    UnsavedGit,
    /// The tool that owns it holds its lock or is running.
    ToolLock(&'static Tool),
    /// A Docker container uses it: mounts the folder or volume, was made from the image, or a
    /// build uses the build cache.
    ContainerUses,
}

/// The recent-write check's name in `CheckResult::check`.
pub const RECENT_WRITES: &str = "recent_writes";

/// The name in `CheckResult::check` of what a clean would refuse of an item or a part whatever
/// uses it, such as a protected place or, for a part, a checkout in it (`scan.rs`).
pub const UNOFFERED: &str = "unoffered";

/// What the checks read from the machine, once per scan.
pub struct Machine<'a> {
    pub disk: &'a dyn Disk,
    /// The processes, or why they couldn't be read, when every check that needs them fails closed.
    pub holders: Result<Holders, String>,
    /// Docker, None when it isn't installed or running, or why it didn't answer.
    pub docker: Result<Option<Docker>, String>,
    /// Seconds since 1970.
    pub now: i64,
    /// The recent-write window, in hours.
    pub recent_hours: u32,
}

/// What a check looks at.
pub enum Target {
    Path {
        path: PathBuf,
        /// The checkout holding it, else the folder holding it (`kinds::Found::project`).
        project: PathBuf,
        main_checkout: bool,
    },
    Volume(String),
    Image {
        containers: u32,
    },
    BuildCache {
        in_use: bool,
    },
}

/// Runs `kind`'s checks on `target`, last written at `modified` (seconds since 1970). For a kind a
/// command makes again, a recent write says what cleaning it now costs, as such an item is then
/// Check first (`judge`), not In use.
pub fn run(kind: &Kind, target: &Target, modified: i64, machine: &Machine) -> Vec<CheckResult> {
    let rebuilt = kind.if_unused == Verdict::CanBeDeleted;
    let builds = kind
        .checks
        .iter()
        .any(|check| matches!(check, Check::ProjectProcesses));
    kind.checks
        .iter()
        .map(|check| {
            let mut result = one(*check, target, modified, machine);
            if rebuilt && result.in_use && result.check == RECENT_WRITES {
                result.says = recent_cost(machine.now - modified, builds);
            }
            result
        })
        .collect()
}

/// What a recent write `age` seconds ago says of an item a command makes again, which a clean
/// Matt confirms may still take: such as `written 12 h ago — something may still be building
/// here; cleaning means the next build starts from scratch`; `builds` for build output.
fn recent_cost(age: i64, builds: bool) -> String {
    if builds {
        format!(
            "written {} ago — something may still be building here; cleaning means the next \
             build starts from scratch",
            ago(age)
        )
    } else {
        format!(
            "written {} ago — something may still be using it; cleaning means its tool makes \
             it again from scratch",
            ago(age)
        )
    }
}

/// The verdict for an item: Kept when the Keep list names it, else In use when a check found it
/// in use, else the kind's verdict for an unused item. But for a kind a command makes again
/// (`if_unused` Can be deleted), a recent write alone, with no process, lock, or container, makes
/// it Check first: offered to a clean Matt confirms, never to the agent's own; a kind holding
/// work stays In use.
pub fn judge(if_unused: &Verdict, checks: &[CheckResult], kept: Option<&str>) -> Verdict {
    if let Some(why) = kept {
        return Verdict::Kept { why: why.into() };
    }
    let using: Vec<&CheckResult> = checks.iter().filter(|check| check.in_use).collect();
    if using.is_empty() {
        if_unused.clone()
    } else if *if_unused == Verdict::CanBeDeleted
        && using.iter().all(|check| check.check == RECENT_WRITES)
    {
        Verdict::CheckFirst
    } else {
        Verdict::InUse {
            reasons: using.iter().map(|check| check.says.clone()).collect(),
        }
    }
}

/// Judges `item` alone, as `judge` does, from its checks and the Keep list's reason, and marks it
/// written recently when the recent-write check, with a window of `recent_hours`, is the only check
/// that found it in use: In use, or Check first for a kind a command makes again.
pub fn judge_item(item: &mut Item, if_unused: &Verdict, kept: Option<&str>, recent_hours: u32) {
    item.verdict = judge(if_unused, &item.checks, kept);
    item.written_recently =
        written_recently(&item.verdict, &item.checks, item.modified, recent_hours);
}

/// When an In use or Check first verdict from `checks` will no longer hold, if the recent-write
/// check is the only one that found it in use: its last write, `modified`, plus the window of
/// `recent_hours`.
fn written_recently(
    verdict: &Verdict,
    checks: &[CheckResult],
    modified: i64,
    recent_hours: u32,
) -> Option<WrittenRecently> {
    let mut using = checks.iter().filter(|check| check.in_use).peekable();
    let only_recent = using.peek().is_some() && using.all(|check| check.check == RECENT_WRITES);
    (matches!(verdict, Verdict::InUse { .. } | Verdict::CheckFirst) && only_recent).then(|| {
        WrittenRecently {
            offered_from: modified + i64::from(recent_hours) * 3600,
            hours: recent_hours,
        }
    })
}

/// Judges each of `item`'s parts (`Kind::parts`) as `judge_item` judges an item, with the Keep
/// list `keep`, then makes the item no safer than each part directly in it, as `judge_nested`
/// makes an item no safer than one inside it, so its reasons say where, such as `holds debug,
/// which is in use: written 11 h ago`. Only what uses a part passes up: what a clean refuses of
/// the part alone (`UNOFFERED`), such as a checkout in it, which only the whole item takes, says
/// nothing of the item, whose own checks and `judge_nested` judge it. A part's own checks already
/// cover the parts inside it, so a part's reasons don't repeat theirs. Runs after `judge_item`
/// judged the item, and before `judge_nested`.
pub fn judge_parts(item: &mut Item, if_unused: &Verdict, keep: &Keep, recent_hours: u32) {
    for part in &mut item.parts {
        let kept = keep.why(&format!("{}/{}", item.id, part.path));
        part.verdict = judge(if_unused, &part.in_use, kept);
        part.written_recently =
            written_recently(&part.verdict, &part.in_use, part.modified, recent_hours);
    }
    let Item {
        parts,
        verdict,
        written_recently: recently,
        ..
    } = item;
    for part in parts.iter().filter(|part| !part.path.contains('/')) {
        let using: Vec<CheckResult> = (part.in_use.iter())
            .filter(|check| check.check != UNOFFERED)
            .cloned()
            .collect();
        let used = judge(if_unused, &using, None);
        let recent = written_recently(&used, &using, part.modified, recent_hours);
        hold((verdict, recently), &part.path, (&used, recent), false);
    }
}

/// Makes each item no safer than anything inside it, once `judge_item` has judged each alone. An
/// item holding one In use is In use too, and written recently only when both are, and one holding a Kept item is Kept, each with a reason
/// naming the item inside, such as `holds .worktrees/b, which is in use: holds 2 commits on no
/// remote`; one that would be Can be deleted holding one to Check first is Check first, but for a
/// checkout in a kind that owns its checkouts (`Kind::owns_checkouts`), such as Whooper's clones in
/// its cache, which passes up only being in use or kept. Items are taken deepest first, so a
/// verdict passes up through every item holding it. Docker's items hold no path and nest in
/// nothing.
pub fn judge_nested(items: &mut [Item]) {
    let by_path: HashMap<PathBuf, usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.id.starts_with('/'))
        .map(|(at, item)| (PathBuf::from(&item.id), at))
        .collect();
    let mut deepest_first: Vec<(&PathBuf, usize)> =
        by_path.iter().map(|(path, &at)| (path, at)).collect();
    deepest_first.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, inner) in deepest_first {
        let Some((outer_path, outer)) = path
            .ancestors()
            .skip(1)
            .find_map(|folder| by_path.get_key_value(folder))
        else {
            continue;
        };
        let name = path
            .strip_prefix(outer_path)
            .expect("an ancestor holds the path")
            .display()
            .to_string();
        let owned = owned(&items[*outer], &items[inner]);
        let inner = (
            items[inner].verdict.clone(),
            items[inner].written_recently.clone(),
        );
        let outer = &mut items[*outer];
        hold(
            (&mut outer.verdict, &mut outer.written_recently),
            &name,
            (&inner.0, inner.1),
            owned,
        );
    }
}

/// Makes `outer`, a verdict and when it's no longer written recently, no safer than `inner`, what's
/// at `name` inside it, as `judge_nested` says; `owned` when the outer kind owns the inner
/// checkout, which then passes up only being in use or kept.
fn hold(
    outer: (&mut Verdict, &mut Option<WrittenRecently>),
    name: &str,
    inner: (&Verdict, Option<WrittenRecently>),
    owned: bool,
) {
    let (verdict, recent) = outer;
    let (inner, inner_recent) = inner;
    let held = match inner {
        Verdict::InUse { reasons } => Some(Verdict::InUse {
            reasons: vec![format!(
                "holds {name}, which is in use: {}",
                reasons.join("; ")
            )],
        }),
        Verdict::Kept { why } => Some(Verdict::Kept {
            why: format!("holds {name}, which is kept: {why}"),
        }),
        Verdict::CheckFirst if owned => None,
        Verdict::CheckFirst => Some(Verdict::CheckFirst),
        Verdict::CanBeDeleted => None,
    };
    match (verdict, held) {
        (Verdict::InUse { reasons }, Some(Verdict::InUse { reasons: more })) => {
            reasons.extend(more);
            *recent = match (recent.take(), inner_recent) {
                (Some(own), Some(inside)) => Some(WrittenRecently {
                    offered_from: own.offered_from.max(inside.offered_from),
                    ..own
                }),
                _ => None,
            };
        }
        (Verdict::InUse { reasons }, Some(Verdict::Kept { why })) => {
            reasons.push(why);
            *recent = None;
        }
        (
            verdict @ (Verdict::CanBeDeleted | Verdict::CheckFirst),
            Some(held @ (Verdict::InUse { .. } | Verdict::Kept { .. })),
        ) => {
            *recent = inner_recent.filter(|_| matches!(held, Verdict::InUse { .. }));
            *verdict = held;
        }
        (verdict @ Verdict::CanBeDeleted, Some(Verdict::CheckFirst)) => {
            *verdict = Verdict::CheckFirst;
            *recent = inner_recent;
        }
        // Check first both ways: written recently only when both are, so it is Check first
        // only for a recent write.
        (Verdict::CheckFirst, Some(Verdict::CheckFirst)) => {
            *recent = match (recent.take(), inner_recent) {
                (Some(own), Some(inside)) => Some(WrittenRecently {
                    offered_from: own.offered_from.max(inside.offered_from),
                    ..own
                }),
                _ => None,
            };
        }
        _ => {}
    }
}

/// Whether `inner` is a checkout that `outer`'s kind owns, as its tool clones it again.
fn owned(outer: &Item, inner: &Item) -> bool {
    let kind = |item: &Item| crate::kinds::by_id(&item.kind);
    kind(outer).is_some_and(|kind| kind.owns_checkouts)
        && kind(inner).is_some_and(|kind| kind.is_checkout())
}

fn result(check: &str, in_use: bool, says: String) -> CheckResult {
    CheckResult {
        check: check.into(),
        in_use,
        says,
    }
}

fn one(check: Check, target: &Target, modified: i64, machine: &Machine) -> CheckResult {
    match check {
        Check::Processes => {
            let Target::Path { path, .. } = target else {
                return result("processes", false, "no process can hold it".into());
            };
            let found = (machine.holders.as_ref().map_err(Clone::clone))
                .and_then(|holders| holders.of(path));
            match found {
                Ok(found) if found.is_empty() => result(
                    "processes",
                    false,
                    "no process works in it or holds a file in it".into(),
                ),
                Ok(found) => result("processes", true, describe(&found, path, "it")),
                Err(error) => result(
                    "processes",
                    true,
                    format!("can't read the processes: {error}"),
                ),
            }
        }
        Check::ProjectProcesses => {
            let Target::Path { path, project, .. } = target else {
                return result(
                    "project_processes",
                    false,
                    "it has no project folder".into(),
                );
            };
            let found = (machine.holders.as_ref().map_err(Clone::clone))
                .and_then(|holders| in_project(holders, path, project));
            match found {
                Ok(found) => {
                    if found.is_empty() {
                        result(
                            "project_processes",
                            false,
                            format!("no process works in its project, {}", project.display()),
                        )
                    } else {
                        result(
                            "project_processes",
                            true,
                            describe(&found, project, "its project"),
                        )
                    }
                }
                Err(error) => result(
                    "project_processes",
                    true,
                    format!("can't read the processes: {error}"),
                ),
            }
        }
        Check::RecentWrites => {
            let window = i64::from(machine.recent_hours) * 3600;
            let age = machine.now - modified;
            if modified > 0 && age < window {
                result(
                    RECENT_WRITES,
                    true,
                    format!(
                        "written {} ago; wait until it's {} old, or lower the Written recently setting",
                        ago(age),
                        hours(machine.recent_hours)
                    ),
                )
            } else if modified > 0 {
                result(
                    RECENT_WRITES,
                    false,
                    format!("last written {} ago", ago(age)),
                )
            } else {
                result(RECENT_WRITES, false, "no write time recorded".into())
            }
        }
        Check::OlderThan(days) => {
            let age = machine.now - modified;
            if age < i64::from(days) * 86_400 {
                result(
                    "older_than",
                    true,
                    format!(
                        "written {} ago; offered once nothing in it is {days} days new",
                        ago(age)
                    ),
                )
            } else {
                result(
                    "older_than",
                    false,
                    format!("last written {} ago", ago(age)),
                )
            }
        }
        Check::UnsavedGit => {
            let Target::Path {
                path,
                main_checkout,
                ..
            } = target
            else {
                return result("unsaved_git", false, "not a checkout".into());
            };
            match machine.disk.git(path, *main_checkout) {
                Ok(state) => {
                    let mut found = Vec::new();
                    if state.uncommitted > 0 {
                        found.push(count(
                            state.uncommitted,
                            "uncommitted file",
                            "uncommitted files",
                        ));
                    }
                    if state.unheld > 0 {
                        found.push(count(
                            state.unheld,
                            "commit no branch holds",
                            "commits no branch holds",
                        ));
                    } else if state.unpushed > 0 {
                        found.push(count(
                            state.unpushed,
                            "commit on no remote",
                            "commits on no remote",
                        ));
                    }
                    if found.is_empty() {
                        result(
                            "unsaved_git",
                            false,
                            "every commit is on a remote and nothing is uncommitted".into(),
                        )
                    } else {
                        result(
                            "unsaved_git",
                            true,
                            format!("holds {}", found.join(" and ")),
                        )
                    }
                }
                Err(error) => result(
                    "unsaved_git",
                    true,
                    format!("can't read its git state: {error}"),
                ),
            }
        }
        Check::ToolLock(tool) => tool_lock(tool, target, machine),
        Check::ContainerUses => containers(target, machine),
    }
}

/// The processes working in `project` but not in `path`, the item, whose own are the Processes
/// check's.
fn in_project(holders: &Holders, path: &Path, project: &Path) -> crate::Result<Vec<Holder>> {
    Ok(holders
        .working_in(project)?
        .into_iter()
        .filter(|holder| !matches!(&holder.how, How::WorksIn(cwd) if cwd.starts_with(path)))
        .collect())
}

/// The processes `kind`'s checks find using `target` now, each once: one working in it or holding
/// a file in it, one working in its project, and its tool, holding its lock or running. What the
/// agent's `holders` tool names, so it can stop the leftovers among them.
pub fn holding(kind: &Kind, target: &Target, holders: &Holders) -> crate::Result<Vec<Holder>> {
    let Target::Path { path, project, .. } = target else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for check in kind.checks {
        match check {
            Check::Processes => found.extend(holders.of(path)?),
            Check::ProjectProcesses => found.extend(in_project(holders, path, project)?),
            Check::ToolLock(tool) => {
                if let Some(lock) = tool.lock {
                    found.extend(holders.of(&path.join(lock))?);
                }
                found.extend(
                    tool.programs
                        .iter()
                        .flat_map(|program| holders.named(program)),
                );
            }
            _ => {}
        }
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|holder| seen.insert(holder.pid));
    Ok(found)
}

fn tool_lock(tool: &Tool, target: &Target, machine: &Machine) -> CheckResult {
    let holders = match &machine.holders {
        Ok(holders) => holders,
        Err(error) => return result("tool", true, format!("can't read the processes: {error}")),
    };
    if let (Some(lock), Target::Path { path, .. }) = (tool.lock, target) {
        let file = path.join(lock);
        let found = match holders.of(&file) {
            Ok(found) => found,
            Err(error) => {
                return result(
                    "tool",
                    true,
                    format!("can't read what holds {}'s lock: {error}", tool.name),
                );
            }
        };
        if let Some(holder) = found.first() {
            return result(
                "tool",
                true,
                format!(
                    "{} (process {}) holds {}'s lock, {lock}",
                    holder.name, holder.pid, tool.name
                ),
            );
        }
    }
    let running: Vec<Holder> = tool
        .programs
        .iter()
        .flat_map(|program| holders.named(program))
        .collect();
    match running.first() {
        Some(holder) => result(
            "tool",
            true,
            format!(
                "{} is running ({}, process {})",
                tool.name, holder.name, holder.pid
            ),
        ),
        None if tool.lock.is_some() => result(
            "tool",
            false,
            format!("no process holds {}'s lock", tool.name),
        ),
        None => result("tool", false, format!("{} isn't running", tool.name)),
    }
}

fn containers(target: &Target, machine: &Machine) -> CheckResult {
    let docker = match &machine.docker {
        Ok(Some(docker)) => docker,
        Ok(None) => return result("containers", false, "Docker isn't running".into()),
        // Its daemon answered, so containers may run, but Trubbish couldn't read them.
        Err(error) => return result("containers", true, format!("can't ask Docker: {error}")),
    };
    let state = |running: bool| if running { "running" } else { "stopped" };
    match target {
        Target::Path { path, .. } => {
            // Only a running container uses a folder; a stopped one's mounts say nothing. A
            // container's processes run in Docker's VM on a Mac, where the process checks can't
            // see them, so a mount of anything holding the item, its project included, counts as
            // using it, such as `~/repos/app` mounted for its `node_modules`.
            let using: Vec<String> = docker
                .containers
                .iter()
                .filter(|container| container.running)
                .flat_map(|container| {
                    container.mounts.iter().filter_map(|mount| {
                        let mount = Path::new(mount);
                        if mount.starts_with(path) {
                            Some(format!(
                                "container {} (running) mounts a folder in it",
                                container.name
                            ))
                        } else if path.starts_with(mount) {
                            Some(format!(
                                "container {} (running) mounts {}, which holds it",
                                container.name,
                                mount.display()
                            ))
                        } else {
                            None
                        }
                    })
                })
                .collect();
            match using.first() {
                Some(first) => result("containers", true, first.clone()),
                None => result("containers", false, "no running container mounts it".into()),
            }
        }
        Target::Volume(name) => {
            let using: Vec<String> = docker
                .containers
                .iter()
                .filter(|container| container.mounts.iter().any(|mount| mount == name))
                .map(|container| format!("{} ({})", container.name, state(container.running)))
                .collect();
            if using.is_empty() {
                result("containers", false, "no container uses it".into())
            } else {
                result(
                    "containers",
                    true,
                    format!("container {} uses it", using.join(", ")),
                )
            }
        }
        Target::Image { containers } => {
            if *containers > 0 {
                result(
                    "containers",
                    true,
                    count(
                        *containers,
                        "container was made from it",
                        "containers were made from it",
                    ),
                )
            } else {
                result("containers", false, "no container was made from it".into())
            }
        }
        Target::BuildCache { in_use } => {
            if *in_use {
                result("containers", true, "a build uses it now".into())
            } else {
                result("containers", false, "no build uses it now".into())
            }
        }
    }
}

/// Such as `cargo (process 4120) works in it` or `uv (process 7) holds .lock`, with up to three
/// processes and how many more; paths are shown from `base`, which is `whole`, such as `it`.
fn describe(holders: &[Holder], base: &Path, whole: &str) -> String {
    let shown = |path: &PathBuf| match path.strip_prefix(base) {
        Ok(rest) if rest.as_os_str().is_empty() => whole.to_string(),
        Ok(rest) if whole == "it" => rest.display().to_string(),
        Ok(rest) => format!("{} in {whole}", rest.display()),
        Err(_) => path.display().to_string(),
    };
    let mut parts: Vec<String> = holders
        .iter()
        .take(3)
        .map(|holder| {
            let how = match &holder.how {
                How::WorksIn(cwd) => format!("works in {}", shown(cwd)),
                How::Holds(file) => format!("holds {}", shown(file)),
                How::Runs => "runs".to_string(),
            };
            format!("{} (process {}) {how}", holder.name, holder.pid)
        })
        .collect();
    if holders.len() > 3 {
        parts.push(format!("{} more", holders.len() - 3));
    }
    parts.join("; ")
}

fn count(number: u32, one: &str, many: &str) -> String {
    if number == 1 {
        format!("1 {one}")
    } else {
        format!("{number} {many}")
    }
}

/// Such as `40 min`, `3 h`, or `5 days`.
fn ago(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else if seconds < 2 * 86_400 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{} days", seconds / 86_400)
    }
}

fn hours(hours: u32) -> String {
    if hours.is_multiple_of(24) && hours >= 48 {
        format!("{} days", hours / 24)
    } else {
        format!("{hours} h")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::disk::Fake;
    use crate::kinds::by_id;

    const NOW: i64 = 1_800_000_000;

    /// A fake machine: `processes`, `git`, and `docker` as `Fake` reads them.
    fn fake(
        processes: serde_json::Value,
        git: serde_json::Value,
        docker: serde_json::Value,
    ) -> Fake {
        Fake::from_json(
            &json!({"entries": [], "processes": processes, "git": git, "docker": docker})
                .to_string(),
        )
        .unwrap()
    }

    fn machine(disk: &Fake) -> Machine<'_> {
        Machine {
            disk,
            holders: disk.holders(),
            docker: disk.docker(),
            now: NOW,
            recent_hours: 24,
        }
    }

    fn path(path: &str) -> Target {
        let path = PathBuf::from(path);
        Target::Path {
            project: path.parent().unwrap().to_owned(),
            path,
            main_checkout: false,
        }
    }

    fn check(check: Check, target: &Target, modified: i64, disk: &Fake) -> (bool, String) {
        let result = one(check, target, modified, &machine(disk));
        (result.in_use, result.says)
    }

    #[test]
    fn processes_finds_one_working_in_the_item_or_holding_a_file_in_it() {
        let disk = fake(
            json!([
                {"pid": 7, "name": "cargo", "cwd": "/home/app", "files": ["/home/app/target/debug/.cargo-lock"]},
                {"pid": 8, "name": "zsh", "cwd": "/home/app/target/debug"},
                {"pid": 9, "name": "vim", "cwd": "/home/other", "files": ["/home/app-old/x"]}
            ]),
            json!({}),
            json!(null),
        );
        assert_eq!(
            check(Check::Processes, &path("/home/app/target"), 0, &disk),
            (
                true,
                "cargo (process 7) holds debug/.cargo-lock; zsh (process 8) works in debug".into()
            )
        );
        // /home/app-old isn't beneath /home/app.
        assert_eq!(
            check(Check::Processes, &path("/home/app"), 0, &disk).1,
            "cargo (process 7) works in it; zsh (process 8) works in target/debug"
        );
        assert!(!check(Check::Processes, &path("/home/elsewhere"), 0, &disk).0);
    }

    #[test]
    fn project_processes_finds_one_working_beside_the_item() {
        let disk = fake(
            json!([{"pid": 7, "name": "node", "cwd": "/home/app/src"}]),
            json!({}),
            json!(null),
        );
        assert_eq!(
            check(
                Check::ProjectProcesses,
                &path("/home/app/node_modules"),
                0,
                &disk
            ),
            (true, "node (process 7) works in src in its project".into())
        );
        assert!(
            !check(
                Check::ProjectProcesses,
                &path("/home/lib/node_modules"),
                0,
                &disk
            )
            .0
        );
    }

    #[test]
    fn recent_writes_follow_the_window_and_older_than_its_days() {
        let disk = fake(json!([]), json!({}), json!(null));
        assert_eq!(
            check(Check::RecentWrites, &path("/a"), NOW - 3 * 3600, &disk),
            (
                true,
                "written 3 h ago; wait until it's 24 h old, or lower the Written recently setting"
                    .into()
            )
        );
        assert_eq!(
            check(Check::RecentWrites, &path("/a"), NOW - 5 * 86_400, &disk),
            (false, "last written 5 days ago".into())
        );
        let mut week = machine(&disk);
        week.recent_hours = 168;
        assert!(one(Check::RecentWrites, &path("/a"), NOW - 5 * 86_400, &week).in_use);
        assert!(check(Check::OlderThan(30), &path("/a"), NOW - 10 * 86_400, &disk).0);
        assert!(!check(Check::OlderThan(30), &path("/a"), NOW - 40 * 86_400, &disk).0);
    }

    #[test]
    fn unsaved_git_names_what_deleting_would_lose_and_fails_closed() {
        let disk = fake(
            json!([]),
            json!({
                "/r/clean": {},
                "/r/dirty": {"uncommitted": 38},
                "/r/ahead": {"unpushed": 28},
                "/r/detached": {"unpushed": 3, "unheld": 2}
            }),
            json!(null),
        );
        assert!(!check(Check::UnsavedGit, &path("/r/clean"), 0, &disk).0);
        assert_eq!(
            check(Check::UnsavedGit, &path("/r/dirty"), 0, &disk).1,
            "holds 38 uncommitted files"
        );
        assert_eq!(
            check(Check::UnsavedGit, &path("/r/ahead"), 0, &disk).1,
            "holds 28 commits on no remote"
        );
        assert_eq!(
            check(Check::UnsavedGit, &path("/r/detached"), 0, &disk).1,
            "holds 2 commits no branch holds"
        );
        let (in_use, says) = check(Check::UnsavedGit, &path("/r/gone"), 0, &disk);
        assert!(
            in_use && says.starts_with("can't read its git state"),
            "{says}"
        );
    }

    #[test]
    fn tool_lock_finds_a_held_lock_or_a_running_program() {
        let disk = fake(
            json!([
                {"pid": 52, "name": "uv", "cwd": "/home/research", "files": ["/home/.cache/uv/.lock"]},
                {"pid": 60, "name": "whooper"}
            ]),
            json!({}),
            json!(null),
        );
        let uv = &by_id("uv-cache").unwrap().checks[0];
        assert_eq!(
            check(*uv, &path("/home/.cache/uv"), 0, &disk),
            (true, "uv (process 52) holds uv's lock, .lock".into())
        );
        let whooper = &by_id("whooper-cache").unwrap().checks[0];
        assert_eq!(
            check(*whooper, &path("/home/.cache/whooper/checkouts"), 0, &disk),
            (true, "Whooper is running (whooper, process 60)".into())
        );
        let idle = fake(json!([]), json!({}), json!(null));
        assert_eq!(
            check(*uv, &path("/home/.cache/uv"), 0, &idle),
            (false, "no process holds uv's lock".into())
        );
    }

    #[test]
    fn container_uses_finds_mounts_volumes_images_and_builds() {
        let disk = fake(
            json!([]),
            json!({}),
            json!({"containers": [
                {"name": "db-1", "running": true, "mounts": ["app_db", "/tmp/wt/init.sql"]},
                {"name": "old", "running": false, "mounts": ["/tmp/other/x"]},
                {"name": "dev", "running": true, "mounts": ["/tmp/app"]}
            ]}),
        );
        assert_eq!(
            check(
                Check::ContainerUses,
                &Target::Volume("app_db".into()),
                0,
                &disk
            ),
            (true, "container db-1 (running) uses it".into())
        );
        assert!(
            !check(
                Check::ContainerUses,
                &Target::Volume("0123".into()),
                0,
                &disk
            )
            .0
        );
        assert_eq!(
            check(Check::ContainerUses, &path("/tmp/wt"), 0, &disk),
            (
                true,
                "container db-1 (running) mounts a folder in it".into()
            )
        );
        // A mount that holds the item, as a project mounted for its build output.
        assert_eq!(
            check(
                Check::ContainerUses,
                &path("/tmp/app/node_modules"),
                0,
                &disk
            ),
            (
                true,
                "container dev (running) mounts /tmp/app, which holds it".into()
            )
        );
        assert!(
            !check(
                Check::ContainerUses,
                &path("/tmp/application/target"),
                0,
                &disk
            )
            .0,
            "a name that starts like the mount's isn't in it"
        );
        assert!(
            !check(Check::ContainerUses, &path("/tmp/other"), 0, &disk).0,
            "stopped"
        );
        assert!(
            check(
                Check::ContainerUses,
                &Target::Image { containers: 2 },
                0,
                &disk
            )
            .0
        );
        assert!(
            !check(
                Check::ContainerUses,
                &Target::BuildCache { in_use: false },
                0,
                &disk
            )
            .0
        );
        let none = fake(json!([]), json!({}), json!(null));
        assert_eq!(
            check(Check::ContainerUses, &path("/a"), 0, &none),
            (false, "Docker isn't running".into())
        );
    }

    fn item(id: &str, verdict: Verdict) -> Item {
        Item {
            id: id.into(),
            name: id.into(),
            kind: "git-clone".into(),
            label: String::new(),
            private: 1,
            blocks: 1,
            modified: 0,
            temporary: false,
            why: String::new(),
            verdict,
            written_recently: None,
            checks: Vec::new(),
            change: None,
            parts: Vec::new(),
            old_files: None,
        }
    }

    fn in_use(reason: &str) -> Verdict {
        Verdict::InUse {
            reasons: vec![reason.into()],
        }
    }

    /// Each outer item ends no safer than what it holds, through every level.
    #[test]
    fn an_item_is_no_safer_than_anything_inside_it() {
        let mut items = vec![
            // A clone that holds a worktree that holds build output cargo works in.
            item("/r/main", Verdict::CheckFirst),
            item("/r/main/.worktrees/b", Verdict::CheckFirst),
            item(
                "/r/main/.worktrees/b/target",
                in_use("cargo (process 7) works in it"),
            ),
            // In use already: the inner reason joins its own.
            item("/r/busy", in_use("holds 1 uncommitted file")),
            item(
                "/r/busy/node_modules",
                in_use("node (process 9) works in it"),
            ),
            // Kept inside.
            item("/r/kept", Verdict::CheckFirst),
            item(
                "/r/kept/.worktrees/k",
                Verdict::Kept {
                    why: "a review runs here".into(),
                },
            ),
            // Can be deleted holding Check first.
            item("/r/cache", Verdict::CanBeDeleted),
            item("/r/cache/clone", Verdict::CheckFirst),
            // A name that starts like another's path isn't inside it.
            item("/r/main-old", Verdict::CanBeDeleted),
            item("docker:volume:main", Verdict::CanBeDeleted),
        ];
        judge_nested(&mut items);
        let verdicts: Vec<(&str, &Verdict)> = items
            .iter()
            .map(|item| (item.id.as_str(), &item.verdict))
            .collect();
        assert_eq!(
            verdicts,
            [
                (
                    "/r/main",
                    &in_use(
                        "holds .worktrees/b, which is in use: holds target, which is in use: cargo (process 7) works in it"
                    )
                ),
                (
                    "/r/main/.worktrees/b",
                    &in_use("holds target, which is in use: cargo (process 7) works in it")
                ),
                (
                    "/r/main/.worktrees/b/target",
                    &in_use("cargo (process 7) works in it")
                ),
                (
                    "/r/busy",
                    &Verdict::InUse {
                        reasons: vec![
                            "holds 1 uncommitted file".into(),
                            "holds node_modules, which is in use: node (process 9) works in it"
                                .into()
                        ]
                    }
                ),
                (
                    "/r/busy/node_modules",
                    &in_use("node (process 9) works in it")
                ),
                (
                    "/r/kept",
                    &Verdict::Kept {
                        why: "holds .worktrees/k, which is kept: a review runs here".into()
                    }
                ),
                (
                    "/r/kept/.worktrees/k",
                    &Verdict::Kept {
                        why: "a review runs here".into()
                    }
                ),
                ("/r/cache", &Verdict::CheckFirst),
                ("/r/cache/clone", &Verdict::CheckFirst),
                ("/r/main-old", &Verdict::CanBeDeleted),
                ("docker:volume:main", &Verdict::CanBeDeleted),
            ]
        );
    }

    #[test]
    fn judge_keeps_what_the_keep_list_names_then_what_a_check_finds_in_use() {
        let in_use = result("processes", true, "cargo (process 7) works in it".into());
        let unused = result("recent_writes", false, "last written 5 days ago".into());
        assert_eq!(
            judge(
                &Verdict::CanBeDeleted,
                &[unused.clone(), in_use.clone()],
                None
            ),
            Verdict::InUse {
                reasons: vec!["cargo (process 7) works in it".into()]
            }
        );
        assert_eq!(
            judge(&Verdict::CheckFirst, std::slice::from_ref(&unused), None),
            Verdict::CheckFirst
        );
        assert_eq!(
            judge(
                &Verdict::CanBeDeleted,
                &[unused],
                Some("another agent reviews here")
            ),
            Verdict::Kept {
                why: "another agent reviews here".into()
            }
        );
    }

    /// A recent write alone makes what a command makes again Check first, written recently, so a
    /// clean Matt confirms may take it; anything else using it keeps it In use, and a kind holding
    /// work, such as a worktree, stays In use for a recent write.
    #[test]
    fn a_recent_write_alone_makes_rebuildable_output_check_first_and_work_in_use() {
        let recent = result(RECENT_WRITES, true, "written 1 h ago".into());
        let busy = result(
            "project_processes",
            true,
            "cargo (process 7) works in its project".into(),
        );
        let judged = |if_unused: &Verdict, checks: Vec<CheckResult>| {
            let mut item = item("/r/x", Verdict::CanBeDeleted);
            item.modified = NOW - 3600;
            item.checks = checks;
            judge_item(&mut item, if_unused, None, 24);
            item
        };
        let target = judged(&Verdict::CanBeDeleted, vec![recent.clone()]);
        assert_eq!(target.verdict, Verdict::CheckFirst);
        assert_eq!(
            target.written_recently.map(|recent| recent.offered_from),
            Some(NOW + 23 * 3600)
        );
        let building = judged(&Verdict::CanBeDeleted, vec![recent.clone(), busy]);
        assert!(matches!(building.verdict, Verdict::InUse { .. }));
        assert_eq!(building.written_recently, None);
        let worktree = judged(&Verdict::CheckFirst, vec![recent]);
        assert_eq!(
            worktree.verdict,
            Verdict::InUse {
                reasons: vec!["written 1 h ago".into()]
            }
        );
        assert!(worktree.written_recently.is_some());
        // Unused, nothing is written recently.
        assert_eq!(
            judged(&Verdict::CanBeDeleted, vec![]).written_recently,
            None
        );
    }

    /// Written recently only when a recent write is all that keeps it, and the one inside it, from
    /// being offered: offered once the later of the two is old enough.
    #[test]
    fn written_recently_is_only_a_recent_write_and_passes_up_with_its_latest_time() {
        let recent = |hours: i64| {
            result(
                RECENT_WRITES,
                true,
                format!("written {hours} h ago; wait until it's 24 h old"),
            )
        };
        let busy = result("processes", true, "cargo (process 7) works in it".into());
        let judged = |id: &str, modified: i64, checks: Vec<CheckResult>| {
            let mut item = item(id, Verdict::CheckFirst);
            item.modified = modified;
            item.checks = checks;
            judge_item(&mut item, &Verdict::CheckFirst, None, 24);
            item
        };
        let mut items = vec![
            judged("/r/wt", NOW - 10 * 3600, vec![recent(10)]),
            judged("/r/wt/target", NOW - 2 * 3600, vec![recent(2)]),
            judged("/r/busy", NOW - 10 * 3600, vec![recent(10), busy.clone()]),
            judged("/r/held", NOW - 30 * 3600, vec![]),
            judged("/r/held/target", NOW - 30 * 3600, vec![busy]),
        ];
        assert_eq!(items[2].written_recently, None);
        assert_eq!(items[3].written_recently, None);
        judge_nested(&mut items);
        let offered = |at: usize| {
            items[at]
                .written_recently
                .as_ref()
                .map(|recent| (recent.offered_from, recent.hours))
        };
        assert_eq!(offered(0), Some((NOW + 22 * 3600, 24)));
        assert_eq!(offered(1), Some((NOW + 22 * 3600, 24)));
        assert_eq!(offered(2), None);
        assert!(matches!(items[3].verdict, Verdict::InUse { .. }));
        assert_eq!(offered(3), None);
    }
}
