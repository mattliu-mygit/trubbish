//! Trubbish, a Prompting Time plugin that shows what uses the disk: `trubbish run` is the start
//! command, and every other subcommand is one of the manifest's actions
//! (`prompting-time-plugin.json`).

mod checks;
mod clean;
mod disk;
mod history;
mod keep;
mod kinds;
mod page_types;
mod run;
mod scan;
mod settings;
mod signals;
mod state;
mod status;

use std::fs;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use prompting_time_plugin::run_lock;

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
    /// Prompting Time's start command: holds the run lock, scans once, then scans whenever
    /// `scan-now` asks, until SIGTERM, SIGINT, or SIGHUP.
    Run,
    /// Prints Prompting Time's status format 2.
    Status,
    /// Asks the running Trubbish to scan now.
    ScanNow,
    /// For the page: prints the newest scan as JSON, and whether Trubbish runs and scans.
    View,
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
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
    /// Asks the clean under way to stop once the item it's on is done.
    CleanStop,
    /// Prints the clean under way, or the last one until dismissed, as JSON.
    CleanProgress,
    /// Clears a finished clean's summary.
    CleanDismiss,
    /// Internal: the sandboxed remover a confirmed clean starts, on its saved request.
    #[command(hide = true)]
    Remove { request: std::path::PathBuf },
}

/// `--print` or `--expect <fingerprint>`, one of which Prompting Time always passes, spelled out in
/// full.
#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct ConfirmFlags {
    /// Save the request for Prompting Time's confirmation and print its fingerprint; clean nothing.
    #[arg(long)]
    print: bool,
    /// Clean, if the request built now has this fingerprint.
    #[arg(long, value_name = "FINGERPRINT")]
    expect: Option<String>,
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Run => run::run(),
        Command::Status => status::print(),
        Command::ScanNow => run::scan_now(),
        Command::View => view(),
        Command::GetSettings => state::dir().and_then(|state| print_json(&settings::read(&state)?)),
        Command::SaveSettings { settings } => {
            state::dir().and_then(|state| print_json(&settings::save(&state, &settings)?))
        }
        Command::Explain { item } => explain(&item),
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
        Command::Clean { items, confirm } => {
            let mode = match confirm.expect {
                Some(fingerprint) => prompting_time_plugin::confirm::Mode::Expect(fingerprint),
                None => prompting_time_plugin::confirm::Mode::Print,
            };
            match clean::clean(&items, &mode) {
                Ok(()) => Ok(()),
                Err(clean::Error::Refused(reason)) => Err(reason),
                Err(clean::Error::Changed) => {
                    eprintln!(
                        "trubbish: the items changed after you confirmed, such as a new scan; nothing was cleaned. Prompting Time shows the new request."
                    );
                    return ExitCode::from(prompting_time_plugin::confirm::CHANGED_EXIT as u8);
                }
            }
        }
        Command::CleanStop => clean::stop(),
        Command::CleanProgress => clean::print_progress(),
        Command::CleanDismiss => clean::dismiss(),
        Command::Remove { request } => disk::remove_child(&request),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("trubbish: {reason}");
            ExitCode::FAILURE
        }
    }
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    println!("{value}");
    Ok(())
}

fn view() -> Result<()> {
    let state = state::dir()?;
    let running = run_lock::holder(&state, state::NAME).is_some();
    let scanning_since = running
        .then(|| fs::read_to_string(state.join(state::SCANNING)).ok())
        .flatten()
        .map(|since| since.trim().to_owned());
    let scan = scan::newest_judged(&state, &run::home()?)?;
    let view = ViewResponse {
        format: 1,
        totals: scan.as_ref().map(|scan| history::totals(&scan.items)),
        history: history::read(&state)?,
        scan,
        running,
        scanning_since,
    };
    println!("{}", serde_json::to_string(&view).expect("a view is JSON"));
    Ok(())
}

/// `explain <item>`: the item's kind, verdict, and checks from the newest scan, as text for Matt
/// and the agent. A path inside an item explains that item; a path no kind recognizes says so.
fn explain(item: &str) -> Result<()> {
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
        println!(
            "{wanted} is no item Trubbish recognized in its scan of {}, so it never offers it for cleaning.",
            status::local(&scan.finished_at)
        );
        return Ok(());
    };
    if found.id != wanted {
        println!("{wanted} is inside {}.\n", found.id);
    }
    let kind = kinds::by_id(&found.kind);
    println!("{}", found.name);
    println!(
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
    let verdict = match &found.verdict {
        page_types::Verdict::CanBeDeleted => "Can be deleted".to_string(),
        page_types::Verdict::CheckFirst => "Check first".to_string(),
        page_types::Verdict::InUse { reasons } => format!("In use: {}", reasons.join("; ")),
        page_types::Verdict::Kept { why } => format!("Kept: {why}"),
    };
    println!("Verdict: {verdict}");
    println!(
        "Temporary: {}, {}",
        if found.temporary { "yes" } else { "no" },
        found.why
    );
    println!(
        "Checks at the scan of {}:",
        status::local(&scan.finished_at)
    );
    for check in &found.checks {
        let word = if check.in_use { "in use" } else { "unused" };
        println!("  {word:<6}  {}: {}", check.check, check.says);
    }
    if let Some(kind) = kind {
        println!(
            "Removed by: {}, only in a clean you confirm in Prompting Time",
            kind.removal(&found.id, &home)
        );
    }
    Ok(())
}
