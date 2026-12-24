//! Trubbish's state folder, `$XDG_STATE_HOME/trubbish` (default `~/.local/state/trubbish`), and the
//! files in it that `trubbish run` and the actions share. Prompting Time watches the folder, tells
//! the page which files changed, and runs `status`. Each file is written whole, for its owner
//! alone (`eevee_os::fs::write_atomic` at `0o600`): Prompting Time reads them as the same user on
//! the Mac and as root on its cloud instance.

use std::path::PathBuf;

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
    eevee_os::dirs::state_dir(NAME, None)
        .map_err(|error| format!("can't find the state folder: {error}"))
}
