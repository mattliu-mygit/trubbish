//! Trubbish's state folder, `$XDG_STATE_HOME/trubbish` (default `~/.local/state/trubbish`), and the
//! files in it that `trubbish run` and the actions share. Prompting Time watches the folder, tells
//! the page which files changed, and runs `status`.

use std::path::{Path, PathBuf};
use std::{fs, io};

/// The plugin's name, which names its state folder, and the file name of its start program
/// (`bin/trubbish`), which the command line of a running `trubbish run` holds.
pub const NAME: &str = "trubbish";
/// Written by `scan-now`; `trubbish run` removes it and scans.
pub const SCAN_NOW: &str = "scan-now";
/// Present while a scan runs: when it started, RFC 3339 in UTC.
pub const SCANNING: &str = "scanning";
/// While a scan runs, what it has counted so far (`scan_progress.rs`).
pub const SCAN_PROGRESS: &str = "scan-progress.json";
/// One JSON file per scan, `scans/<time>.json` (`scan.rs`), and `scans/history.jsonl`
/// (`history.rs`).
pub const SCANS: &str = "scans";
/// One line per scan of the last 30 days, in `scans/` (`history.rs`).
pub const HISTORY: &str = "history.jsonl";
pub const SETTINGS: &str = "settings.toml";
/// The ID of the chat the page shows (`chat.rs`); eevee-chat keeps the chats in `chats/`.
pub const CHAT: &str = "chat";
/// The answer to the chat's agent `chat-answer --print` saves for Prompting Time to show.
pub const CHAT_ANSWER: &str = "chat-answer-request.json";
/// The AI, model, and effort a new chat starts with, the last chosen (`chat.rs`).
pub const CHAT_CHOICE: &str = "chat-choice.json";
/// The view the agent's `filter_view` tool last switched the page's list to (`tools.rs`).
pub const AGENT_VIEW: &str = "agent-view.json";

pub fn dir() -> crate::Result<PathBuf> {
    prompting_time_plugin::state_dir(NAME)
        .ok_or_else(|| "can't find the state folder: set an absolute XDG_STATE_HOME or HOME".into())
}

/// Writes `text` to a temporary file beside `path`, then renames it over `path`, so a reader such
/// as Prompting Time never sees half of it.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let written = fs::write(&temporary, text).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}
