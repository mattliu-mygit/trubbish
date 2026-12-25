//! Trubbish, a Prompting Time plugin that shows what uses the disk: `trubbish run` is the start
//! command, and every other subcommand is one of the manifest's actions
//! (`prompting-time-plugin.json`).

mod agent_clean;
mod chat;
mod checks;
mod clean;
mod disk;
mod held;
mod history;
mod keep;
mod kinds;
mod memory;
mod page_types;
mod run;
mod scan;
mod scan_progress;
mod settings;
mod state;
mod status;
mod tools;

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use prompting_time_plugin::confirm::{self, Mode};
use prompting_time_plugin::{RUN_LOCK, run_lock};

use crate::page_types::ViewResponse;

/// A command's failure: the reason, which `main` prints on stderr, where Prompting Time shows it.
pub type Result<T> = std::result::Result<T, String>;

#[derive(Parser)]
#[command(
    name = "trubbish",
    about = "Trubbish, a Prompting Time plugin that shows what uses the disk"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Prompting Time's start command: holds the run lock and scans whenever `scan-now` asks (or
    /// the schedule, off by default), never as it starts, until SIGTERM, SIGINT, or SIGHUP.
    Run,
    /// Prints Prompting Time's status format 2.
    Status,
    /// Asks the running Trubbish to scan now.
    ScanNow,
    /// For the page: prints the newest scan as JSON, and whether Trubbish runs and scans.
    View,
    /// For the page: prints the running scan's progress as JSON.
    ScanProgress,
    /// Prints the settings as one JSON object.
    GetSettings,
    /// Checks and saves the settings to change, given as one JSON object, then prints them all.
    SaveSettings { settings: String },
    /// Says what Trubbish makes of an item in the newest scan: its kind, verdict, and each in-use
    /// check's result.
    Explain {
        /// The item's path or Docker ID, such as `docker:volume:app_db`.
        item: String,
    },
    /// For the page: prints what the newest scan lists in one item, at any depth, as JSON, each
    /// folder a clean may take on its own with its verdict.
    ItemTree {
        /// The item's path or Docker ID.
        item: String,
    },
    /// Runs the in-use checks of one item of the newest scan again now, or of the item holding a
    /// folder judged in one, saves the verdicts in that scan without scanning again, and prints
    /// the folder's verdict before and now as JSON.
    Recheck {
        /// The item's path, or a folder's in it.
        item: String,
    },
    /// Puts a path or Docker item on the Keep list, so Trubbish never offers it.
    Keep {
        path: String,
        /// Why to keep it, which the page shows.
        #[arg(long)]
        why: String,
    },
    /// Takes a path or Docker item off the Keep list `keep` writes.
    Unkeep { path: String },
    /// Cleans the items named, after Prompting Time's confirmation: `--print` saves the request
    /// and prints its fingerprint, `--expect <fingerprint>` hands it to the running Trubbish.
    Clean {
        /// Each item's path or Docker ID, from the newest scan.
        #[arg(required = true)]
        items: Vec<String>,
    },
    /// Asks the clean under way to stop once the item it's on is done.
    CleanStop,
    /// For the page: prints what uses memory, by group, with each group's verdict, as JSON.
    Memory,
    /// Stops the groups named, after Prompting Time's confirmation: `--print` saves the request
    /// and prints its fingerprint, `--expect <fingerprint>` stops them.
    MemoryStop {
        /// Each group's ID, from `memory`, or `pid:<pid>` for the group a process is in.
        #[arg(required = true)]
        groups: Vec<String>,
    },
    /// Prints the clean under way, or the last one until dismissed, as JSON.
    CleanProgress,
    /// Clears a finished clean's summary.
    CleanDismiss,
    /// Internal: the sandboxed remover a confirmed clean starts, on its saved request.
    #[command(hide = true)]
    Remove { request: std::path::PathBuf },
    /// Internal: serves Trubbish's tools over MCP to the chat's agent, which its CLI starts.
    #[command(hide = true)]
    Mcp {
        /// The folders `trubbish run` uses, which the agent's CLI may not pass on.
        #[arg(long)]
        state_home: PathBuf,
        #[arg(long)]
        home: PathBuf,
        #[arg(long)]
        config_home: PathBuf,
        /// `NAME=VALUE`, for each variable of `tools::FORWARDED` that `trubbish run` has.
        #[arg(long)]
        env: Vec<String>,
    },
    /// Prints the chat, by default the one the page shows, in eevee-chat's format; --item reads
    /// another without making it the current one. With --limit, --before, or --after, only a
    /// window of its items: the newest, the newest before a seq, or the oldest after one.
    ChatRead {
        #[arg(long)]
        item: Option<String>,
        /// The most items the window holds, 1 to 500; 80 when only --before or --after is given.
        #[arg(long)]
        limit: Option<usize>,
        /// Only items before this seq, as the page reads an older window from its oldest item's.
        #[arg(long, conflicts_with = "after")]
        before: Option<u64>,
        /// Only items after this seq.
        #[arg(long)]
        after: Option<u64>,
    },
    /// Prints a page of the chats as JSON, newest activity first, and the cursor of the next.
    ChatList {
        /// The most chats the page holds, 1 to 200.
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// The cursor a page's `next` gave, for the page after it.
        #[arg(long)]
        before: Option<String>,
        /// Only chats whose title holds this text, ignoring case.
        #[arg(long)]
        query: Option<String>,
    },
    /// Makes the chat <id> names the one the page shows and messages go to, and prints it.
    ChatOpen { id: String },
    /// Sends a message to the chat; with --new, or before the first chat, to a new chat, which
    /// runs --ai with --model and --effort, else the last AI, model, and effort chosen.
    ChatSend {
        #[arg(long)]
        item: Option<String>,
        #[arg(long)]
        new: bool,
        /// The new chat's AI: claude, codex, or devin.
        #[arg(long, requires = "new")]
        ai: Option<String>,
        /// The new chat's model, as its CLI's --model takes it.
        #[arg(long, requires = "ai")]
        model: Option<String>,
        /// The new chat's effort, such as high, on claude and codex.
        #[arg(long, requires = "ai")]
        effort: Option<String>,
        /// The tokens at which the new chat's agent compacts the conversation, such as 500000.
        #[arg(long, requires = "ai")]
        context_budget: Option<u32>,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Prints the models and efforts an AI (claude, codex, or devin) offers, as JSON; with
    /// --refresh, read from its CLI now.
    ChatChoices {
        #[arg(long)]
        refresh: bool,
        ai: String,
    },
    /// Chooses the chat's model, effort, and context budget (with --item) for its next message,
    /// and what a new chat starts with, given as JSON such as {"ai": "devin", "model": "..."}.
    ChatChoose {
        #[arg(long)]
        item: Option<String>,
        choice: String,
    },
    /// Stops the agent's turn and holds the queue.
    ChatStop {
        #[arg(long)]
        item: Option<String>,
    },
    /// Runs a queued message (--queue) or new text next, stopping the running turn for it.
    ChatSteer {
        #[arg(long)]
        item: Option<String>,
        #[arg(long)]
        queue: Option<String>,
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
    },
    /// Replaces the text of a queued message.
    ChatQueueEdit {
        #[arg(long)]
        item: Option<String>,
        #[arg(long)]
        queue: String,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Drops a queued message.
    ChatQueueRemove {
        #[arg(long)]
        item: Option<String>,
        #[arg(long)]
        queue: String,
    },
    /// Lets a queue Stop held go again.
    ChatQueueResume {
        #[arg(long)]
        item: Option<String>,
    },
    /// Prints what Prompting Time's storage helper holds for Trubbish, on its cloud instance.
    Held,
    /// Puts back what Prompting Time's storage helper holds as <held id>, after Prompting Time's
    /// confirmation.
    PutBack { held_id: String },
    /// Sets the chat_level setting, ask or auto, after Prompting Time's confirmation.
    ChatLevel {
        #[arg(value_parser = ["ask", "auto"])]
        level: String,
    },
    /// Answers the agent's approval (--option, with --guide or without) or question (--answer
    /// for each), after Prompting Time's confirmation.
    ChatAnswer {
        #[arg(long)]
        item: Option<String>,
        #[arg(long)]
        request: String,
        #[arg(long)]
        option: Option<String>,
        #[arg(long = "guide")]
        guidance: Option<String>,
        #[arg(long = "answer")]
        answers: Vec<String>,
    },
}

/// The actions Prompting Time confirms, whose arguments end with `--print` or `--expect
/// <fingerprint>` (`confirm::parse`).
const CONFIRMED: [&str; 5] = [
    "clean",
    "put-back",
    "memory-stop",
    "chat-level",
    "chat-answer",
];

fn main() -> ExitCode {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    // Prompting Time adds a confirm action's flag last; it comes off before clap reads the rest.
    let confirm = match args.get(1).and_then(|action| action.to_str()) {
        Some(action) if CONFIRMED.contains(&action) => {
            let Some(mut words) = (args.iter())
                .map(|arg| arg.to_str().map(str::to_owned))
                .collect::<Option<Vec<String>>>()
            else {
                return failed("an argument isn't UTF-8");
            };
            let mode = confirm::parse(&mut words);
            args = words.into_iter().map(OsString::from).collect();
            Some(mode)
        }
        _ => None,
    };
    let parsed = Cli::try_parse_from(&args);
    // `--help` explains a confirm action too, though it has no --print or --expect.
    if let Err(error) = &parsed
        && !error.use_stderr()
    {
        error.exit();
    }
    let mode = match confirm.transpose() {
        Ok(mode) => mode,
        Err(refusal) => return failed(&refusal.to_string()),
    };
    let result = match parsed.unwrap_or_else(|error| error.exit()).command {
        Command::Run => run::run(),
        Command::Status => status::print(),
        Command::ScanNow => run::scan_now().map(|said| println!("{said}")),
        Command::View => view(),
        Command::GetSettings => state::dir().and_then(|state| print_json(&settings::read(&state)?)),
        // chat_level can let the agent run commands without asking: only Matt changes it, through
        // the Settings tab or the chat's chip (`chat-level`), never the agent's shell.
        Command::SaveSettings { settings } if settings.contains("chat_level")
            && eevee_os::agent::started_by_agent() =>
        {
            Err("a chat's agent started this; only you change chat_level, in Settings or on the chat's chip".into())
        }
        // A chat_level saved, as the chat's chip saves ask, is the current chat's from its next
        // message too.
        Command::SaveSettings { settings } => state::dir().and_then(|state| {
            let saved = settings::save(&state, &settings)?;
            let changes: serde_json::Value = serde_json::from_str(&settings).unwrap_or_default();
            if changes.get("chat_level").is_some()
                && let Some(level) = saved["chat_level"].as_str()
            {
                chat::level_of_current(&state, level)?;
            }
            print_json(&saved)
        }),
        Command::Explain { item } => explain(&item).map(|text| print!("{text}")),
        Command::ItemTree { item } => item_tree(&item),
        Command::Recheck { item } => tools::rechecked(&item).map(|out| println!("{out}")),
        Command::Keep { path, why } => state::dir().and_then(|state| {
            let home = run::home()?;
            println!("{}", keep::add(&state, &home, &path, &why)?);
            Ok(())
        }),
        Command::Unkeep { path } => state::dir().and_then(|state| {
            let home = run::home()?;
            let shared = keep::shared_file(&home);
            println!("{}", keep::remove(&state, &home, &shared, &path)?);
            Ok(())
        }),
        Command::Clean { items } => {
            return confirmed(
                mode,
                |mode| clean::clean(&items, mode),
                "the items changed after you confirmed, such as a new scan; nothing was cleaned. Prompting Time shows the new request.",
            );
        }
        Command::Held => held::print(),
        Command::PutBack { held_id } => {
            return confirmed(
                mode,
                |mode| held::put_back(&held_id, mode),
                "what Prompting Time holds changed after you confirmed; nothing was put back. Prompting Time shows the new request.",
            );
        }
        Command::CleanStop => clean::stop(),
        Command::Memory => memory::print(),
        Command::MemoryStop { groups } => {
            return confirmed(
                mode,
                |mode| memory::stop::confirmed(&groups, mode),
                "the groups changed after you confirmed; nothing was stopped. Prompting Time shows the new request.",
            );
        }
        Command::CleanProgress => clean::print_progress(),
        Command::ScanProgress => scan_progress::print(),
        Command::CleanDismiss => clean::dismiss(),
        Command::Remove { request } => disk::remove_child(&request),
        Command::Mcp {
            state_home,
            home,
            config_home,
            env,
        } => tools::serve(state_home, home, config_home, &env),
        Command::ChatRead {
            item,
            limit,
            before,
            after,
        } => print_chat(chat::read(
            item.as_deref(),
            chat::window(limit, before, after),
        )),
        Command::ChatList {
            limit,
            before,
            query,
        } => chat::list(limit, before.as_deref(), query.as_deref()).map(|list| {
            println!(
                "{}",
                serde_json::to_string(&list).expect("a list of chats is JSON")
            );
        }),
        Command::ChatOpen { id } => print_chat(chat::open(&id)),
        Command::ChatSend {
            item,
            new,
            ai,
            model,
            effort,
            context_budget,
            text,
        } => (ai.as_deref().map(str::parse::<eevee_chat::choices::Ai>))
            .transpose()
            .map_err(|error| error.to_string())
            .and_then(|ai| {
                let with = ai.map(|ai| eevee_chat::choice::Choice {
                    ai,
                    model,
                    effort,
                    context_budget,
                });
                print_chat(chat::send(item.as_deref(), new, with, &text))
            }),
        Command::ChatChoices { refresh, ai } => chat::choices(&ai, refresh).map(|choices| {
            println!(
                "{}",
                serde_json::to_string(&choices).expect("a list is JSON")
            )
        }),
        Command::ChatChoose { item, choice } => print_chat(chat::choose(item.as_deref(), &choice)),
        Command::ChatStop { item } => print_chat(chat::stop(item.as_deref())),
        Command::ChatSteer { item, queue, text } => print_chat(chat::steer(
            item.as_deref(),
            queue.as_deref(),
            text.as_deref(),
        )),
        Command::ChatQueueEdit { item, queue, text } => {
            print_chat(chat::queue_edit(item.as_deref(), &queue, &text))
        }
        Command::ChatQueueRemove { item, queue } => {
            print_chat(chat::queue_remove(item.as_deref(), &queue))
        }
        Command::ChatQueueResume { item } => print_chat(chat::queue_resume(item.as_deref())),
        Command::ChatLevel { level } => {
            return confirmed(
                mode,
                |mode| chat::set_level(&level, mode),
                "the request changed after you confirmed; the level stays as it was.",
            );
        }
        Command::ChatAnswer {
            item,
            request,
            option,
            guidance,
            answers,
        } => {
            return confirmed(
                mode,
                |mode| {
                    chat::answer(
                        item.as_deref(),
                        &request,
                        option.as_deref(),
                        guidance.as_deref(),
                        answers,
                        mode,
                    )
                },
                "what the agent asks changed after you confirmed; nothing was answered.",
            );
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => failed(&reason),
    }
}

fn failed(reason: &str) -> ExitCode {
    eprintln!("trubbish: {reason}");
    ExitCode::FAILURE
}

/// Runs a confirm action in `mode`, the flag `main` took off its arguments, and when its request
/// changed after Matt confirmed it, says `changed` and exits 13, which has Prompting Time show the
/// new request.
fn confirmed(
    mode: Option<Mode>,
    action: impl FnOnce(&Mode) -> std::result::Result<(), clean::Error>,
    changed: &str,
) -> ExitCode {
    match action(&mode.expect("main takes a confirm action's flag off first")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(clean::Error::Refused(reason)) => failed(&reason),
        Err(clean::Error::Changed) => {
            eprintln!("trubbish: {changed}");
            ExitCode::from(confirm::CHANGED_EXIT as u8)
        }
    }
}

fn print_chat(chat: Result<page_types::ChatResponse>) -> Result<()> {
    println!("{}", serde_json::to_string(&chat?).expect("a chat is JSON"));
    Ok(())
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    println!("{value}");
    Ok(())
}

fn view() -> Result<()> {
    let state = state::dir()?;
    let running = run_lock::holder(&state, RUN_LOCK, state::NAME).is_some();
    let scanning_since = running
        .then(|| fs::read_to_string(state.join(state::SCANNING)).ok())
        .flatten()
        .map(|since| since.trim().to_owned());
    let mut scan = scan::newest_judged(&state, &run::home()?)?;
    if let Some(scan) = &mut scan {
        // Old files show where a clean offers to take them.
        let offered: Vec<bool> = (scan.items.iter())
            .map(|item| clean::old_files_offered(scan, &item.id).is_some())
            .collect();
        for (item, offered) in scan.items.iter_mut().zip(offered) {
            if !offered {
                item.old_files = None;
            }
        }
    }
    // Each item's parts are `item-tree`'s, which the page reads as a row opens.
    for item in scan.iter_mut().flat_map(|scan| &mut scan.items) {
        item.parts.clear();
    }
    let view = ViewResponse {
        format: 1,
        totals: scan.as_ref().map(|scan| history::totals(&scan.items)),
        history: history::read(&state)?,
        scan,
        running,
        scanning_since,
        // A file that isn't one is no view, as when it was never written.
        agent_view: fs::read_to_string(state.join(state::AGENT_VIEW))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok()),
    };
    println!("{}", serde_json::to_string(&view).expect("a view is JSON"));
    Ok(())
}

/// Such as `In use: written 11 h ago`, or `Check first · written recently: written 1 h ago — …`
/// when `cost` says what cleaning it costs (`clean::recent_cost`), as `explain` says a verdict.
fn verdict_words(verdict: &page_types::Verdict, cost: Option<String>) -> String {
    if let Some(cost) = cost {
        return format!("Check first · written recently: {cost}");
    }
    match verdict {
        page_types::Verdict::CanBeDeleted => "Can be deleted".to_string(),
        page_types::Verdict::CheckFirst => "Check first".to_string(),
        page_types::Verdict::InUse { reasons } => format!("In use: {}", reasons.join("; ")),
        page_types::Verdict::Kept { why } => format!("Kept: {why}"),
    }
}

/// `explain`'s line for what cleaning the old files of `id` would take, when a clean offers it.
fn old_files_words(out: &mut String, scan: &page_types::Scan, id: &str) {
    use std::fmt::Write;
    if let Ok(offer) = clean::old_files_offer(scan, id) {
        let _ = writeln!(
            out,
            "Clean old files ({}{id}): frees {} in {} files not written in the last {} h, keeps {} written since",
            clean::OLD_FILES,
            status::gib(offer.old.private),
            offer.old.files,
            offer.hours,
            status::gib(offer.kept)
        );
    }
}

fn item_tree(id: &str) -> Result<()> {
    let state = state::dir()?;
    let Some(scan) = scan::newest_judged(&state, &run::home()?)? else {
        return Err("Trubbish hasn't scanned yet".into());
    };
    let tree = scan::item_tree(&scan, id)?;
    println!("{}", serde_json::to_string(&tree).expect("a tree is JSON"));
    Ok(())
}

/// `explain <item>`: the item's kind, verdict, and checks from the newest scan, as text for Matt
/// and the agent (the `explain` tool). A path inside an item explains that item; a path no kind
/// recognizes says so.
fn explain(item: &str) -> Result<String> {
    use std::fmt::Write;
    let state = state::dir()?;
    let home = run::home()?;
    let Some(scan) = scan::newest_judged(&state, &home)? else {
        return Err("Trubbish hasn't scanned yet".into());
    };
    let wanted = keep::absolute(item, &home).ok_or_else(|| {
        format!("{item} isn't an absolute path, a ~/ path, or a Docker item's ID")
    })?;
    let found = scan
        .items
        .iter()
        .find(|item| item.id == wanted)
        .or_else(|| {
            scan.items
                .iter()
                .filter(|item| !item.id.starts_with("docker:"))
                .filter(|item| std::path::Path::new(&wanted).starts_with(&item.id))
                .max_by_key(|item| item.id.len())
        });
    let Some(found) = found else {
        return Ok(format!(
            "{wanted} is no item Trubbish recognized in its scan of {}, so it never offers it for cleaning.\n",
            status::local(&scan.finished_at)
        ));
    };
    let mut out = String::new();
    if let Some(part) = scan::part_of(found, &wanted) {
        let node = scan::node_at(&scan.roots, std::path::Path::new(&wanted));
        let _ = writeln!(
            out,
            "{wanted} is a folder in {}, judged on its own.\n",
            found.id
        );
        let _ = writeln!(
            out,
            "{} ({}) · frees {} · {} on disk · last written {}",
            found.label,
            found.kind,
            status::gib(node.map_or(0, |node| node.private)),
            status::gib(node.map_or(0, |node| node.blocks)),
            status::local_seconds(part.modified)
        );
        let _ = writeln!(
            out,
            "Verdict: {}",
            verdict_words(
                &part.verdict,
                clean::recent_cost(&part.verdict, part.written_recently.as_ref(), &part.in_use)
            )
        );
        old_files_words(&mut out, &scan, &wanted);
        let _ = writeln!(
            out,
            "Removed by: deleted file by file on its own, the rest of {} staying, only in a clean you confirm in Prompting Time",
            found.id
        );
        return Ok(out);
    }
    if found.id != wanted {
        let _ = writeln!(out, "{wanted} is inside {}.\n", found.id);
    }
    let kind = kinds::by_id(&found.kind);
    let _ = writeln!(out, "{}", found.name);
    let _ = writeln!(
        out,
        "{} ({}) · frees {} · {} on disk{}",
        found.label,
        found.kind,
        status::gib(found.private),
        status::gib(found.blocks),
        if found.modified > 0 {
            format!(" · last written {}", status::local_seconds(found.modified))
        } else {
            String::new()
        }
    );
    let _ = writeln!(
        out,
        "Verdict: {}",
        verdict_words(
            &found.verdict,
            clean::recent_cost(
                &found.verdict,
                found.written_recently.as_ref(),
                &found.checks
            )
        )
    );
    if found.id == wanted {
        old_files_words(&mut out, &scan, &wanted);
    }
    let _ = writeln!(
        out,
        "Temporary: {}, {}",
        if found.temporary { "yes" } else { "no" },
        found.why
    );
    let _ = writeln!(
        out,
        "Checks at the scan of {}:",
        status::local(&scan.finished_at)
    );
    for check in &found.checks {
        let word = if check.in_use { "in use" } else { "unused" };
        let _ = writeln!(out, "  {word:<6}  {}: {}", check.check, check.says);
    }
    if let Some(kind) = kind {
        let removal = if !disk::on_helper() {
            kind.removal(&found.id, &home)
        } else if found.id.starts_with('/') && kind.if_unused == page_types::Verdict::CanBeDeleted {
            "deleted by Prompting Time's storage helper".into()
        } else {
            "nothing on Prompting Time's cloud instance yet, where Trubbish cleans only Can be deleted folders".into()
        };
        let _ = writeln!(
            out,
            "Removed by: {removal}, only in a clean you confirm in Prompting Time"
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    /// The variables eevee-os reads for Trubbish, whose names Trubbish's code never spells.
    const READ_BY_EEVEE_OS: [&str; 2] = ["XDG_STATE_HOME", "XDG_CACHE_HOME"];

    /// Each `.rs` file under `folder`, read.
    fn sources(folder: &Path) -> Vec<String> {
        let mut texts = Vec::new();
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                texts.extend(sources(&path));
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                texts.push(fs::read_to_string(&path).unwrap());
            }
        }
        texts
    }

    /// examples/README.md's Environment table names every variable Trubbish reads by name but its
    /// tests' `TRUBBISH_…` ones, and each it names is one Trubbish, or eevee-os for it, reads.
    #[test]
    fn the_examples_name_every_variable_trubbish_reads() {
        let readme = include_str!("../examples/README.md");
        let table: Vec<&str> = (readme.split("## Environment").nth(1).unwrap().lines())
            .skip_while(|line| !line.starts_with("| `"))
            .take_while(|line| line.starts_with('|'))
            .flat_map(|row| row.split('|').nth(1).unwrap().split(','))
            .map(|name| name.trim().trim_matches('`'))
            .collect();
        let src = sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).join("\n");
        let mut read: Vec<&str> = (src.split("var_os(\"").skip(1))
            .chain(src.split("var(\"").skip(1))
            .filter_map(|after| after.split_once('"').map(|(name, _)| name))
            .chain(crate::tools::FORWARDED)
            .filter(|name| !name.starts_with("TRUBBISH_"))
            .collect();
        read.sort_unstable();
        read.dedup();
        for name in &read {
            assert!(
                table.contains(name),
                "examples/README.md doesn't name {name}"
            );
        }
        for name in &table {
            assert!(
                read.contains(name) || READ_BY_EEVEE_OS.contains(name),
                "Trubbish doesn't read {name}, which examples/README.md names"
            );
        }
    }
}
