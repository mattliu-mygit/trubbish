//! Trubbish's actions as the chat agent's tools, which `trubbish mcp` serves over MCP to the
//! agent's CLI (eevee-chat's `tools::serve`, with its built-in `propose`), and which every CLI
//! runs without asking. Most read: the newest scan and the history, the folders inside one item
//! (`item_tree`), the free space, and how far a scan is; or ask for what the page's own buttons do:
//! Scan now, a view of the list, and Keep, which only keeps an item from being offered.
//! `memory_list` reads what uses memory and CPU; `memory_stop`, which Matt decided on 2026-12-23 the
//! agent may run by itself, stops only groups rated Can be stopped (`memory/stop.rs`), and the
//! agent proposes the rest with target `memory:<JSON array of group IDs>`, whose card runs
//! the `memory-stop` action Matt confirms. Either takes `pid:<pid>` for the group a process is in,
//! however small, such as one `holders` names as holding a folder the agent would clean; `recheck`
//! then runs that folder's checks again into the newest scan, so the agent cleans by the verdict
//! now without a scan.
//! `clean`, which Matt decided on 2026-12-23 the agent may run by itself, cleans only build output
//! and caches whose verdict is Can be deleted, through the running Trubbish's sandboxed remover
//! (`agent_clean.rs`). Everything else the agent suggests with `propose`, target
//! `select:<JSON array of item IDs>`, whose card's Add to selection checks them on the page and
//! whose Clean these asks Matt to confirm them in Prompting Time.
//!
//! The agent's CLI starts `trubbish mcp` in an environment of its own, so the command line names
//! the folders `trubbish run` uses (`chat::server`), which `mcp` sets as its own environment
//! before serving, so the tools find them as the actions do.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eevee_chat::store::FileStore;
use eevee_chat::tools::{self, Tool};
use jiff::Timestamp;
use serde_json::{Value, json};

use prompting_time_plugin::{RUN_LOCK, run_lock};

use crate::page_types::{
    AgentView, Item, ItemView, MemoryKind, NodeKind, Scan, StopVerdict, TreeNode, Verdict,
};
use crate::{
    Result, agent_clean, checks, clean, disk, history, keep, kinds, memory, run, scan,
    scan_progress, state, status,
};

/// The tool server's name, which names its tools to the agent, such as Claude's
/// `mcp__trubbish__explain`.
pub const SERVER: &str = "trubbish";

/// The most groups `memory_list` lists.
const MEMORY_LIST: usize = 40;
/// The most items `list_items` returns when the agent doesn't say.
const LIST_DEFAULT: u64 = 50;
/// How deep `item_tree` goes below the item when the agent doesn't say.
const TREE_DEPTH: u64 = 3;
/// The most folders and files `item_tree` lists, largest first within each folder.
const TREE_MOST: usize = 200;
/// How long `scan_progress` waits for a running scan to end before saying how far it is, within
/// the 60 s Codex gives a tool call by default.
const SCAN_WAIT: Duration = Duration::from_secs(30);
/// How long `age_breakdown` walks before it answers with what it counted so far.
const AGE_WALK: Duration = Duration::from_secs(20);
/// `age_breakdown`'s buckets: each one's name and the age in days it reaches up to, the last
/// with no end.
const AGES: [(&str, Option<i64>); 5] = [
    ("under 1 day", Some(1)),
    ("1 to 3 days", Some(3)),
    ("3 to 7 days", Some(7)),
    ("7 to 30 days", Some(30)),
    ("over 30 days", None),
];

/// The variables `trubbish run` passes on to `trubbish mcp` by its command line, `--env
/// NAME=VALUE`, when set, so the tools read the disk as `trubbish run` does: the storage helper's
/// socket, and in tests the fake disk and process table, which only a debug build reads.
pub const FORWARDED: [&str; 4] = [
    "PROMPTING_TIME_STORAGE_HELPER",
    "TRUBBISH_TEST_DISK",
    "TRUBBISH_TEST_HELPER_ROOTS",
    "TRUBBISH_TEST_PROCESSES",
];

/// `trubbish mcp --state-home <folder> --home <folder> --config-home <folder> [--env NAME=VALUE]…`:
/// serves the tools to the CLI on stdin and stdout, for the chat its environment names
/// (`EEVEE_CHAT_ID`), until stdin ends.
pub fn serve(
    state_home: PathBuf,
    home: PathBuf,
    config_home: PathBuf,
    env: &[String],
) -> Result<()> {
    let mut forwarded = Vec::new();
    for pair in env {
        match pair.split_once('=') {
            Some((name, value)) if FORWARDED.contains(&name) => forwarded.push((name, value)),
            _ => return Err(format!("--env {pair} isn't one of {FORWARDED:?}")),
        }
    }
    // SAFETY: `mcp` sets these before it starts any thread, and nothing else reads the
    // environment meanwhile.
    unsafe {
        std::env::set_var("XDG_STATE_HOME", state_home);
        std::env::set_var("HOME", home);
        std::env::set_var("XDG_CONFIG_HOME", config_home);
        for (name, value) in forwarded {
            std::env::set_var(name, value);
        }
    }
    let state = state::dir()?;
    let store = FileStore::new(&state).map_err(|error| error.to_string())?;
    let chat = tools::chat_from_env().map_err(|error| error.to_string())?;
    let (input, output) = (std::io::stdin().lock(), std::io::stdout().lock());
    tools::serve(&served(), &store, &chat, input, output).map_err(|error| error.to_string())
}

/// The input naming a view, as the page's list names it.
fn view_schema() -> Value {
    json!({"type": "string",
           "enum": ["can_be_deleted", "check_first", "unused", "temporary", "written_recently", "in_use"]})
}

fn parse_view(input: &Value) -> std::result::Result<ItemView, String> {
    serde_json::from_value(input["view"].clone()).map_err(|error| error.to_string())
}

/// The verdict in words, such as `In use: cargo (process 41) works in it`, or for an item a command
/// makes again held back only by a recent write, `Check first · written recently: written 1 h ago —
/// something may still be building here; …` (`clean::recent_cost`).
fn verdict_words(item: &Item) -> String {
    cost_words(clean::recent_cost(
        &item.verdict,
        item.written_recently.as_ref(),
        &item.checks,
    ))
    .unwrap_or_else(|| words(&item.verdict))
}

fn cost_words(cost: Option<String>) -> Option<String> {
    cost.map(|cost| format!("Check first · written recently: {cost}"))
}

fn words(verdict: &Verdict) -> String {
    match verdict {
        Verdict::CanBeDeleted => "Can be deleted".into(),
        Verdict::CheckFirst => "Check first".into(),
        Verdict::InUse { reasons } => format!("In use: {}", reasons.join("; ")),
        Verdict::Kept { why } => format!("Kept: {why}"),
    }
}

/// The newest scan, its verdicts judged with the Keep list as it is now.
fn newest() -> std::result::Result<crate::page_types::Scan, String> {
    let (state, home) = (state::dir()?, run::home()?);
    scan::newest_judged(&state, &home)?
        .ok_or_else(|| "Trubbish hasn't scanned yet; call scan_now".into())
}

fn scan_now(_: &Value) -> std::result::Result<Value, String> {
    let said = run::scan_now()?;
    Ok(json!(format!(
        "{said} A scan takes a minute or more; scan_progress waits for it and says how far it is."
    )))
}

/// Hours since `at` (RFC 3339), to a tenth.
fn hours_ago(at: &str) -> Option<f64> {
    let at = at.parse::<Timestamp>().ok()?;
    let seconds = Timestamp::now().as_second() - at.as_second();
    Some((seconds.max(0) as f64 / 360.0).round() / 10.0)
}

/// Whether the running Trubbish scans now, or is about to, having taken a Scan now.
fn scanning(state: &Path) -> bool {
    run_lock::holder(state, RUN_LOCK, state::NAME).is_some()
        && (state.join(state::SCANNING).exists() || state.join(state::SCAN_NOW).exists())
}

/// Waits up to `SCAN_WAIT` for a running scan to end, and says when the newest scan ended, or how
/// far the running one is.
fn scan_progress(_: &Value) -> std::result::Result<Value, String> {
    let state = state::dir()?;
    let started = Instant::now();
    // The scan's thread says it scans a moment after `trubbish run` takes Scan now.
    let mut quiet_since: Option<Instant> = None;
    loop {
        if scanning(&state) {
            quiet_since = None;
            if started.elapsed() >= SCAN_WAIT {
                let progress = scan_progress::read(&state)?;
                return Ok(match progress {
                    Some(progress) => json!({
                        "scanning": true,
                        "step": progress.step,
                        "walking": progress.root,
                        "files": progress.files,
                        "counted": status::gib(progress.bytes),
                        "seconds": progress.elapsed_seconds,
                        "then": "call scan_progress again; it waits for the scan",
                    }),
                    None => json!({"scanning": true, "then": "call scan_progress again"}),
                });
            }
        } else if quiet_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
            let home = run::home()?;
            return Ok(match scan::newest_judged(&state, &home)? {
                Some(scan) => json!({
                    "scanning": false,
                    "newest_scan": status::local(&scan.finished_at),
                    "hours_ago": hours_ago(&scan.finished_at),
                    "free": status::gib(scan.space.free),
                }),
                None => json!({"scanning": false, "newest_scan": null,
                               "then": "Trubbish hasn't scanned; call scan_now"}),
            });
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The volume's free space now, as Trubbish reads it for a clean's before and after.
fn free_space(_: &Value) -> std::result::Result<Value, String> {
    let home = run::home()?;
    let space = disk::choose(&home)?.free_space()?;
    Ok(json!({
        "free": status::gib(space.free),
        "free_bytes": space.free,
        "total": status::gib(space.total),
        "used": status::gib(space.total.saturating_sub(space.free)),
    }))
}

fn list_items(input: &Value) -> std::result::Result<Value, String> {
    let scan = newest()?;
    let view = match input.get("view") {
        Some(_) => Some(parse_view(input)?),
        None => None,
    };
    let limit = input["limit"].as_u64().unwrap_or(LIST_DEFAULT) as usize;
    let shown: Vec<&Item> = (scan.items.iter())
        .filter(|item| view.is_none_or(|view| view.shows(item)))
        .collect();
    let items: Vec<Value> = (shown.iter().take(limit))
        .map(|item| {
            json!({
                "id": item.id,
                "label": item.label,
                "frees": status::gib(item.private),
                "frees_bytes": item.private,
                "verdict": verdict_words(item),
                "may": may_clean(&item.id, &item.verdict, Some(&item.kind)),
                "temporary": item.temporary,
                "why": item.why,
                "size_a_day_before": item.change.as_ref().and_then(|change| change.was).map(status::gib),
                "old_files": old_files(&scan, &item.id, &item.kind),
            })
        })
        .collect();
    let totals = history::totals(&scan.items);
    Ok(json!({
        "may_means": MAY_MEANS,
        "scanned": status::local(&scan.finished_at),
        "scanned_hours_ago": hours_ago(&scan.finished_at),
        "free": status::gib(scan.space.free),
        "can_be_deleted": status::gib(totals.can_be_deleted),
        "check_first": status::gib(totals.check_first),
        "items": items,
        "not_listed": shown.len().saturating_sub(limit),
    }))
}

/// What `may` says in `list_items` and `item_tree`.
const MAY_MEANS: &str = "clean: your clean tool takes it; propose: only the user's confirmed \
    clean takes it, so put it on a card; null: nothing cleans it now (in use or kept, or a file \
    or folder that goes only with its whole item). Build output or a cache written recently, \
    with nothing else using it, is Check first · written recently: may propose for the whole, as \
    something may still be building there. old_files, on build output held back only by a recent \
    write: cleaning only its files not written within the recent-write window frees frees and \
    keeps keeps; its may says who may, and your clean tool takes it as \
    {\"id\": <its ID or path>, \"how\": \"old_files\"}";

/// What cleaning only the old files of `id`, an item of `kind` or a folder in one, would free and
/// keep, when the scan offers it (`clean::old_files_offer`), and who may: the agent's own clean
/// for a kind a command makes again (`agent_clean::may`); else null.
fn old_files(scan: &Scan, id: &str, kind: &str) -> Value {
    let Ok(offer) = clean::old_files_offer(scan, id) else {
        return Value::Null;
    };
    let regenerable =
        kinds::by_id(kind).is_some_and(|kind| kind.if_unused == Verdict::CanBeDeleted);
    json!({
        "frees": status::gib(offer.old.private),
        "frees_bytes": offer.old.private,
        "files": offer.old.files,
        "keeps": status::gib(offer.kept),
        "written_within_hours": offer.hours,
        "may": if regenerable { "clean" } else { "propose" },
    })
}

/// What a clean may do with the item or folder `id` of `kind` whose verdict is `verdict`: `clean` (the agent's
/// own tool takes it), `propose` (the user confirms it on a card), or nothing.
/// Mirrors `agent_clean`'s rule, which decides again when the agent cleans: never Docker's items
/// or anything on Prompting Time's cloud instance.
fn may_clean(id: &str, verdict: &Verdict, kind: Option<&str>) -> Option<&'static str> {
    let regenerable = kind
        .and_then(kinds::by_id)
        .is_some_and(|kind| kind.if_unused == Verdict::CanBeDeleted)
        && id.starts_with('/')
        && !disk::on_helper();
    match verdict {
        Verdict::CanBeDeleted if regenerable => Some("clean"),
        Verdict::CanBeDeleted | Verdict::CheckFirst => Some("propose"),
        Verdict::InUse { .. } | Verdict::Kept { .. } => None,
    }
}

/// The folders and files in one item, at any depth, each folder judged alone with its verdict
/// and what a clean may do with it, as the page's `item-tree` shows them when a row opens.
fn item_tree(input: &Value) -> std::result::Result<Value, String> {
    let scan = newest()?;
    let id = input["item"].as_str().unwrap_or_default();
    let item = (scan.items.iter())
        .find(|item| item.id == id)
        .ok_or_else(|| {
            format!("{id} isn't an item in Trubbish's newest scan; list_items names them")
        })?;
    let depth = input["depth"].as_u64().unwrap_or(TREE_DEPTH) as usize;
    let tree = scan::item_tree(&scan, id)?;
    let mut nodes = Vec::new();
    let mut not_listed = 0;
    if let Some(root) = &tree.tree {
        for child in &root.children {
            listed(child, 1, depth, item, &scan, &mut nodes, &mut not_listed);
        }
    }
    Ok(json!({
        "item": item.id,
        "label": item.label,
        "frees": status::gib(item.private),
        "verdict": verdict_words(item),
        "may": may_clean(&item.id, &item.verdict, Some(&item.kind)),
        "old_files": old_files(&scan, &item.id, &item.kind),
        "whole_only": tree.whole_only,
        "inside": nodes,
        "not_listed": not_listed,
        "may_means": MAY_MEANS,
    }))
}

/// `node` at `depth` below the item, then what's in it down to `most` deep, into `out`; what
/// doesn't fit counts in `not_listed`.
fn listed(
    node: &TreeNode,
    depth: usize,
    most: usize,
    item: &Item,
    scan: &Scan,
    out: &mut Vec<Value>,
    not_listed: &mut usize,
) {
    if out.len() >= TREE_MOST {
        *not_listed += 1;
        return;
    }
    let kind = if scan::part_of(item, &node.path).is_some() {
        Some(item.kind.as_str())
    } else {
        (scan.items.iter())
            .find(|inner| inner.id == node.path)
            .map(|inner| inner.kind.as_str())
    };
    let mut entry = json!({
        "path": node.path,
        "depth": depth,
        "kind": if node.kind == NodeKind::Folder { "folder" } else { "file" },
        "frees": status::gib(node.private),
        "files": node.files,
        "last_written": status::local_seconds(node.modified),
    });
    if let Some(verdict) = &node.verdict {
        let cost = match scan::part_of(item, &node.path) {
            Some(part) => {
                clean::recent_cost(&part.verdict, part.written_recently.as_ref(), &part.in_use)
            }
            None => (scan.items.iter())
                .find(|inner| inner.id == node.path)
                .and_then(|inner| {
                    clean::recent_cost(
                        &inner.verdict,
                        inner.written_recently.as_ref(),
                        &inner.checks,
                    )
                }),
        };
        entry["verdict"] = cost_words(cost).unwrap_or_else(|| words(verdict)).into();
        entry["may"] = json!(may_clean(&node.path, verdict, kind));
    }
    if node.old_files.is_some()
        && let Some(kind) = kind
    {
        entry["old_files"] = old_files(scan, &node.path, kind);
    }
    out.push(entry);
    if depth >= most {
        *not_listed += node.children.len();
        return;
    }
    for child in &node.children {
        listed(child, depth + 1, most, item, scan, out, not_listed);
    }
}

/// What `scan` says of the folder `id`, an item or a folder judged in one: its verdict in words,
/// what a clean may do with it, and its old files' offer, as `item_tree` says them.
fn judged(scan: &Scan, id: &str) -> Option<Value> {
    let (verdict, cost, kind) = match scan.items.iter().find(|item| item.id == id) {
        Some(item) => (
            &item.verdict,
            clean::recent_cost(&item.verdict, item.written_recently.as_ref(), &item.checks),
            &item.kind,
        ),
        None => {
            let (item, part) = (scan.items.iter())
                .find_map(|item| scan::part_of(item, id).map(|part| (item, part)))?;
            (
                &part.verdict,
                clean::recent_cost(&part.verdict, part.written_recently.as_ref(), &part.in_use),
                &item.kind,
            )
        }
    };
    Some(json!({
        "verdict": cost_words(cost).unwrap_or_else(|| words(verdict)),
        "may": may_clean(id, verdict, Some(kind)),
        "old_files": old_files(scan, id, kind),
    }))
}

/// `recheck`, the tool and the action: runs the checks of one item of the newest scan, or of the
/// item holding a folder judged in it, again now, saves the verdicts in that scan, and says what
/// the folder's verdict was and is.
pub fn rechecked(id: &str) -> std::result::Result<Value, String> {
    let (state, home) = (state::dir()?, run::home()?);
    let was = scan::newest_judged(&state, &home)?.and_then(|scan| judged(&scan, id));
    let scan = scan::recheck(&state, &home, id)?;
    let mut now = judged(&scan, id).expect("recheck found the folder");
    now["item"] = json!(id);
    now["was"] = was.map_or(Value::Null, |was| was["verdict"].clone());
    Ok(now)
}

fn recheck(input: &Value) -> std::result::Result<Value, String> {
    rechecked(input["item"].as_str().unwrap_or_default())
}

/// The processes that hold one folder of the newest scan now, from its checks run again against
/// the processes now, each with what its group of processes is and whether it may be stopped.
fn holders(input: &Value) -> std::result::Result<Value, String> {
    let id = input["item"].as_str().unwrap_or_default();
    let (state, home) = (state::dir()?, run::home()?);
    let scan = newest()?;
    let (_, kind, target) = scan::checked_at(&scan, id)?;
    let disk = disk::choose(&home)?;
    let found = checks::holding(kind, &target, &disk.holders()?)?;
    // What each one's group is, from the memory reading; on a machine Trubbish reads no memory
    // of, only what holds the folder.
    let procs = memory::machine::processes().unwrap_or_default();
    let group_of = memory::groups::ids(&memory::groups::group(&procs), &procs);
    let reading = memory::fresh(&state, memory::now());
    let holders: Vec<Value> = (found.iter())
        .map(|holder| {
            let proc = procs.iter().find(|proc| proc.pid == holder.pid);
            let parent = proc.map(|proc| match procs.iter().find(|up| up.pid == proc.ppid) {
                _ if proc.ppid <= 1 => "launchd (process 1)".to_string(),
                Some(up) => format!("{} (process {})", up.name, up.pid),
                None => format!("process {}", proc.ppid),
            });
            let mut out = json!({
                "pid": holder.pid,
                "name": holder.name,
                "how": match &holder.how {
                    disk::How::WorksIn(cwd) => format!("works in {}", cwd.display()),
                    disk::How::Holds(file) => format!("holds {}", file.display()),
                    disk::How::Runs => "runs".to_string(),
                },
                "command": proc.map(|proc| memory::cap(proc.args.join(" "))),
                "cwd": proc.and_then(|proc| proc.cwd.as_ref()).map(|cwd| cwd.display().to_string()),
                "folder_deleted": proc.map(|proc| proc.cwd_deleted),
                "script_folder_missing": proc.map(|proc| proc.script_folder_missing),
                "parent": parent,
                "stop_id": format!("{}{}", memory::stop::PID, holder.pid),
            });
            let group = (group_of.get(&holder.pid)).and_then(|id| reading.as_ref().ok()?.group(id));
            if let Some(tracked) = group {
                let group = &tracked.group;
                out["group"] = json!(tracked.named());
                out["memory"] = json!(status::gib(group.footprint));
                out["idle"] = json!(memory::duration_words(group.idle_seconds));
                out["verdict"] = json!(group.verdict.is);
                out["reasons"] = json!(group.verdict.reasons);
                out["may"] = json!(stop_may(group.verdict.is));
            }
            out
        })
        .collect();
    Ok(json!({
        "item": id,
        "holders": holders,
        "memory_reading": reading.err(),
        "may_means": "memory_stop: give its stop_id to your memory_stop, which stops its whole \
            group; propose: put its stop_id on a card with target memory:[…] for the user to \
            confirm; null: never stopped. Then call recheck on the item.",
    }))
}

fn explain(input: &Value) -> std::result::Result<Value, String> {
    crate::explain(input["item"].as_str().unwrap_or_default()).map(Value::String)
}

fn filter_view(input: &Value) -> std::result::Result<Value, String> {
    let view = parse_view(input)?;
    let scan = newest()?;
    let state = state::dir()?;
    let shown: Vec<&Item> = scan.items.iter().filter(|item| view.shows(item)).collect();
    let path = state.join(state::AGENT_VIEW);
    let chosen = AgentView {
        view,
        at: Timestamp::now().to_string(),
    };
    let text = serde_json::to_string(&chosen).expect("a view is JSON");
    eevee_os::fs::write_atomic(&path, text.as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", path.display()))?;
    let frees: u64 = shown.iter().map(|item| item.private).sum();
    Ok(json!(format!(
        "The page's list shows {} now: {} items, {} together (an item inside another counts in both).",
        input["view"].as_str().unwrap_or_default(),
        shown.len(),
        status::gib(frees)
    )))
}

/// Without an item, each scan's free and used space and totals over the last 30 days; with one,
/// what it would have freed in each scan kept. Reads every scan file for an item, one per Scan now
/// (or per run of the schedule, when it's on): keep a series per item if that ever reads slowly.
fn history(input: &Value) -> std::result::Result<Value, String> {
    let state = state::dir()?;
    let Some(item) = input["item"].as_str() else {
        let lines: Vec<Value> = (history::read(&state)?.iter())
            .map(|line| {
                json!({
                    "at": status::local(&line.at),
                    "free": status::gib(line.free),
                    "used": status::gib(line.used),
                    "can_be_deleted": status::gib(line.totals.can_be_deleted),
                    "check_first": status::gib(line.totals.check_first),
                })
            })
            .collect();
        return Ok(json!({"scans": lines}));
    };
    let home = run::home()?;
    let wanted = keep::absolute(item, &home).ok_or_else(|| {
        format!("{item} isn't an absolute path, a ~/ path, or a Docker item's ID")
    })?;
    let mut sizes = Vec::new();
    for (_, path) in scan::files(&state)? {
        let scan = scan::read(&path)?;
        let frees = (scan.items.iter())
            .find(|item| item.id == wanted)
            .map(|item| status::gib(item.private));
        sizes.push(json!({"at": status::local(&scan.finished_at), "frees": frees}));
    }
    Ok(
        json!({"item": wanted, "scans": sizes, "null_means": "not listed in that scan: new, or under the size floor"}),
    )
}

fn keep_tool(input: &Value) -> std::result::Result<Value, String> {
    let (state, home) = (state::dir()?, run::home()?);
    let path = input["path"].as_str().unwrap_or_default();
    let why = input["why"].as_str().unwrap_or_default();
    keep::add(&state, &home, path, why).map(Value::String)
}

fn clean_tool(input: &Value) -> std::result::Result<Value, String> {
    let ids = clean_ids(&input["items"])?;
    agent_clean::ask(&ids)
}

/// The IDs `clean` takes for the tool's `items`: each an ID or path, whole; or `{"id": …, "how":
/// "old_files"}`, only its old files (`clean::OLD_FILES`), or `"how": "whole"`.
fn clean_ids(items: &Value) -> std::result::Result<Vec<String>, String> {
    let Some(items) = items.as_array() else {
        return Err("items must be a list of item IDs".into());
    };
    (items.iter())
        .map(|one| match one {
            Value::String(id) => Ok(id.clone()),
            Value::Object(fields) => {
                let id = fields.get("id").and_then(Value::as_str).unwrap_or_default();
                match fields.get("how").and_then(Value::as_str) {
                    _ if id.is_empty() => Err("each item needs its id".to_owned()),
                    Some("old_files") => Ok(format!("{}{id}", clean::OLD_FILES)),
                    Some("whole") | None => Ok(id.to_owned()),
                    Some(other) => Err(format!("{id}: how is whole or old_files, not {other}")),
                }
            }
            _ => Err("each item is an ID, or {\"id\": …, \"how\": \"old_files\"}".into()),
        })
        .collect()
}

/// Files and bytes by last write in each of [`AGES`], beneath one folder.
#[derive(Debug, Default, PartialEq)]
struct Ages {
    files: [u64; AGES.len()],
    bytes: [u64; AGES.len()],
    /// Folders it couldn't list.
    unreadable: u64,
    /// Whether it walked everything before its time ran out.
    complete: bool,
}

/// Counts the files beneath `root` by last write, at `now` in seconds since 1970, each hard link
/// once, walking with `disk` (never following a link or crossing a volume) until `until`.
fn ages(disk: &dyn disk::Disk, root: &Path, now: i64, until: Instant) -> Result<Ages> {
    let mut ages = Ages::default();
    let mut linked = std::collections::HashSet::new();
    let complete = disk.walk_until(root, until, &mut |entry| match entry.kind {
        disk::EntryKind::Unreadable => ages.unreadable += 1,
        disk::EntryKind::File => {
            if entry.nlink > 1 && !linked.insert((entry.dev, entry.ino)) {
                return;
            }
            let days = (now - entry.mtime).max(0) / 86_400;
            let at = (AGES.iter())
                .position(|(_, upto)| upto.is_none_or(|upto| days < upto))
                .expect("the last bucket has no end");
            ages.files[at] += 1;
            ages.bytes[at] += entry.private;
        }
        _ => {}
    })?;
    ages.complete = complete;
    Ok(ages)
}

/// `bytes` in MiB under 1 GiB, else as `status::gib` gives it.
fn size(bytes: u64) -> String {
    if bytes < 1 << 30 {
        format!("{:.0} MiB", bytes as f64 / f64::from(1u32 << 20))
    } else {
        status::gib(bytes)
    }
}

/// The folder `path` names, absolute or `~/`, when it lies in a folder a scan walks.
fn in_roots(path: &str, home: &Path) -> std::result::Result<PathBuf, String> {
    let wanted = keep::absolute(path, home)
        .filter(|wanted| wanted.starts_with('/'))
        .map(PathBuf::from)
        .ok_or_else(|| format!("{path} isn't an absolute path or a ~/ path"))?;
    let roots = scan::roots(home);
    let inside = (roots.iter()).any(|root| {
        wanted.starts_with(root) || std::fs::canonicalize(root).is_ok_and(|r| wanted.starts_with(r))
    });
    if !inside {
        let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
        return Err(format!(
            "{} isn't in the folders Trubbish scans ({})",
            wanted.display(),
            roots.join(", ")
        ));
    }
    Ok(wanted)
}

fn age_breakdown(input: &Value) -> std::result::Result<Value, String> {
    let home = run::home()?;
    let root = in_roots(input["path"].as_str().unwrap_or_default(), &home)?;
    let disk = disk::choose(&home)?;
    let started = Instant::now();
    let ages = ages(
        &*disk,
        &root,
        Timestamp::now().as_second(),
        started + AGE_WALK,
    )?;
    let buckets: Vec<Value> = (AGES.iter().enumerate())
        .map(|(at, (name, _))| {
            json!({"last_written": name, "files": ages.files[at],
                   "frees": size(ages.bytes[at]), "frees_bytes": ages.bytes[at]})
        })
        .collect();
    let mut answer = json!({
        "path": root,
        "complete": ages.complete,
        "seconds": started.elapsed().as_secs(),
        "buckets": buckets,
        "files": ages.files.iter().sum::<u64>(),
        "frees": size(ages.bytes.iter().sum()),
        "unreadable_folders": ages.unreadable,
    });
    if !ages.complete {
        answer["partial"] = json!(format!(
            "Stopped after {} s: these count only the folders walked so far. Ask about a \
             folder inside it for a full count.",
            AGE_WALK.as_secs()
        ));
    }
    Ok(answer)
}

/// The newest memory reading for the agent: pressure, memory and swap, the Mac's CPU, and each
/// group with its CPU, how long it has used a full core, its verdict, and what may stop it.
fn memory_list(_: &Value) -> std::result::Result<Value, String> {
    let state = state::dir()?;
    let now = memory::now();
    let current = memory::fresh(&state, now)?;
    Ok(memory_report(&current, &memory::ring::read(&state), now))
}

fn memory_report(current: &memory::Current, lines: &[memory::ring::Line], now: i64) -> Value {
    let day = memory::ring::history(lines, now);
    let worst = day.iter().max_by_key(|point| (point.pressure, point.used));
    let groups: Vec<Value> = (current.groups.iter())
        .filter(|tracked| tracked.group.kind != MemoryKind::System || tracked.group.footprint > 0)
        .take(MEMORY_LIST)
        .map(|tracked| {
            let group = &tracked.group;
            let mut out = json!({
                "id": group.id,
                "kind": group.kind,
                "group": tracked.named(),
                "footprint": status::gib(group.footprint),
                "cpu_percent": group.cpu_percent,
                "idle": memory::duration_words(group.idle_seconds),
                "verdict": group.verdict.is,
                "reasons": group.verdict.reasons,
                "how": group.how,
                "may": stop_may(group.verdict.is),
                "processes": group.processes.iter().take(5).map(|process| json!({
                    "pid": process.pid, "name": process.name,
                    "footprint": status::gib(process.footprint),
                    "cpu_percent": process.cpu_percent,
                })).collect::<Vec<_>>(),
            });
            if group.busy_seconds > 0 {
                out["busy"] = json!(format!(
                    "{:.0}% CPU for {}",
                    group.cpu_percent,
                    memory::duration_words(group.busy_seconds)
                ));
            }
            out
        })
        .collect();
    json!({
        "read": status::local_seconds(current.sampled_at),
        "pressure": memory::stop::pressure_word(current.pressure),
        "cpu": if current.cpu_known {
            format!("{:.0}% of {} cores", current.cpu_percent, current.cores)
        } else {
            "unknown".to_string()
        },
        "used": status::gib(current.used),
        "total": status::gib(current.total),
        "compressed": status::gib(current.compressed),
        "swap": format!("{} of {}", status::gib(current.swap_used), status::gib(current.swap_total)),
        "worst_in_24_h": worst.map(|point| json!({
            "at": status::local_seconds(point.at),
            "pressure": memory::stop::pressure_word(point.pressure),
            "used": status::gib(point.used),
            "largest": point.top.as_ref().map(|top| format!("{}, {}", top.label, status::gib(top.footprint))),
        })),
        "groups": groups,
    })
}

/// Who may stop a group rated `is`: the agent's `memory_stop`, the user on a card, or no one.
fn stop_may(is: StopVerdict) -> Option<&'static str> {
    match is {
        StopVerdict::CanBeStopped => Some("memory_stop"),
        StopVerdict::CheckFirst => Some("propose"),
        StopVerdict::Never => None,
    }
}

fn memory_stop(input: &Value) -> std::result::Result<Value, String> {
    let ids: Vec<String> =
        serde_json::from_value(input["groups"].clone()).map_err(|error| error.to_string())?;
    memory::stop::ask(&ids)
}

fn clean_progress(_: &Value) -> std::result::Result<Value, String> {
    agent_clean::progress()
}

/// The tools `trubbish mcp` serves; eevee-chat adds `propose`.
pub fn served() -> Vec<Tool> {
    vec![
        Tool {
            name: "scan_now",
            description: "Asks the running Trubbish to scan the disk now, and returns once the \
                scan has started.",
            input_schema: json!({"type": "object", "additionalProperties": false}),
            run: scan_now,
        },
        Tool {
            name: "scan_progress",
            description: "Waits up to 30 s for a running scan to end. Says when the newest scan \
                ended and how many hours ago, or how far the running scan is (call it again to \
                keep waiting). Deletes nothing.",
            input_schema: json!({"type": "object", "additionalProperties": false}),
            run: scan_progress,
        },
        Tool {
            name: "free_space",
            description: "The disk's free, used, and total space now. Read it before a cleanup \
                and after, to say free space before and after. Deletes nothing.",
            input_schema: json!({"type": "object", "additionalProperties": false}),
            run: free_space,
        },
        Tool {
            name: "list_items",
            description: "Lists what the newest scan recognized, largest first: each item's ID \
                (its path, or a Docker ID such as docker:volume:app_db), kind, what deleting it \
                frees, verdict (Can be deleted, Check first, In use with why, Kept with why), \
                may (clean: your clean tool takes it; propose: the user confirms it on a card), \
                whether a command makes it again, and its size a day before; with when it \
                scanned and how many hours ago, the free space then, and the totals that can be deleted and to check first. view filters as \
                the page's list does; limit caps the items (50 by default).",
            input_schema: json!({"type": "object",
                "properties": {"view": view_schema(),
                               "limit": {"type": "integer", "minimum": 1, "maximum": 1000}},
                "additionalProperties": false}),
            run: list_items,
        },
        Tool {
            name: "item_tree",
            description: "The folders and files inside one item of the newest scan, given its ID \
                as list_items gives it, largest first, down to depth levels (3 by default): each \
                one's path, size, last write, and for a folder judged on its own its verdict and \
                may: clean (your clean tool takes that folder by its path), propose (the user \
                confirms it on a card), or null; and old_files, for the item or a folder held \
                back only by a recent write, what cleaning only its old files frees and keeps. \
                Use it to clean the unused parts of an item that is in use as a whole, such as \
                an old target/release while target/debug is being built, or the old files of a \
                target/debug written in the last day. Deletes nothing.",
            input_schema: json!({"type": "object",
                "properties": {"item": {"type": "string", "minLength": 1},
                               "depth": {"type": "integer", "minimum": 1, "maximum": 20}},
                "required": ["item"], "additionalProperties": false}),
            run: item_tree,
        },
        Tool {
            name: "holders",
            description: "The processes that hold one item of the newest scan now, or a folder \
                item_tree judges in one, given its ID or path: its in-use checks run again \
                against the processes now. Each with its pid, name, how it holds the item (works \
                in it or its project, holds a file, runs its tool), command, working folder, \
                whether that folder was deleted (folder_deleted) or its script's folder is \
                missing, as after a rename too (script_folder_missing), parent, and its group of \
                processes: memory, how long idle, verdict (can_be_stopped, check_first, never) \
                with why, and may: memory_stop (give stop_id, pid:<pid>, to your memory_stop), \
                propose (put stop_id on a memory:[…] card), or null. Any size of process, \
                including one memory_list doesn't list. Stops nothing.",
            input_schema: json!({"type": "object",
                "properties": {"item": {"type": "string", "minLength": 1}},
                "required": ["item"], "additionalProperties": false}),
            run: holders,
        },
        Tool {
            name: "recheck",
            description: "Runs the in-use checks of one item of the newest scan again now, given \
                its ID or a folder path item_tree judges in it, with every folder judged in that \
                item, and saves the new verdicts in the newest scan without scanning again: call \
                it after a process holding the item stopped, then clean by the new verdict. \
                Returns the folder's verdict before (was) and now, may (clean, propose, or null), \
                and old_files as list_items gives them. Sizes and last writes stay the scan's. \
                Deletes nothing.",
            input_schema: json!({"type": "object",
                "properties": {"item": {"type": "string", "minLength": 1}},
                "required": ["item"], "additionalProperties": false}),
            run: recheck,
        },
        Tool {
            name: "age_breakdown",
            description: "How old the files beneath one folder are: for a path in the folders \
                Trubbish scans (absolute or ~/), the files and what deleting them would free by \
                last write: under 1 day, 1 to 3, 3 to 7, 7 to 30, and over 30 days. Never \
                follows a link or crosses to another volume; stops after 20 s and says when its \
                counts are partial. Use it instead of a script to see how much of a folder is \
                old. Deletes nothing.",
            input_schema: json!({"type": "object",
                "properties": {"path": {"type": "string", "minLength": 1}},
                "required": ["path"], "additionalProperties": false}),
            run: age_breakdown,
        },
        Tool {
            name: "explain",
            description: "Explains one item of the newest scan, given its path or Docker ID: \
                its kind, size, verdict, why it is or isn't temporary, each in-use check's \
                result, and how a clean would remove it. A path inside an item explains that \
                item.",
            input_schema: json!({"type": "object",
                "properties": {"item": {"type": "string", "minLength": 1}},
                "required": ["item"], "additionalProperties": false}),
            run: explain,
        },
        Tool {
            name: "filter_view",
            description: "Switches the list on the user's page to a view: can_be_deleted, \
                check_first, unused (either), temporary, written_recently (held back only by a \
                recent write), or in_use (in use or kept). The user's checked items stay checked.",
            input_schema: json!({"type": "object", "properties": {"view": view_schema()},
                "required": ["view"], "additionalProperties": false}),
            run: filter_view,
        },
        Tool {
            name: "history",
            description: "The last 30 days of scans: without item, each scan's free and used \
                space and totals; with an item's path or Docker ID, what it would have freed \
                in each scan.",
            input_schema: json!({"type": "object",
                "properties": {"item": {"type": "string", "minLength": 1}},
                "additionalProperties": false}),
            run: history,
        },
        Tool {
            name: "keep",
            description: "Puts a path or Docker item on Trubbish's Keep list with why, so \
                Trubbish never offers it, anything inside it, or anything holding it for \
                cleaning. Deletes nothing.",
            input_schema: json!({"type": "object",
                "properties": {"path": {"type": "string", "minLength": 1},
                               "why": {"type": "string", "minLength": 1}},
                "required": ["path", "why"], "additionalProperties": false}),
            run: keep_tool,
        },
        Tool {
            name: "clean",
            description: "Cleans items yourself, given their IDs as list_items gives them, or \
                folders inside an item by their paths as item_tree gives them (its may: clean): \
                only build output and caches whose verdict is Can be deleted, which a command \
                makes again, such as a target/ or a node_modules. An item or folder whose \
                old_files list_items or item_tree gives, held back only by a recent write, goes \
                as {\"id\": its ID or path, \"how\": \"old_files\"}: only its files not written \
                within the recent-write window, newer ones staying. Trubbish checks each again just \
                before it goes, through the same sandboxed remover as the page's Clean, and \
                skips one something uses by then. It skips, saying why, anything Check first, In \
                use (but for old files, as above), or Kept, Docker's items, and anything the newest scan doesn't offer: propose \
                Check first items instead, for the user to confirm, including build output \
                Check first only because it was written recently, whose old files you may \
                still clean yourself. Returns once the clean ends, or \
                after 45 s with what it has done so far: what was removed, what was skipped and \
                why, what it freed, and free space before and after. The page shows the clean \
                as the agent's.",
            input_schema: json!({"type": "object",
                "properties": {"items": {"type": "array", "minItems": 1,
                                         "maxItems": agent_clean::MOST,
                                         "items": {"anyOf": [
                                             {"type": "string", "minLength": 1},
                                             {"type": "object",
                                              "properties": {
                                                  "id": {"type": "string", "minLength": 1},
                                                  "how": {"enum": ["whole", "old_files"]}},
                                              "required": ["id"],
                                              "additionalProperties": false}]}}},
                "required": ["items"], "additionalProperties": false}),
            run: clean_tool,
        },
        Tool {
            name: "clean_progress",
            description: "How far your last clean is, or once it ended what it removed, what \
                it skipped and why, and what it freed. Deletes nothing.",
            input_schema: json!({"type": "object", "additionalProperties": false}),
            run: clean_progress,
        },
        Tool {
            name: "memory_list",
            description: "What uses memory now, from Trubbish's reading of the last 10 s: \
                pressure (normal, warning, critical), memory used and swap, the Mac's CPU (cpu, \
                such as 31% of 12 cores, 100% a whole Mac), the worst moment of the last 24 \
                hours, and each group of processes (an app with its helpers, an agent session, \
                a build or test, a dev or language server, Docker's VM, the system), largest \
                first: its ID, footprint, CPU (100 a core), how long it has been idle, busy \
                (such as 100% CPU for 42 min) while it has used at least 80% of a core in every \
                sample, verdict (can_be_stopped, check_first, never) with why, how it goes (stop or \
                quit), and may: memory_stop (your memory_stop takes it), propose (the user \
                confirms it on a card), or null. Stops nothing.",
            input_schema: json!({"type": "object", "additionalProperties": false}),
            run: memory_list,
        },
        Tool {
            name: "memory_stop",
            description: "Stops groups yourself, given their IDs as memory_list gives them, or \
                as pid:<pid> the group a process is in, any size, such as a stop_id holders \
                gives: only leftovers rated can_be_stopped, such as a build an ended agent session \
                left running, a dev server idle for hours, or a process whose working folder \
                was deleted after what started it exited. Each gets SIGTERM, with every \
                process it started, and SIGKILL after 10 s if it still runs. Trubbish reads \
                memory again first and stops only groups that reading and the one before rate \
                can_be_stopped; it checks each again just before (the same process, the same \
                verdict) and skips one that changed. It skips, saying why, anything check_first or never: propose \
                check_first groups instead, for the user to confirm. Returns once the stop \
                ends, within about 15 s: what stopped, what was skipped and why, the memory \
                freed, and pressure before → after.",
            input_schema: json!({"type": "object",
                "properties": {"groups": {"type": "array", "minItems": 1,
                                          "maxItems": memory::stop::MOST,
                                          "items": {"type": "string", "minLength": 1}}},
                "required": ["groups"], "additionalProperties": false}),
            run: memory_stop,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_deletes_memory_stop_stops_and_each_schema_is_one() {
        let names: Vec<&str> = served().iter().map(|tool| tool.name).collect();
        assert_eq!(
            names,
            [
                "scan_now",
                "scan_progress",
                "free_space",
                "list_items",
                "item_tree",
                "holders",
                "recheck",
                "age_breakdown",
                "explain",
                "filter_view",
                "history",
                "keep",
                "clean",
                "clean_progress",
                "memory_list",
                "memory_stop"
            ]
        );
        for tool in served() {
            jsonschema::validator_for(&tool.input_schema).unwrap();
        }
    }

    #[test]
    fn memory_list_reports_cpu_and_busy_time() {
        use crate::memory::{Current, Tracked};
        use crate::page_types::{MemoryGroup, MemoryVerdict, StopHow};
        let now = 1_798_050_000;
        let tracked = |label: &str, cpu_percent, busy_seconds| Tracked {
            group: MemoryGroup {
                id: format!("other:{busy_seconds}:1"),
                kind: MemoryKind::Other,
                label: label.into(),
                where_: Some("~/repos/app-old".into()),
                footprint: 80 << 20,
                cpu_percent,
                idle_seconds: 0,
                busy_seconds,
                processes: Vec::new(),
                verdict: MemoryVerdict {
                    is: StopVerdict::CanBeStopped,
                    reasons: Vec::new(),
                },
                how: StopHow::Stop,
            },
            root_pid: 1,
            root_start: 1,
            bundle_id: None,
        };
        let mut current = Current {
            sampled_at: now - 5,
            cpu_percent: 31.0,
            cpu_known: true,
            cores: 12,
            groups: vec![
                tracked("node watch.js", 100.0, 42 * 60),
                tracked("node vite", 3.0, 0),
            ],
            ..Current::default()
        };
        let listed = memory_report(&current, &[], now);
        assert_eq!(listed["cpu"], "31% of 12 cores");
        assert_eq!(listed["groups"][0]["busy"], "100% CPU for 42 min");
        assert!(listed["groups"][1].get("busy").is_none(), "{listed}");
        current.cpu_known = false;
        current.cpu_percent = 0.0;
        assert_eq!(memory_report(&current, &[], now)["cpu"], "unknown");
    }

    /// A file last written `days` ago in `folder`, of `bytes` bytes.
    fn written(folder: &Path, name: &str, bytes: usize, days: u64) -> PathBuf {
        let path = folder.join(name);
        std::fs::write(&path, vec![1u8; bytes]).unwrap();
        let when = std::time::SystemTime::now() - Duration::from_secs(days * 86_400 + 60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();
        path
    }

    #[test]
    fn age_breakdown_counts_files_by_last_write_once_each_without_following_links() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("target");
        std::fs::create_dir_all(root.join("debug/deps")).unwrap();
        written(&root, "new.rlib", 4096, 0);
        written(&root.join("debug"), "two-days.rlib", 8192, 2);
        let old = written(&root.join("debug/deps"), "old.rlib", 16384, 40);
        // A hard link counts once; a link to a folder outside isn't followed.
        std::fs::hard_link(&old, root.join("debug/old-again.rlib")).unwrap();
        let outside = folder.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        written(&outside, "far.bin", 4096, 10);
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        let disk = disk::Direct::new(folder.path());
        let now = Timestamp::now().as_second();
        let until = Instant::now() + AGE_WALK;
        let found = ages(&disk, &root, now, until).unwrap();
        assert!(found.complete);
        assert_eq!(found.files, [1, 1, 0, 0, 1]);
        assert!(found.bytes[0] >= 4096 && found.bytes[1] >= 8192 && found.bytes[4] >= 16384);
        assert_eq!(found.bytes[2] + found.bytes[3], 0);

        // Past its time it lists nothing more and says so.
        let late = ages(&disk, &root, now, Instant::now()).unwrap();
        assert!(!late.complete);
        assert_eq!(late.files.iter().sum::<u64>(), 0);

        // Only a path in the scanned folders.
        let home = folder.path().join("home");
        std::fs::create_dir(&home).unwrap();
        assert!(
            in_roots("/etc", &home)
                .unwrap_err()
                .contains("isn't in the folders")
        );
        assert!(in_roots("docker:volume:x", &home).is_err());
        assert_eq!(in_roots("~/", &home).unwrap(), home.canonicalize().unwrap());
    }
}
