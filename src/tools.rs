//! Trubbish's actions as the chat agent's tools, which `trubbish mcp` serves over MCP to the
//! agent's CLI (eevee-chat's `tools::serve`, with its built-in `propose`), and which every CLI
//! runs without asking. They read the newest scan and the history, or ask for what the page's own
//! buttons do and deletes nothing: Scan now, a view of the list, and Keep, which only keeps an
//! item from being offered. There is no tool that cleans: the agent suggests items with
//! `propose`, target `select:<JSON array of item IDs>`, whose card's Add to selection checks
//! them on the page, and Clean, which Matt confirms in Prompting Time, is the only way anything
//! is deleted.
//!
//! The agent's CLI starts `trubbish mcp` in an environment of its own, so the command line names
//! the folders `trubbish run` uses (`chat::server`), which `mcp` sets as its own environment
//! before serving, so the tools find them as the actions do.

use std::path::PathBuf;

use eevee_chat::store::FileStore;
use eevee_chat::tools::{self, Tool};
use jiff::Timestamp;
use serde_json::{Value, json};

use crate::page_types::{AgentView, Item, ItemView, Verdict};
use crate::{Result, history, keep, run, scan, state, status};

/// The tool server's name, which names its tools to the agent, such as Claude's
/// `mcp__trubbish__explain`.
pub const SERVER: &str = "trubbish";

/// The most items `list_items` returns when the agent doesn't say.
const LIST_DEFAULT: u64 = 50;

/// `trubbish mcp --state-home <folder> --home <folder> --config-home <folder>`: serves the tools to
/// the CLI on stdin and stdout, for the chat its environment names (`EEVEE_CHAT_ID`), until stdin
/// ends.
pub fn serve(state_home: PathBuf, home: PathBuf, config_home: PathBuf) -> Result<()> {
    // SAFETY: `mcp` sets these before it starts any thread, and nothing else reads the
    // environment meanwhile.
    unsafe {
        std::env::set_var("XDG_STATE_HOME", state_home);
        std::env::set_var("HOME", home);
        std::env::set_var("XDG_CONFIG_HOME", config_home);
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

/// The verdict in words, such as `In use: cargo (process 41) works in it`.
fn verdict_words(item: &Item) -> String {
    match &item.verdict {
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
        "{said} A scan takes a minute or more; list_items reads it once it ends."
    )))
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
                "temporary": item.temporary,
                "why": item.why,
                "size_a_day_before": item.change.as_ref().and_then(|change| change.was).map(status::gib),
            })
        })
        .collect();
    let totals = history::totals(&scan.items);
    Ok(json!({
        "scanned": status::local(&scan.finished_at),
        "free": status::gib(scan.space.free),
        "can_be_deleted": status::gib(totals.can_be_deleted),
        "check_first": status::gib(totals.check_first),
        "items": items,
        "not_listed": shown.len().saturating_sub(limit),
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
    state::write_atomic(&path, &text)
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
        let Ok(scan) = scan::read(&path) else {
            continue;
        };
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
            name: "list_items",
            description: "Lists what the newest scan recognized, largest first: each item's ID \
                (its path, or a Docker ID such as docker:volume:app_db), kind, what deleting it \
                frees, verdict (Can be deleted, Check first, In use with why, Kept with why), \
                whether a command makes it again, and its size a day before; with the free \
                space and the totals that can be deleted and to check first. view filters as \
                the page's list does; limit caps the items (50 by default).",
            input_schema: json!({"type": "object",
                "properties": {"view": view_schema(),
                               "limit": {"type": "integer", "minimum": 1, "maximum": 1000}},
                "additionalProperties": false}),
            run: list_items,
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
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_tool_deletes_and_each_schema_is_one() {
        let names: Vec<&str> = served().iter().map(|tool| tool.name).collect();
        assert_eq!(
            names,
            [
                "scan_now",
                "list_items",
                "explain",
                "filter_view",
                "history",
                "keep"
            ]
        );
        for tool in served() {
            jsonschema::validator_for(&tool.input_schema).unwrap();
        }
    }
}
