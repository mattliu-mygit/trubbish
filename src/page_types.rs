//! The JSON the page's actions print (`view`), which is also what each scan file holds, and its
//! TypeScript types, which the page imports from page/src/api.gen.ts. ts-rs renders them from the
//! same types the actions print, so the page's types follow the output; the test below fails when
//! api.gen.ts is stale, and `TRUBBISH_WRITE_PAGE_TYPES=1 cargo test --bin trubbish page_types` (the
//! page's `npm run generate:types`) rewrites it.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::disk::Space;

/// `view`: the newest scan, its totals, the last 30 days of scans, and whether Trubbish runs and
/// scans now.
#[derive(Serialize, TS)]
pub struct ViewResponse {
    #[ts(type = "1")]
    pub format: u32,
    /// None before the first scan.
    pub scan: Option<Scan>,
    /// The newest scan's totals by verdict, the Keep list applied as it is now; None before the
    /// first scan.
    pub totals: Option<Totals>,
    /// One line per scan of the last 30 days, oldest first, for the chart.
    pub history: Vec<HistoryLine>,
    /// Whether `trubbish run` runs, so Scan now can work.
    pub running: bool,
    /// When the scan that runs now started, RFC 3339; None when none runs.
    pub scanning_since: Option<String>,
    /// The view the chat's agent last switched the page's list to (its `filter_view` tool); None
    /// when it never has.
    pub agent_view: Option<AgentView>,
}

/// A view of the items: a filter over the one list, so an item can be in several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ItemView {
    /// Temporary, and nothing uses it.
    CanBeDeleted,
    /// It holds your work, or a command makes it again but it was written recently, and nothing
    /// else uses it.
    CheckFirst,
    /// Nothing uses it: Can be deleted or Check first.
    Unused,
    /// A command makes it again, used or not.
    Temporary,
    /// Only a recent write, within the Written recently setting's window, holds it back
    /// (`Item::written_recently`): In use, or Check first for what a command makes again.
    WrittenRecently,
    /// In use, such as by a process, a lock, a container, or work git holds nowhere else, or on
    /// the Keep list.
    InUse,
}

impl ItemView {
    /// Whether the view shows `item`.
    pub fn shows(self, item: &Item) -> bool {
        match self {
            ItemView::CanBeDeleted => item.verdict == Verdict::CanBeDeleted,
            ItemView::CheckFirst => item.verdict == Verdict::CheckFirst,
            ItemView::Unused => matches!(item.verdict, Verdict::CanBeDeleted | Verdict::CheckFirst),
            ItemView::Temporary => item.temporary,
            ItemView::WrittenRecently => item.written_recently.is_some(),
            ItemView::InUse => {
                matches!(item.verdict, Verdict::InUse { .. } | Verdict::Kept { .. })
                    && item.written_recently.is_none()
            }
        }
    }
}

/// The view the chat's agent switched the page's list to, and when, RFC 3339; the page switches
/// when `at` changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentView {
    pub view: ItemView,
    pub at: String,
}

/// `chat-read`, and what every other chat action prints: the chat the page shows (`chat.rs`).
#[derive(Serialize, TS)]
pub struct ChatResponse {
    #[ts(type = "1")]
    pub format: u32,
    /// Its ID, 32 hex digits; None before the first message.
    pub chat_id: Option<String>,
    /// The AI it runs: `claude`, `codex`, or `devin`.
    #[ts(type = "ChatAi | null")]
    pub ai: Option<String>,
    /// The model it runs, as its CLI's `--model` takes it, such as `claude-opus-5-5-medium-fast`;
    /// None is the CLI's default.
    pub model: Option<String>,
    /// Its effort, such as `high`, on Claude Code and Codex; None is the CLI's default.
    pub effort: Option<String>,
    /// The tokens at which its agent compacts the conversation, as chosen; None is the default
    /// (500k on a model whose window is 1M or more, else the CLI's own).
    pub context_budget: Option<u32>,
    /// What a new chat starts with: the last AI, model, effort, and context budget chosen, else
    /// Devin.
    pub next: ChatChoice,
    /// The level the chat's agent runs at, which the composer's chip shows: the chat's own, or
    /// before a chat the `chat_level` setting, None while settings.toml can't be read.
    #[ts(type = "\"ask\" | \"auto\" | null")]
    pub level: Option<String>,
    /// The chat in eevee-chat's format, which solid-ditto's AgentChat draws, with the window of
    /// items read (eevee-chat's `ChatWindow`): `chat-read` without a window holds them all, from
    /// seq 0; every other chat action holds the newest. The agent's words come from what it read
    /// on the disk, so the page draws them with solid-ditto's Markdown, which renders no HTML, no
    /// images, and only http(s) links.
    #[ts(type = "ChatWindow | null")]
    pub chat: Option<eevee_chat::format::ChatWindow>,
}

/// An AI, model, effort, and context budget for a chat (`chat.rs`), as `chat-choose` takes it.
#[derive(Serialize, TS)]
pub struct ChatChoice {
    #[ts(type = "ChatAi")]
    pub ai: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context_budget: Option<u32>,
}

impl From<eevee_chat::choice::Choice> for ChatChoice {
    fn from(choice: eevee_chat::choice::Choice) -> Self {
        ChatChoice {
            ai: choice.ai.name().to_owned(),
            model: choice.model,
            effort: choice.effort,
            context_budget: choice.context_budget,
        }
    }
}

/// One scan, as `scans/<time>.json` holds it.
#[derive(Serialize, Deserialize, TS)]
pub struct Scan {
    #[ts(type = "1")]
    pub format: u32,
    /// RFC 3339.
    pub started_at: String,
    pub finished_at: String,
    /// The home folder's volume, as the scan ended.
    pub space: Space,
    /// Items smaller than this, in bytes, both in what deleting them frees and on disk, are
    /// counted in their folder and not listed.
    #[ts(type = "number")]
    pub smallest: u64,
    /// The Written recently setting the scan's checks used, in hours, which judging the scan again
    /// with the Keep list as it is now needs (`scan::newest_judged`); the page reads
    /// `Item::written_recently` instead.
    #[ts(skip)]
    pub recent_hours: u32,
    /// Each folder scanned, such as the home folder and the temporary folder.
    pub roots: Vec<Node>,
    /// The items Trubbish recognized, each with its verdict and why, largest first. The page's
    /// views filter this one list.
    pub items: Vec<Item>,
    /// What kept part of the scan from running, such as a root that isn't there.
    pub problems: Vec<String>,
}

/// Something Trubbish recognized, such as a Rust `target/` folder, a git worktree, or a Docker
/// volume, with what the in-use checks found and the verdict they give.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Item {
    /// Its path, or for Docker `docker:volume:<name>`, `docker:image:<id>`, or
    /// `docker:build-cache`. `explain` and `keep` take it.
    pub id: String,
    /// What the page shows: the path, or such as `Docker volume app_db`.
    pub name: String,
    /// The kind's ID in Trubbish's table, such as `cargo-target`.
    pub kind: String,
    /// Such as `Rust build output`.
    pub label: String,
    /// What deleting it would free, in bytes, as `Node::private` counts.
    #[ts(type = "number")]
    pub private: u64,
    #[ts(type = "number")]
    pub blocks: u64,
    /// When anything in it was last written, seconds since 1970; for a Docker image when it was
    /// made, for the build cache when a build last used it, and 0 for a volume.
    #[ts(type = "number")]
    pub modified: i64,
    /// A command can make it again, such as `cargo build` for `target/`, so once nothing uses it it
    /// can be deleted. Otherwise it holds your work and is at most Check first.
    pub temporary: bool,
    /// Why it is or isn't temporary, such as `cargo build makes it again`.
    pub why: String,
    pub verdict: Verdict,
    /// Set when only a recent write holds it back, each check that found it in use, its own or one
    /// of an item inside it, being the recent-write check: In use for a kind holding work, Check
    /// first for one a command makes again (`checks::judge`). None otherwise.
    #[ts(optional = nullable)]
    pub written_recently: Option<WrittenRecently>,
    /// Each in-use check and what it found, in the kind's order.
    pub checks: Vec<CheckResult>,
    /// Its size in the scan nearest 24 hours before this one; None when no scan 12 to 36 hours
    /// before this one is kept.
    pub change: Option<Change>,
    /// For a kind whose folders may go on their own (`kinds::Kind::parts`), each folder the
    /// scan's tree lists in it, at any depth, judged alone. `view` leaves them out, to keep the
    /// page's read small; `item-tree` prints them in the item's tree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(skip)]
    pub parts: Vec<Part>,
    /// For a kind whose old files may go alone (`kinds::Kind::old_files`), the files in it last
    /// written before the recent-write window as the scan began, when it holds any. `view` keeps it
    /// only where a clean offers to take them (`clean::old_files_offered`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub old_files: Option<OldFiles>,
}

/// The files in a folder last written before the scan's recent-write window: what cleaning its
/// old files (`clean::How::OldFiles`) frees by the scan, and how many files that is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct OldFiles {
    #[ts(type = "number")]
    pub private: u64,
    #[ts(type = "number")]
    pub files: u64,
}

/// A folder in an item that a clean may take on its own, judged by the item's kind's checks run
/// on it alone (`checks::judge_parts`). Its sizes are its node's in the scan's tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// Its path below the item, such as `debug/deps`.
    pub path: String,
    /// When anything in it was last written, seconds since 1970, as its node says.
    pub modified: i64,
    /// The checks that found it in use; those that found nothing aren't kept, which keeps the scan
    /// file small.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_use: Vec<CheckResult>,
    pub verdict: Verdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_recently: Option<WrittenRecently>,
    /// Its old files, as `Item::old_files`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_files: Option<OldFiles>,
}

/// `item-tree <id>`: what the scan's tree lists in one item, at any depth, each folder a clean
/// may take on its own with its verdict.
#[derive(Serialize, TS)]
pub struct ItemTreeResponse {
    #[ts(type = "1")]
    pub format: u32,
    /// The item's ID.
    pub id: String,
    /// Why no folder in it goes on its own, such as `Trubbish cleans Git worktree only whole`;
    /// None when its folders are judged alone.
    pub whole_only: Option<String>,
    /// The item's node, its children what the tree lists in it; None when the tree doesn't list
    /// it, as for Docker's items.
    pub tree: Option<TreeNode>,
}

/// A folder or file in an item's tree (`ItemTreeResponse`).
#[derive(Serialize, TS)]
pub struct TreeNode {
    /// Its path, which a clean takes as the part's ID.
    pub path: String,
    pub name: String,
    pub kind: NodeKind,
    #[ts(type = "number")]
    pub private: u64,
    #[ts(type = "number")]
    pub blocks: u64,
    #[ts(type = "number")]
    pub files: u64,
    #[ts(type = "number")]
    pub modified: i64,
    /// Its verdict, for a folder judged alone: a part of the item, or an item of its own inside
    /// it, such as a worktree's `target/`. None for a file, the item itself, and a folder only
    /// the whole item takes.
    pub verdict: Option<Verdict>,
    pub written_recently: Option<WrittenRecently>,
    /// Its files not written within the recent-write window, when a clean offers to take them
    /// while newer ones stay (`clean::old_files_offered`); None otherwise.
    pub old_files: Option<OldFiles>,
    /// What's in it at or above the scan's `smallest`, largest first.
    pub children: Vec<TreeNode>,
}

/// When an item that only a recent write holds back will be offered (In use) or Can be deleted
/// (Check first).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WrittenRecently {
    /// When nothing in it is newer than the window, seconds since 1970: its last write, or the
    /// last of the items inside it that are written recently, plus the window. A scan after this
    /// offers it, unless it is written again.
    #[ts(type = "number")]
    pub offered_from: i64,
    /// The window, in hours: the Written recently setting (`recent_hours`) the scan used.
    pub hours: u32,
}

/// An item's size in an earlier scan (`history.rs`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Change {
    /// When that scan finished, RFC 3339.
    pub since: String,
    /// What the item would have freed then, in bytes; None when that scan didn't list it, being
    /// new or under the size floor.
    #[ts(type = "number | null")]
    pub was: Option<u64>,
}

/// What a scan's items would free, by verdict, each byte counted once (`history::totals`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Totals {
    #[ts(type = "number")]
    pub can_be_deleted: u64,
    #[ts(type = "number")]
    pub check_first: u64,
}

/// One scan in `scans/history.jsonl`: the disk's free and used bytes and its totals as it ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct HistoryLine {
    /// When the scan finished, RFC 3339.
    pub at: String,
    #[ts(type = "number")]
    pub free: u64,
    #[ts(type = "number")]
    pub used: u64,
    #[serde(flatten)]
    #[ts(flatten)]
    pub totals: Totals,
}

/// What Trubbish makes of an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Verdict {
    /// Temporary, and no check found it in use.
    CanBeDeleted,
    /// It holds your work, and no check found it in use.
    CheckFirst,
    /// A check found it in use: each reason, such as `uv (process 4120) holds .lock`.
    InUse { reasons: Vec<String> },
    /// On the Keep list, with the reason given there.
    Kept { why: String },
}

/// One in-use check's result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CheckResult {
    /// Such as `processes`, `recent_writes`, `unsaved_git`, `tool`, or `containers`.
    pub check: String,
    pub in_use: bool,
    /// What it found, such as `last written 3 h ago` or `no process works in it or holds a file in it`.
    pub says: String,
}

/// A folder or a file, with everything beneath it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Node {
    /// A root's absolute path, else the file name.
    pub name: String,
    pub kind: NodeKind,
    /// What deleting it would free, in bytes: on APFS, leaving out blocks shared with clones and
    /// snapshots; hard links counted once in the whole scan.
    #[ts(type = "number")]
    pub private: u64,
    /// What it takes on disk, in bytes, as `du` counts: every clone in full.
    #[ts(type = "number")]
    pub blocks: u64,
    /// The files, links, and others beneath it, hard links counted once.
    #[ts(type = "number")]
    pub files: u64,
    /// The newest modification time of anything in it, seconds since 1970.
    #[ts(type = "number")]
    pub modified: i64,
    /// Trubbish couldn't list it, so its sizes leave out what's in it.
    pub unreadable: bool,
    /// Folders in it go deeper than Prompting Time's storage helper measures (256 folders), so its
    /// sizes leave out what's below that.
    pub measured_short: bool,
    /// What's in it at or above the scan's `smallest`, and every folder it couldn't read, largest
    /// first.
    pub children: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Folder,
    File,
}

/// `scan-progress`: the running scan's progress, read again as Trubbish rewrites it, at most once a
/// second.
#[derive(Serialize, TS)]
pub struct ScanProgressResponse {
    #[ts(type = "1")]
    pub format: u32,
    /// None when no scan runs, or it hasn't written its progress yet.
    pub progress: Option<ScanProgress>,
}

/// What a running scan has counted so far, `scan-progress.json` in the state folder
/// (`scan_progress.rs`). There is no total: a scan learns how much there is by counting it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ScanProgress {
    /// RFC 3339.
    pub started_at: String,
    pub step: ScanStep,
    /// The folder being walked, such as the home folder; None once the walk is done.
    pub root: Option<String>,
    /// Folders and files seen so far, a hard-linked file once.
    #[ts(type = "number")]
    pub folders: u64,
    #[ts(type = "number")]
    pub files: u64,
    /// What they take on disk so far, in bytes.
    #[ts(type = "number")]
    pub bytes: u64,
    /// How long the scan had run when this was written.
    #[ts(type = "number")]
    pub elapsed_seconds: u64,
    /// When each step so far started, the first walking and the last `step`.
    pub steps: Vec<ScanStepStart>,
    /// The folder being read now, from the home folder, such as `~/repos/app/src`; None outside
    /// the walk.
    pub current: Option<String>,
    /// Files counted per second over the last few seconds; 0 outside the walk.
    #[ts(type = "number")]
    pub files_per_second: u64,
    /// The disk map so far: the folders in each root that the walk finished, each with the
    /// largest finished folders in it, and each folder it's still walking as a busy tile with
    /// what it has counted so far. At most about 150 tiles in all (`scan_progress::MAX_TILES`).
    pub tiles: Vec<ScanTile>,
    /// What the scan has seen, oldest first: at most the last 50 (`scan_progress::MAX_LOG`).
    pub log: Vec<ScanLogLine>,
}

/// What a running scan does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ScanStep {
    /// Walking the folders, counting what they hold.
    Walking,
    /// Checking what uses each item it recognized: processes, git, Docker.
    Checking,
    /// Saving the scan and its line in the history.
    Saving,
}

/// When a step of a running scan started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ScanStepStart {
    pub step: ScanStep,
    /// RFC 3339.
    pub at: String,
    /// How long the scan had run when the step started.
    #[ts(type = "number")]
    pub after_seconds: u64,
}

/// A folder on a running scan's disk map: a folder in a root, with the largest folders in it, or
/// the smaller folders in a root folded together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ScanTile {
    /// From the home folder, such as `~/repos` or `/private/tmp/build`; for `rest`, the root's.
    pub path: String,
    /// Stands for the `folded` smaller folders in the root `path`, not for a folder of its own.
    pub rest: bool,
    #[ts(type = "number")]
    pub private: u64,
    #[ts(type = "number")]
    pub blocks: u64,
    #[ts(type = "number")]
    pub files: u64,
    /// Still being walked: its sizes are what it has counted so far.
    pub busy: bool,
    /// The folders it stands for beyond `children`: the smaller folders in it, counted in its
    /// sizes and left out of `children`, or a root's tile's folders.
    #[ts(type = "number")]
    pub folded: u64,
    /// The largest folders in it the walk finished, without children of their own; what they
    /// leave of its sizes is its files and the smaller folders.
    pub children: Vec<ScanTile>,
}

/// One thing a running scan saw, such as a folder it finished or an item it checked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ScanLogLine {
    /// RFC 3339, to the second.
    pub at: String,
    pub text: String,
}

/// `clean-progress`: the clean under way, or the last one until its summary is dismissed.
#[derive(Serialize, TS)]
pub struct CleanProgressResponse {
    pub cleaning: Option<Cleaning>,
}

/// A confirmed clean, as `trubbish run` works through it (`clean.rs`): `clean/progress.json` in
/// the state folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Cleaning {
    /// RFC 3339.
    pub started_at: String,
    /// None while it runs.
    pub finished_at: Option<String>,
    /// `clean-stop` asked it to stop: it ends once the item it's on is done, and the rest stay.
    pub stopping: bool,
    /// The volume's free bytes before the clean and after it (`statfs`): what it freed is the
    /// difference, which a Trash move frees only once the Trash is emptied.
    #[ts(type = "number | null")]
    pub free_before: Option<u64>,
    #[ts(type = "number | null")]
    pub free_after: Option<u64>,
    /// Why the whole clean couldn't run or ended early, such as no sandbox for the remover.
    pub problem: Option<String>,
    /// The confirmed items, in the order they go; for the agent's clean, then what it asked for
    /// that it may not clean itself, each skipped saying why.
    pub items: Vec<CleaningItem>,
    /// The chat's agent cleaned these with its `clean` tool, which takes only Can be deleted build
    /// output and caches, rather than Matt confirming them.
    pub by_agent: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct CleaningItem {
    pub id: String,
    pub name: String,
    /// What deleting it frees, by the scan Matt confirmed.
    #[ts(type = "number")]
    pub private: u64,
    /// It goes to the Trash rather than being deleted.
    pub to_trash: bool,
    /// It goes to Prompting Time's holding folder, which deletes it 7 days later.
    pub to_hold: bool,
    pub state: CleaningState,
    /// What the remover does now, such as `Saving the uncommitted work`.
    pub step: Option<String>,
    /// How far it is, of `total`, in bytes or steps as the remover measures them; None when the
    /// work can't say, such as a tool's own command.
    #[ts(type = "number | null")]
    pub done: Option<u64>,
    #[ts(type = "number | null")]
    pub total: Option<u64>,
    /// Why it was skipped or failed, or what it saved, such as
    /// `cargo (process 41) works in its project`.
    pub says: Option<String>,
}

/// What `held` prints for the page: whether Prompting Time's storage helper holds anything for
/// Trubbish here, on the cloud instance, and what.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct HeldResponse {
    /// Prompting Time gives Trubbish its storage helper here, which holds Check first items.
    pub available: bool,
    pub entries: Vec<Held>,
}

/// An entry Prompting Time's storage helper holds for Trubbish in its holding folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Held {
    /// What `put-back` takes.
    pub held_id: String,
    /// Where it was, and goes back to; with U+FFFD for bytes that aren't UTF-8 when `lossy`.
    pub path: String,
    pub lossy: bool,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub files: u64,
    /// When it was held, and when Prompting Time deletes it, in milliseconds since 1970.
    #[ts(type = "number")]
    pub held_at: i64,
    #[ts(type = "number")]
    pub deletes_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CleaningState {
    Waiting,
    Working,
    Deleted,
    Trashed,
    /// In Prompting Time's holding folder, deleted 7 days later unless put back.
    Held,
    /// Something used it by the time its turn came, or it changed since it was confirmed.
    Skipped,
    Failed,
}

/// `memory`: what uses this Mac's memory, as `trubbish run`'s sampler read it last (`memory/`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryResponse {
    #[ts(type = "1")]
    pub format: u32,
    /// When the sampler read it, seconds since 1970.
    #[ts(type = "number")]
    pub sampled_at: i64,
    pub pressure: Pressure,
    /// The Mac's memory, and what is used of it as Activity Monitor counts Memory Used: app
    /// memory, wired, and compressed; bytes.
    #[ts(type = "number")]
    pub total: u64,
    #[ts(type = "number")]
    pub used: u64,
    #[ts(type = "number")]
    pub compressed: u64,
    #[ts(type = "number")]
    pub swap_used: u64,
    #[ts(type = "number")]
    pub swap_total: u64,
    /// The Mac's CPU since the sample before, 0 to 100 of the whole Mac, from its CPU tick
    /// counters; 0 unless `cpu_known`.
    pub cpu_percent: f64,
    /// False on the sampler's first sample, after a gap such as sleep, or where the counters
    /// can't be read: the page shows the CPU as unknown rather than 0%.
    pub cpu_known: bool,
    /// The Mac's cores; 0 where the counters can't be read.
    pub cores: u32,
    /// Every group, largest footprint first.
    pub groups: Vec<MemoryGroup>,
    /// The last 24 hours, oldest first, at most 300 points.
    pub history: Vec<MemoryPoint>,
    /// The stop under way, or the last one for 10 minutes after it ends; else None.
    pub stopping: Option<MemoryStopping>,
}

/// macOS's memory pressure (`kern.memorystatus_vm_pressure_level`), as Activity Monitor's graph
/// colors it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS,
)]
#[serde(rename_all = "snake_case")]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// What started a group's processes (`memory/groups.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    /// An app, its helpers together, such as Google Chrome.
    App,
    /// An agent's CLI (Claude Code, Codex, Devin, Cursor's agent) and everything it started.
    Agent,
    /// A build or test, such as `cargo test`, not under an agent.
    Build,
    /// A dev server or language server, such as `vite` or `rust-analyzer`.
    Server,
    /// Docker's VM: OrbStack or Docker Desktop.
    Docker,
    /// macOS's own processes and other users'.
    System,
    Other,
}

/// Processes that go together: an app with its helpers, or a command with everything it started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryGroup {
    /// `<kind>:<root pid>:<root start>`, the same while its first process runs; `system` for the
    /// system's.
    pub id: String,
    pub kind: MemoryKind,
    /// Such as `cargo test`, `claude`, or `Google Chrome`.
    pub label: String,
    /// The folder it works in, from `~`, such as `~/repos/app`; None for an app.
    #[serde(rename = "where")]
    #[ts(rename = "where")]
    pub where_: Option<String>,
    /// The sum of its processes' footprints, what Activity Monitor shows as Memory; bytes.
    #[ts(type = "number")]
    pub footprint: u64,
    /// Its processes' CPU since the sample before, 100 a core.
    pub cpu_percent: f64,
    /// How long it has used under 1% CPU; 0 while it uses more.
    #[ts(type = "number")]
    pub idle_seconds: i64,
    /// How long it has used at least 80% of a core in every sample, seconds, as the running
    /// sampler saw it: 0 when it isn't busy, and from 0 again after a gap such as sleep or a
    /// restart of `trubbish run`.
    #[ts(type = "number")]
    pub busy_seconds: i64,
    /// Its largest processes, at most 20.
    pub processes: Vec<MemoryProcess>,
    pub verdict: MemoryVerdict,
    pub how: StopHow,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryProcess {
    pub pid: u32,
    pub name: String,
    #[ts(type = "number")]
    pub footprint: u64,
    pub cpu_percent: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryVerdict {
    pub is: StopVerdict,
    /// Plain words, such as `idle 3 h, its terminal is gone`.
    pub reasons: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StopVerdict {
    /// A leftover: the agent's `memory_stop` stops it by itself.
    CanBeStopped,
    /// Only a `memory-stop` Matt confirms stops it.
    CheckFirst,
    /// Never offered: the system's, another user's, Prompting Time, Trubbish, the chat's agent.
    Never,
}

/// How a stop goes: `stop`, SIGTERM to the whole group and SIGKILL 10 s later to what still runs;
/// `quit`, an app asked to quit with AppleScript, which lets it save.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StopHow {
    Stop,
    Quit,
}

/// One point of the 24-hour chart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryPoint {
    #[ts(type = "number")]
    pub at: i64,
    pub pressure: Pressure,
    #[ts(type = "number")]
    pub used: u64,
    #[ts(type = "number")]
    pub swap_used: u64,
    /// The Mac's CPU then, 0 to 100 of the whole Mac; None when it wasn't known, such as on the
    /// sampler's first sample or after sleep, where the chart leaves a gap.
    pub cpu_percent: Option<f64>,
    /// The largest group then.
    pub top: Option<MemoryTop>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryTop {
    /// Such as `cargo test in ~/repos/app`.
    pub label: String,
    #[ts(type = "number")]
    pub footprint: u64,
}

/// A stop Matt confirmed (`memory-stop`) or the agent's (`memory_stop`), as a clean's progress is:
/// `memory/stopping.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryStopping {
    /// RFC 3339.
    pub started_at: String,
    /// None while it runs.
    pub finished_at: Option<String>,
    /// The chat's agent stopped these leftovers itself, rather than Matt confirming them.
    pub by_agent: bool,
    /// Why the whole stop couldn't run, such as no reading of the processes.
    pub problem: Option<String>,
    /// The groups, in the order confirmed.
    pub items: Vec<StoppingGroup>,
    /// The footprint of the groups that ended, by the reading the stop was confirmed from.
    #[ts(type = "number")]
    pub freed: u64,
    pub pressure_before: Pressure,
    /// Read once the stop ends.
    pub pressure_after: Option<Pressure>,
    /// The process doing the stop, so a stop whose process ended shows as ended.
    #[ts(skip)]
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct StoppingGroup {
    pub id: String,
    /// Such as `cargo test in ~/repos/app`.
    pub name: String,
    /// Its footprint when Matt confirmed, what stopping it frees.
    #[ts(type = "number")]
    pub footprint: u64,
    pub how: StopHow,
    pub state: StoppingState,
    /// Why it failed or was skipped, such as `its verdict changed to Check first: using CPU now`.
    pub says: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StoppingState {
    Waiting,
    /// Signalled, or asked to quit, and not ended yet.
    Working,
    Stopped,
    /// It still runs: after SIGKILL, or an app asked to quit that waits, such as for Matt to save.
    Failed,
    /// Its first process ended or is another program's now, or its verdict changed.
    Skipped,
}

#[cfg(test)]
const HEADER: &str = "// Generated from src/page_types.rs by ts-rs; don't edit. Regenerate with\n// `npm run generate:types`.\n\nimport type { ChatState } from \"solid-ditto/chat\";\n\n/** An AI a chat runs, as eevee-chat names it. */\nexport type ChatAi = \"claude\" | \"codex\" | \"devin\";\n\n/** A chat with a window of its items (eevee-chat's ChatWindow): `items[i]` is seq `first_seq + i`,\n * `has_older` and `has_newer` say whether the chat has items before and after them, and `total` is\n * how many it has in all. */\nexport type ChatWindow = ChatState & { first_seq: number; has_older: boolean; has_newer: boolean; total: number };\n";

/// page/src/api.gen.ts as the types render now; only the test below uses it.
#[cfg(test)]
fn render() -> String {
    let config = ts_rs::Config::default();
    let declarations = [
        ViewResponse::decl(&config),
        ItemView::decl(&config),
        AgentView::decl(&config),
        ChatResponse::decl(&config),
        ChatChoice::decl(&config),
        Scan::decl(&config),
        Space::decl(&config),
        Node::decl(&config),
        NodeKind::decl(&config),
        Item::decl(&config),
        Verdict::decl(&config),
        WrittenRecently::decl(&config),
        CheckResult::decl(&config),
        Change::decl(&config),
        Totals::decl(&config),
        HistoryLine::decl(&config),
        ScanProgressResponse::decl(&config),
        ScanProgress::decl(&config),
        ScanStep::decl(&config),
        ScanStepStart::decl(&config),
        ScanTile::decl(&config),
        ScanLogLine::decl(&config),
        CleanProgressResponse::decl(&config),
        Cleaning::decl(&config),
        CleaningItem::decl(&config),
        CleaningState::decl(&config),
        HeldResponse::decl(&config),
        Held::decl(&config),
        ItemTreeResponse::decl(&config),
        TreeNode::decl(&config),
        OldFiles::decl(&config),
        MemoryResponse::decl(&config),
        Pressure::decl(&config),
        MemoryKind::decl(&config),
        MemoryGroup::decl(&config),
        MemoryProcess::decl(&config),
        MemoryVerdict::decl(&config),
        StopVerdict::decl(&config),
        StopHow::decl(&config),
        MemoryPoint::decl(&config),
        MemoryTop::decl(&config),
        MemoryStopping::decl(&config),
        StoppingGroup::decl(&config),
        StoppingState::decl(&config),
    ];
    let mut out = HEADER.to_string();
    for declaration in declarations {
        out.push_str("\nexport ");
        out.push_str(&declaration);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE_TYPES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/page/src/api.gen.ts");

    #[test]
    fn page_types_are_current() {
        let fresh = render();
        if std::env::var_os("TRUBBISH_WRITE_PAGE_TYPES").is_some() {
            std::fs::write(PAGE_TYPES, &fresh).unwrap();
        }
        let current = std::fs::read_to_string(PAGE_TYPES).unwrap_or_default();
        assert!(
            current == fresh,
            "page/src/api.gen.ts is stale; run `npm run generate:types` in page/"
        );
    }
}
