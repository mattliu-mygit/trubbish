//! Trubbish, a Prompting Time plugin that shows what uses the disk: `trubbish run` is the start
//! command, and every other subcommand is one of the manifest's actions
//! (`prompting-time-plugin.json`).

mod disk;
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
    let view = ViewResponse {
        format: 1,
        scan: scan::newest(&state)?,
        running,
        scanning_since,
    };
    println!("{}", serde_json::to_string(&view).expect("a view is JSON"));
    Ok(())
}
