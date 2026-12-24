//! Each group's verdict, in plain words:
//!
//! - **Can be stopped**, leftovers: a build or server left behind (Trubbish saw what started it,
//!   then saw launchd take its first process when that ended) that used under 1% CPU for 10
//!   minutes; a build from an agent session whose agent no longer runs; a server whose parent
//!   lives idle for more than an hour; and a build, server, or other process of the user's that
//!   launchd holds, whether or not Trubbish saw it reparented, seen so 10 minutes either with its
//!   working folder deleted, at any CPU (Matt, 2026-12-23: whatever it builds or serves is for
//!   nothing once its folder is gone), such as a watcher left at a full core in a deleted
//!   worktree, or with only its script's folder missing, under 10% CPU, such as a test's stand-in
//!   script looping on `sleep` after its test and temporary folder ended. A script's path is the
//!   one it started with, so a folder renamed since reads as missing too: a busy one is Check
//!   first. The agent's `memory_stop` stops these itself.
//! - **Check first**: apps, agent sessions, builds using CPU, what launchd started (a login
//!   item: Trubbish never saw another parent) whose folder still exists, a build an agent backgrounded while that agent
//!   runs, Docker's VM, anything else of the user's. Only a `memory-stop` Matt confirms stops one.
//! - **Never**: the system's and other users' processes, Prompting Time, Trubbish, the chat's own
//!   agent session, and anything Prompting Time or Trubbish started.

use std::collections::HashMap;

use super::groups::{self, Group};
use super::{Origin, Proc, duration_words};
use crate::page_types::{MemoryKind, MemoryVerdict, StopHow, StopVerdict};

/// How long a left-behind build or server must use under 1% CPU, or a process whose working folder
/// was deleted, or its script's folder is missing, must be seen so, to be a leftover.
pub const LEFT_IDLE: i64 = 10 * 60;

/// `LEFT_IDLE`; a debug build takes it from `TRUBBISH_TEST_LEFT_IDLE_SECONDS` instead, so a
/// black-box test needn't wait 10 minutes.
fn left_idle() -> i64 {
    let from_test = cfg!(debug_assertions)
        .then(|| std::env::var("TRUBBISH_TEST_LEFT_IDLE_SECONDS").ok())
        .flatten()
        .and_then(|seconds| seconds.parse().ok());
    from_test.unwrap_or(LEFT_IDLE)
}
/// How long a server must use under 1% CPU to be a leftover, its parent alive or not.
pub const SERVER_IDLE: i64 = 60 * 60;
/// Under this much CPU, a group whose script's folder is missing, its working folder still there,
/// and whose starter exited is a leftover once seen that way `LEFT_IDLE`: a loop such as `while
/// sleep 1` uses a little, a real job more, and a job whose folder was only renamed reads so too.
pub const ABANDONED_BUSY_PERCENT: f64 = 10.0;
/// Under this much CPU, 100 a core, a group is idle.
pub const BUSY_PERCENT: f64 = 1.0;
/// At least this much CPU, 100 a core, in every sample makes a group busy (`MemoryGroup::busy_seconds`).
pub const FULL_CORE_PERCENT: f64 = 80.0;
/// How long a group must be busy before the warning and the page's notice name it.
pub const BUSY_WARN: i64 = 15 * 60;

/// What a verdict reads of a group.
pub struct Facts<'a> {
    pub kind: MemoryKind,
    /// Why it is never stopped, such as `Prompting Time started it`.
    pub protected: Option<String>,
    /// Trubbish saw its first process under another parent, then saw launchd take it: what
    /// started it ended, and, for an agent's, the agent no longer runs.
    pub left_behind: bool,
    /// launchd has been its first process's parent since Trubbish first saw it, such as a login
    /// item's: nothing that started it ended.
    pub from_launchd: bool,
    /// launchd holds its first process, and the folder it works in or its script's folder no
    /// longer exists (`Proc::cwd_deleted`, `Proc::script_folder_missing`): what started it ended,
    /// wherever it ran from, unless it was an agent that still runs.
    pub abandoned: bool,
    /// Abandoned with its working folder deleted, the strong evidence; otherwise only its
    /// script's folder is missing.
    pub cwd_deleted: bool,
    /// How long it has been abandoned in every sample, seconds.
    pub abandoned_seconds: i64,
    /// What its first process was started under while that lived.
    pub origin: Option<&'a Origin>,
    pub cpu_percent: f64,
    pub idle_seconds: i64,
}

pub fn judge(facts: &Facts) -> MemoryVerdict {
    let verdict = |is, reasons: Vec<String>| MemoryVerdict { is, reasons };
    if let Some(why) = &facts.protected {
        return verdict(StopVerdict::Never, vec![why.clone()]);
    }
    let activity = if facts.cpu_percent >= BUSY_PERCENT {
        "using CPU now".to_string()
    } else {
        format!("idle {}", duration_words(facts.idle_seconds))
    };
    let idle = facts.cpu_percent < BUSY_PERCENT;
    match facts.kind {
        MemoryKind::System => verdict(
            StopVerdict::Never,
            vec!["macOS's own, or another user's".into()],
        ),
        MemoryKind::Build | MemoryKind::Server | MemoryKind::Other
            if facts.abandoned
                && facts.abandoned_seconds >= left_idle()
                && (facts.cwd_deleted || facts.cpu_percent < ABANDONED_BUSY_PERCENT) =>
        {
            let what = if facts.cwd_deleted {
                "its working folder was deleted"
            } else {
                "its script's folder is missing"
            };
            verdict(
                StopVerdict::CanBeStopped,
                vec![format!(
                    "{what} and whatever started it has exited, for {}; {activity}",
                    duration_words(facts.abandoned_seconds)
                )],
            )
        }
        MemoryKind::Build | MemoryKind::Server if facts.from_launchd => verdict(
            StopVerdict::CheckFirst,
            vec![format!(
                "{activity}, launchd started it, not a terminal or an agent"
            )],
        ),
        MemoryKind::Build | MemoryKind::Server if facts.left_behind => {
            if let (MemoryKind::Build, Some(Origin::Agent { session, .. })) =
                (facts.kind, facts.origin)
            {
                return verdict(
                    StopVerdict::CanBeStopped,
                    vec![format!("{activity}, its agent session ({session}) ended")],
                );
            }
            let gone = match facts.origin {
                Some(Origin::Agent { session, .. }) => {
                    format!("its agent session ({session}) ended")
                }
                Some(Origin::From(what)) => format!("{what}, which started it, is gone"),
                None => "its terminal is gone".into(),
            };
            if idle && facts.idle_seconds >= left_idle() {
                verdict(
                    StopVerdict::CanBeStopped,
                    vec![format!("{activity}, {gone}")],
                )
            } else {
                verdict(StopVerdict::CheckFirst, vec![format!("{activity}, {gone}")])
            }
        }
        MemoryKind::Server if idle && facts.idle_seconds >= SERVER_IDLE => verdict(
            StopVerdict::CanBeStopped,
            vec![format!("a dev or language server, {activity}")],
        ),
        MemoryKind::Server => verdict(
            StopVerdict::CheckFirst,
            vec![format!("a dev or language server, {activity}")],
        ),
        MemoryKind::Build => {
            // An agent's build launchd took while the agent still runs: it may be the agent's
            // work in progress.
            let under = match facts.origin {
                Some(Origin::From(what)) => format!(", started from {what}"),
                Some(Origin::Agent { session, .. }) => {
                    format!(", its agent session ({session}) still runs")
                }
                None => String::new(),
            };
            verdict(StopVerdict::CheckFirst, vec![format!("{activity}{under}")])
        }
        MemoryKind::Agent => verdict(
            StopVerdict::CheckFirst,
            vec![format!("an agent session, {activity}")],
        ),
        MemoryKind::App => verdict(
            StopVerdict::CheckFirst,
            vec!["an app: Quit lets it save your work".into()],
        ),
        MemoryKind::Docker => verdict(
            StopVerdict::CheckFirst,
            vec!["Docker's VM: quitting it stops every container".into()],
        ),
        MemoryKind::Other => verdict(StopVerdict::CheckFirst, vec![activity]),
    }
}

/// How a group goes: an app, or Docker's VM, quits when its bundle ID is known; the rest stop.
pub fn how(kind: MemoryKind, bundle_id: Option<&str>) -> StopHow {
    match (kind, bundle_id) {
        (MemoryKind::App | MemoryKind::Docker, Some(_)) => StopHow::Quit,
        _ => StopHow::Stop,
    }
}

/// Whether `proc` is Prompting Time's.
fn is_prompting_time(proc: &Proc) -> bool {
    proc.name == "prompting-time"
        || proc.name == "Prompting Time"
        || (proc.exe.as_ref()).is_some_and(|exe| {
            exe.to_string_lossy().contains("/Prompting Time.app/")
                || exe.file_name().is_some_and(|name| name == "prompting-time")
        })
}

/// Whether `proc` is a Trubbish program.
fn is_trubbish(proc: &Proc) -> bool {
    proc.name == "trubbish"
        || (proc.exe.as_ref())
            .is_some_and(|exe| exe.file_name().is_some_and(|name| name == "trubbish"))
}

/// Why `group` is never stopped, if it isn't to be: it is Prompting Time's, or Trubbish's own
/// (its first process is a Trubbish program, or it holds `trubbish run`, `me`), or either started
/// it: the chat's agents are `trubbish run`'s children.
pub fn protected(
    group: &Group,
    procs: &[Proc],
    by_pid: &HashMap<u32, usize>,
    me: u32,
) -> Option<String> {
    let root = group.root?;
    if group
        .members
        .iter()
        .any(|&at| is_prompting_time(&procs[at]))
    {
        return Some("Prompting Time".into());
    }
    if procs[root].pid == me || is_trubbish(&procs[root]) {
        return Some("Trubbish itself".into());
    }
    if group.members.iter().any(|&at| procs[at].pid == me) {
        return Some("it holds Trubbish".into());
    }
    let above = groups::ancestors(procs, by_pid, root);
    if above.iter().any(|&at| is_prompting_time(&procs[at])) {
        return Some("Prompting Time started it".into());
    }
    if above.iter().any(|&at| procs[at].pid == me) {
        return Some("this chat's own agent, which Trubbish runs".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::groups::tests::proc;

    fn facts(kind: MemoryKind) -> Facts<'static> {
        Facts {
            kind,
            protected: None,
            left_behind: false,
            from_launchd: false,
            abandoned: false,
            cwd_deleted: false,
            abandoned_seconds: 0,
            origin: None,
            cpu_percent: 0.0,
            idle_seconds: 0,
        }
    }

    fn is(facts: &Facts) -> StopVerdict {
        judge(facts).is
    }

    #[test]
    fn a_left_behind_build_idle_10_minutes_or_from_an_ended_session_can_be_stopped() {
        let left = Facts {
            left_behind: true,
            idle_seconds: 3 * 3600,
            ..facts(MemoryKind::Build)
        };
        assert_eq!(
            judge(&left),
            MemoryVerdict {
                is: StopVerdict::CanBeStopped,
                reasons: vec!["idle 3 h, its terminal is gone".into()]
            }
        );
        // Not yet idle long enough, or busy.
        let recent = Facts {
            idle_seconds: 5 * 60,
            ..facts(MemoryKind::Build)
        };
        assert_eq!(
            is(&Facts {
                left_behind: true,
                ..recent
            }),
            StopVerdict::CheckFirst
        );
        let busy = Facts {
            left_behind: true,
            cpu_percent: 180.0,
            ..facts(MemoryKind::Build)
        };
        assert_eq!(is(&busy), StopVerdict::CheckFirst);
        // Its agent session ended: a leftover even while it runs.
        let session = Origin::Agent {
            session: "claude in ~/repos/app".into(),
            pid: 40,
            start: 400,
        };
        let orphan = Facts {
            origin: Some(&session),
            ..busy
        };
        assert_eq!(
            judge(&orphan).reasons,
            ["using CPU now, its agent session (claude in ~/repos/app) ended"]
        );
        assert_eq!(is(&orphan), StopVerdict::CanBeStopped);
        // Its parent alive, it's the user's to decide.
        let alive = Facts {
            idle_seconds: 9 * 3600,
            ..facts(MemoryKind::Build)
        };
        assert_eq!(is(&alive), StopVerdict::CheckFirst);
    }

    #[test]
    fn what_launchd_holds_whose_folder_was_deleted_is_a_leftover_once_seen_so_10_minutes() {
        let abandoned = |kind| Facts {
            abandoned: true,
            cwd_deleted: true,
            abandoned_seconds: 3600,
            from_launchd: true,
            idle_seconds: 3600,
            ..facts(kind)
        };
        assert_eq!(
            judge(&abandoned(MemoryKind::Other)),
            MemoryVerdict {
                is: StopVerdict::CanBeStopped,
                reasons: vec![
                    "its working folder was deleted and whatever started it has exited, for 1 h; idle 1 h"
                        .into()
                ]
            }
        );
        for kind in [MemoryKind::Build, MemoryKind::Server] {
            assert_eq!(is(&abandoned(kind)), StopVerdict::CanBeStopped, "{kind:?}");
        }
        // A loop's little CPU, such as a shell sleeping in a loop, still counts.
        let looping = Facts {
            cpu_percent: 2.0,
            idle_seconds: 0,
            ..abandoned(MemoryKind::Other)
        };
        assert_eq!(is(&looping), StopVerdict::CanBeStopped);
        // Not seen so 10 minutes yet: launchd started it, as before.
        let recent = Facts {
            abandoned_seconds: 5 * 60,
            ..abandoned(MemoryKind::Other)
        };
        assert_eq!(is(&recent), StopVerdict::CheckFirst);
        // As busy as a build: its folder is gone, so whatever it makes is for nothing.
        let busy = Facts {
            cpu_percent: 40.0,
            ..abandoned(MemoryKind::Build)
        };
        assert_eq!(is(&busy), StopVerdict::CanBeStopped);
        // Only its script's folder missing, which a rename does too: a leftover under 10% CPU,
        // and Check first as busy as a real job.
        let script = Facts {
            cwd_deleted: false,
            cpu_percent: 9.0,
            idle_seconds: 0,
            ..abandoned(MemoryKind::Other)
        };
        assert_eq!(
            judge(&script),
            MemoryVerdict {
                is: StopVerdict::CanBeStopped,
                reasons: vec![
                    "its script's folder is missing and whatever started it has exited, for 1 h; using CPU now"
                        .into()
                ]
            }
        );
        let renamed = Facts {
            kind: MemoryKind::Build,
            cpu_percent: 400.0,
            ..script
        };
        assert_eq!(
            judge(&renamed).reasons,
            ["using CPU now, launchd started it, not a terminal or an agent"]
        );
        assert_eq!(is(&renamed), StopVerdict::CheckFirst);
        // An app, an agent session, or Docker's VM is never a leftover by its folder, and what
        // is protected never stops.
        for kind in [MemoryKind::App, MemoryKind::Agent, MemoryKind::Docker] {
            assert_eq!(is(&abandoned(kind)), StopVerdict::CheckFirst, "{kind:?}");
        }
        let protected = Facts {
            protected: Some("Prompting Time started it".into()),
            ..abandoned(MemoryKind::Other)
        };
        assert_eq!(is(&protected), StopVerdict::Never);
    }

    /// A watcher left in a deleted worktree, launchd holding it, at a full core.
    fn busy_leftover(abandoned_seconds: i64) -> Facts<'static> {
        Facts {
            abandoned: true,
            cwd_deleted: true,
            abandoned_seconds,
            from_launchd: true,
            cpu_percent: 100.0,
            ..facts(MemoryKind::Other)
        }
    }

    #[test]
    fn a_deleted_folder_leftover_is_stoppable_at_full_cpu() {
        assert_eq!(
            judge(&busy_leftover(LEFT_IDLE)),
            MemoryVerdict {
                is: StopVerdict::CanBeStopped,
                reasons: vec![
                    "its working folder was deleted and whatever started it has exited, for 10 min; using CPU now"
                        .into()
                ]
            }
        );
    }

    #[test]
    fn a_deleted_folder_leftover_at_full_cpu_is_not_stoppable_before_10_minutes() {
        assert_eq!(is(&busy_leftover(9 * 60)), StopVerdict::CheckFirst);
    }

    #[test]
    fn a_server_idle_over_an_hour_can_be_stopped_and_apps_agents_and_busy_servers_are_checked_first()
     {
        let idle = Facts {
            idle_seconds: 2 * 3600,
            ..facts(MemoryKind::Server)
        };
        assert_eq!(is(&idle), StopVerdict::CanBeStopped);
        let busy = Facts {
            cpu_percent: 12.0,
            idle_seconds: 0,
            ..facts(MemoryKind::Server)
        };
        assert_eq!(is(&busy), StopVerdict::CheckFirst);
        for kind in [
            MemoryKind::App,
            MemoryKind::Agent,
            MemoryKind::Docker,
            MemoryKind::Other,
        ] {
            let long_idle = Facts {
                idle_seconds: 30 * 86_400,
                left_behind: true,
                ..facts(kind)
            };
            assert_eq!(is(&long_idle), StopVerdict::CheckFirst, "{kind:?}");
        }
        assert_eq!(how(MemoryKind::App, Some("com.example.app")), StopHow::Quit);
        assert_eq!(how(MemoryKind::App, None), StopHow::Stop);
        assert_eq!(how(MemoryKind::Build, None), StopHow::Stop);
    }

    #[test]
    fn the_system_prompting_time_trubbish_and_the_chats_own_agent_are_never_stopped() {
        assert_eq!(is(&facts(MemoryKind::System)), StopVerdict::Never);
        let pt = "/Applications/Prompting Time.app/Contents/MacOS/prompting-time";
        let procs = [
            proc(10, 1, &[pt], "/"),
            // A plugin Prompting Time started, and an agent it runs.
            proc(
                11,
                10,
                &[
                    "/home/me/.local/share/pt/plugins/whooper/bin/whooper",
                    "run",
                ],
                "/",
            ),
            proc(
                12,
                11,
                &["/home/me/.local/bin/claude"],
                "/home/me/repos/app",
            ),
            // Trubbish run, its chat's agent, and the agent's tool server.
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
                22,
                21,
                &["/home/me/plugins/trubbish/libexec/trubbish", "mcp"],
                "/",
            ),
            // An agent of the user's own, and the cargo it left.
            proc(30, 1, &["/home/me/.local/bin/claude"], "/home/me/repos/lib"),
            proc(
                31,
                1,
                &["/home/me/.cargo/bin/cargo", "test"],
                "/home/me/repos/lib",
            ),
        ];
        let by_pid = groups::index(&procs);
        let found: Vec<(Vec<u32>, Option<String>)> = groups::group(&procs)
            .iter()
            .map(|group| {
                let pids = group.members.iter().map(|&at| procs[at].pid).collect();
                (pids, protected(group, &procs, &by_pid, 20))
            })
            .collect();
        assert_eq!(
            found,
            [
                (vec![12], Some("Prompting Time started it".into())),
                (
                    vec![21, 22],
                    Some("this chat's own agent, which Trubbish runs".into())
                ),
                (vec![30], None),
                (vec![31], None),
                (vec![10, 11], Some("Prompting Time".into())),
                (vec![20], Some("Trubbish itself".into())),
            ]
        );
        let never = Facts {
            protected: Some("Prompting Time".into()),
            idle_seconds: 86_400,
            left_behind: true,
            ..facts(MemoryKind::Build)
        };
        assert_eq!(is(&never), StopVerdict::Never);
    }
}
