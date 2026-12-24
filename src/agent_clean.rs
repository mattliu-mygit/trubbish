//! The chat's agent's `clean` tool (`tools.rs`), which Matt decided on 2026-12-23 the agent may run
//! by itself: it removes only what the agent may clean without his confirmation
//! (`may`), build output and caches whose verdict is Can be deleted; never Check
//! first, In use, kept, protected, or Docker's items, nor anything on Prompting Time's cloud
//! instance.
//!
//! The tool runs in `trubbish mcp`, which the agent's CLI starts, so it removes nothing itself:
//! it writes `clean/agent.json` naming the items and waits. `trubbish run` takes it (`take`) and,
//! on its clean thread (`work`), takes each item the newest scan offers (`clean::offered`), or a
//! folder in one that goes on its own (`Kind::parts`, which the agent finds with `item_tree`),
//! plans it as the page's Clean would (`clean::plan`), keeps those the agent may clean, of a folder
//! and one in it only the outer, saves them as the
//! request the remover runs (`clean::save_for_agent`), and runs that as it runs a confirmed one
//! (`clean::work_with`): through the same sandboxed remover, which checks each item again just
//! before it goes and skips one in use by then. The clean's progress says the agent asked for it
//! and lists what it skipped, with why.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use prompting_time_plugin::{RUN_LOCK, run_lock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::clean::{self, How, Planned, Request};
use crate::disk::{self, Disk};
use crate::page_types::{Cleaning, CleaningItem, CleaningState, Scan, Verdict};
use crate::{Result, kinds, scan, state, status};

/// The agent's request in the state folder's `clean/`, until `trubbish run` takes it.
const ASK: &str = "agent.json";
/// The most items one call takes, as the page's Clean.
pub const MOST: usize = 64;
/// How long the tool waits for `trubbish run` to take the request.
const TAKE_WAIT: Duration = Duration::from_secs(10);
/// How long the tool waits for the clean to end before saying it goes on, within the 60 s Codex
/// gives a tool call by default; `clean_progress` says how it went after that.
const END_WAIT: Duration = Duration::from_secs(45);

#[derive(Serialize, Deserialize)]
struct Ask {
    ids: Vec<String>,
}

/// Whether the chat's agent may clean `planned` itself, without Matt's confirmation, as Matt
/// decided on 2026-12-23: only a folder whose verdict is Can be deleted, of a kind a command makes
/// again (`if_unused` Can be deleted), that goes by its tool's command or file by file on this
/// machine. Never Check first, a Docker item, the Trash, a worktree, or the storage helper's.
pub fn may(planned: &Planned) -> Result<()> {
    let id = clean::shown(&planned.id);
    if !planned.id.starts_with('/') {
        return Err(format!(
            "{id} is Docker's; only a clean Matt confirms removes Docker's items"
        ));
    }
    if planned.cost.is_some() {
        return Err(format!(
            "{id} is Check first, written recently: {}. Only a clean the user confirms takes it \
             whole; you may clean its old files yourself, as {{\"id\": its path, \"how\": \
             \"old_files\"}}",
            clean::shown(planned.cost.as_deref().unwrap_or_default())
        ));
    }
    if planned.verdict != "Can be deleted" {
        return Err(format!(
            "{id} is {}: it holds work no command makes again, so only a clean Matt confirms \
             removes it",
            clean::shown(&planned.verdict)
        ));
    }
    let regenerable =
        kinds::by_id(&planned.kind).is_some_and(|kind| kind.if_unused == Verdict::CanBeDeleted);
    if !regenerable
        || !matches!(
            planned.how,
            How::Command { .. } | How::Rm | How::OldFiles { .. }
        )
    {
        return Err(format!(
            "{id} isn't build output or a cache this machine deletes itself, so only a clean Matt \
             confirms removes it"
        ));
    }
    Ok(())
}

/// For the agent's `clean` tool: asks the running Trubbish to clean `ids`, waits for the clean to
/// end, and says what it removed, what it skipped and why, and what it freed.
pub fn ask(ids: &[String]) -> Result<Value> {
    if ids.is_empty() {
        return Err("name the items to clean".into());
    }
    if ids.len() > MOST {
        return Err(format!("name at most {MOST} items at once"));
    }
    let state = state::dir()?;
    if run_lock::holder(&state, RUN_LOCK, state::NAME).is_none() {
        return Err(
            "Trubbish isn't running, so nothing would clean; the user starts it in \
                    Prompting Time"
                .into(),
        );
    }
    let folder = state.join(clean::FOLDER);
    let under_way = clean::read_progress(&state)?.is_some_and(|c| c.finished_at.is_none());
    if under_way || folder.join(clean::RUNNING).exists() || folder.join(ASK).exists() {
        return Err("a clean is under way; wait for it to end and ask again".into());
    }
    let asked = Timestamp::now();
    let file = folder.join(ASK);
    let text = serde_json::to_string(&Ask { ids: ids.to_vec() }).expect("a request is JSON");
    eevee_os::fs::write_atomic(&file, text.as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", file.display()))?;
    let started = Instant::now();
    while file.exists() {
        if started.elapsed() > TAKE_WAIT {
            let _ = fs::remove_file(&file);
            return Err(format!(
                "Trubbish didn't take the clean within {} s, so nothing was cleaned",
                TAKE_WAIT.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let started = Instant::now();
    loop {
        let ours = clean::read_progress(&state)?.filter(|cleaning| {
            cleaning.by_agent
                && cleaning
                    .started_at
                    .parse::<Timestamp>()
                    .is_ok_and(|at| at >= asked)
        });
        match ours {
            Some(cleaning) if cleaning.finished_at.is_some() => return Ok(said(&cleaning)),
            Some(cleaning) if started.elapsed() > END_WAIT => return Ok(said(&cleaning)),
            _ if started.elapsed() > END_WAIT => {
                return Err(
                    "Trubbish took the clean but hasn't said how it went; the page \
                            shows it"
                        .into(),
                );
            }
            _ => thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// For the agent's `clean_progress` tool: how far the agent's last clean is, or what it did.
pub fn progress() -> Result<Value> {
    let state = state::dir()?;
    match clean::read_progress(&state)? {
        Some(cleaning) if cleaning.by_agent => Ok(said(&cleaning)),
        _ => Err("no clean of the agent's is under way or shown on the page".into()),
    }
}

/// What the agent's clean did, for the agent.
fn said(cleaning: &Cleaning) -> Value {
    let of = |state: CleaningState| -> Vec<&CleaningItem> {
        (cleaning.items.iter())
            .filter(|item| item.state == state)
            .collect()
    };
    let removed = of(CleaningState::Deleted);
    let why = |items: Vec<&CleaningItem>| -> Vec<Value> {
        (items.into_iter())
            .map(|item| json!({"id": item.id, "why": item.says}))
            .collect()
    };
    let mut answer = json!({
        "removed": (removed.iter())
            .map(|item| json!({"id": item.id, "frees": status::gib(item.private)}))
            .collect::<Vec<_>>(),
        "skipped": why(of(CleaningState::Skipped)),
        "failed": why(of(CleaningState::Failed)),
        "frees": status::gib(removed.iter().map(|item| item.private).sum()),
        "summary": clean::summary(cleaning),
    });
    if let (Some(before), Some(after)) = (cleaning.free_before, cleaning.free_after) {
        answer["free_space_gained"] = status::gib(after.saturating_sub(before)).into();
        answer["free_space_before"] = status::gib(before).into();
        answer["free_space_after"] = status::gib(after).into();
    }
    if cleaning.finished_at.is_none() {
        answer["still_cleaning"] =
            "the clean goes on, and the page shows it; clean_progress says how it went".into();
    }
    let left: Vec<&str> = (of(CleaningState::Waiting).into_iter())
        .map(|item| item.id.as_str())
        .collect();
    if cleaning.finished_at.is_some() && !left.is_empty() {
        answer["not_reached"] = json!(left);
    }
    if let Some(problem) = &cleaning.problem {
        answer["problem"] = problem.clone().into();
    }
    answer
}

/// For `trubbish run`: the items the agent asked to clean, if it asked.
pub fn take(state: &Path) -> Option<Vec<String>> {
    let file = state.join(clean::FOLDER).join(ASK);
    let text = fs::read_to_string(&file).ok()?;
    let _ = fs::remove_file(&file);
    match serde_json::from_str::<Ask>(&text) {
        Ok(ask) => Some(ask.ids),
        Err(error) => {
            eprintln!(
                "{} the agent's clean isn't a request: {error}",
                Timestamp::now()
            );
            None
        }
    }
}

/// For `trubbish run` as it starts: drops a request the last run never took.
pub fn recover(state: &Path) {
    let _ = fs::remove_file(state.join(clean::FOLDER).join(ASK));
}

/// For `trubbish run`'s clean thread: cleans what of `ids` the agent may clean itself, and lists
/// the rest as skipped, with why.
pub fn work(state: &Path, home: &Path, ids: Vec<String>) {
    let started_at = Timestamp::now().to_string();
    let mut skipped: Vec<CleaningItem> = Vec::new();
    let mut allowed: Vec<Planned> = Vec::new();
    let mut date = None;
    let planned = disk::choose(home).and_then(|disk| {
        let scan = scan::newest_judged(state, home)?
            .ok_or_else(|| "Trubbish hasn't scanned yet; call scan_now".to_owned())?;
        for id in &ids {
            let seen = |item_id: &String| item_id == id;
            if allowed.iter().map(|p| &p.id).any(seen) || skipped.iter().map(|s| &s.id).any(seen) {
                continue;
            }
            match one(state, home, disk.as_ref(), &scan, id) {
                Ok(request) => {
                    date.get_or_insert(request.date);
                    allowed.extend(request.items);
                }
                Err(why) => skipped.push(skip(&scan, id, why)),
            }
        }
        Ok(())
    });
    // Of a folder and one in it, the outer goes, which takes the inner with it; but cleaning only
    // the outer's old files takes only the inner's old files.
    let ids_allowed: Vec<(String, bool)> = (allowed.iter())
        .map(|planned| {
            let old = matches!(planned.how, How::OldFiles { .. });
            (planned.id.clone(), old)
        })
        .collect();
    allowed.retain(|planned| {
        let old = matches!(planned.how, How::OldFiles { .. });
        !(ids_allowed.iter()).any(|(outer, outer_old)| {
            outer != &planned.id
                && outer.starts_with('/')
                && Path::new(&planned.id).starts_with(outer)
                && (!outer_old || old)
        })
    });
    let problem = match (planned, date) {
        (Err(problem), _) => Some(problem),
        (Ok(()), None) => None,
        (Ok(()), Some(date)) => {
            // Inner items first, as `clean::plan` orders them.
            allowed.sort_by_key(|planned| {
                std::cmp::Reverse(Path::new(&planned.id).components().count())
            });
            let request = Request {
                date,
                items: allowed,
                by_agent: true,
                gone: Vec::new(),
            };
            match clean::save_for_agent(state, &request) {
                Ok(()) => return clean::work_with(state, home, true, skipped),
                Err(problem) => Some(problem),
            }
        }
    };
    // Nothing to remove: the progress lists what was skipped, and why.
    let cleaning = Cleaning {
        started_at,
        finished_at: Some(Timestamp::now().to_string()),
        stopping: false,
        free_before: None,
        free_after: None,
        problem,
        items: skipped,
        by_agent: true,
    };
    clean::write_progress(state, &cleaning);
    println!(
        "{} the agent {}",
        Timestamp::now(),
        clean::summary(&cleaning)
    );
}

/// The request for `id` alone, if the agent may clean it itself; else why not.
fn one(state: &Path, home: &Path, disk: &dyn Disk, scan: &Scan, id: &str) -> Result<Request> {
    // Only the old files of an item or a folder in one (`clean::OLD_FILES`), as the scan offers.
    if let Some(path) = id.strip_prefix(clean::OLD_FILES) {
        clean::old_files_offer(scan, path)?;
        let request = clean::plan(state, home, disk, &[id.to_owned()])?;
        for planned in &request.items {
            may(planned)?;
        }
        return Ok(request);
    }
    if !id.starts_with('/') {
        return Err(format!(
            "{} is Docker's; only a clean the user confirms removes Docker's items",
            clean::shown(id)
        ));
    }
    if disk::on_helper() {
        return Err(
            "on Prompting Time's cloud instance only a clean the user confirms removes anything"
                .into(),
        );
    }
    // A folder in an item (`item_tree`) goes on its own only by `plan`'s rule for parts, and then
    // only when `may` allows what it planned.
    if scan.items.iter().any(|item| item.id == id) {
        let (item, _) = clean::offered(scan, id)?;
        let regenerable =
            kinds::by_id(&item.kind).is_some_and(|kind| kind.if_unused == Verdict::CanBeDeleted);
        if item.verdict != Verdict::CanBeDeleted || !regenerable {
            return Err(format!(
                "{} is Check first: it holds work no command makes again, so only a clean the \
                 user confirms removes it; propose it",
                clean::shown(id)
            ));
        }
    }
    let request = clean::plan(state, home, disk, &[id.to_owned()])?;
    for planned in &request.items {
        may(planned)?;
    }
    Ok(request)
}

/// `id` as a skipped item of the clean's progress, named and sized as the scan has it.
fn skip(scan: &Scan, id: &str, why: String) -> CleaningItem {
    let item = scan.items.iter().find(|item| item.id == id);
    // A folder in an item, as `item_tree` sizes it.
    let node = || {
        id.starts_with('/')
            .then(|| scan::node_at(&scan.roots, Path::new(id)))
            .flatten()
            .map_or(0, |node| node.private)
    };
    CleaningItem {
        id: id.to_owned(),
        name: item.map_or_else(|| id.to_owned(), |item| item.name.clone()),
        private: item.map_or_else(node, |item| item.private),
        to_trash: false,
        to_hold: false,
        state: CleaningState::Skipped,
        step: None,
        done: None,
        total: None,
        says: Some(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(id: &str, kind: &str, verdict: &str, how: How) -> Planned {
        Planned {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            label: String::new(),
            verdict: verdict.into(),
            private: 1,
            how,
            identity: Some((1, 2)),
            part_of: None,
            cost: None,
        }
    }

    /// The remover reads `may` again for the agent's request, so a request file naming anything
    /// but Can be deleted build output that goes on this machine is refused, whatever wrote it.
    #[test]
    fn the_agent_may_clean_only_can_be_deleted_build_output_on_this_machine() {
        let rm = || How::Rm;
        assert!(
            may(&planned(
                "/home/me/app/node_modules",
                "node-modules",
                "Can be deleted",
                rm()
            ))
            .is_ok()
        );
        let refused = [
            planned(
                "/home/me/app/node_modules",
                "node-modules",
                "Check first",
                rm(),
            ),
            planned(
                "/home/me/.codex/sessions/2025/01",
                "codex-transcripts",
                "Can be deleted",
                rm(),
            ),
            planned(
                "/home/me/.codex/sessions/2025/01",
                "codex-transcripts",
                "Check first",
                How::Trash {
                    trash: "/home/me/.Trash".into(),
                },
            ),
            planned(
                "/home/me/app/node_modules",
                "node-modules",
                "Can be deleted",
                How::Helper { id: "1".into() },
            ),
            planned(
                "docker:volume:app_db",
                "docker-volume-named",
                "Can be deleted",
                How::Docker {
                    argv: vec!["docker".into(), "volume".into(), "rm".into()],
                },
            ),
            planned(
                "/home/me/app/node_modules",
                "no-such-kind",
                "Can be deleted",
                rm(),
            ),
        ];
        for planned in refused {
            assert!(may(&planned).is_err(), "{planned:?}");
        }
    }
}
