// Generated from src/page_types.rs by ts-rs; don't edit. Regenerate with
// `npm run generate:types`.

import type { ChatState } from "solid-ditto/chat";

/** An AI a chat runs, as eevee-chat names it. */
export type ChatAi = "claude" | "codex" | "devin";

/** A chat with a window of its items (eevee-chat's ChatWindow): `items[i]` is seq `first_seq + i`,
 * `has_older` and `has_newer` say whether the chat has items before and after them, and `total` is
 * how many it has in all. */
export type ChatWindow = ChatState & { first_seq: number; has_older: boolean; has_newer: boolean; total: number };

export type ViewResponse = { format: 1, 
/**
 * None before the first scan.
 */
scan: Scan | null, 
/**
 * The newest scan's totals by verdict, the Keep list applied as it is now; None before the
 * first scan.
 */
totals: Totals | null, 
/**
 * One line per scan of the last 30 days, oldest first, for the chart.
 */
history: Array<HistoryLine>, 
/**
 * Whether `trubbish run` runs, so Scan now can work.
 */
running: boolean, 
/**
 * When the scan that runs now started, RFC 3339; None when none runs.
 */
scanning_since: string | null, 
/**
 * The view the chat's agent last switched the page's list to (its `filter_view` tool); None
 * when it never has.
 */
agent_view: AgentView | null, };

export type ItemView = "can_be_deleted" | "check_first" | "unused" | "temporary" | "written_recently" | "in_use";

export type AgentView = { view: ItemView, at: string, };

export type ChatResponse = { format: 1, 
/**
 * Its ID, 32 hex digits; None before the first message.
 */
chat_id: string | null, 
/**
 * The AI it runs: `claude`, `codex`, or `devin`.
 */
ai: ChatAi | null, 
/**
 * The model it runs, as its CLI's `--model` takes it, such as `claude-opus-5-5-medium-fast`;
 * None is the CLI's default.
 */
model: string | null, 
/**
 * Its effort, such as `high`, on Claude Code and Codex; None is the CLI's default.
 */
effort: string | null, 
/**
 * The tokens at which its agent compacts the conversation, as chosen; None is the default
 * (500k on a model whose window is 1M or more, else the CLI's own).
 */
context_budget: number | null, 
/**
 * What a new chat starts with: the last AI, model, effort, and context budget chosen, else
 * Devin.
 */
next: ChatChoice, 
/**
 * The level the chat's agent runs at, which the composer's chip shows: the chat's own, or
 * before a chat the `chat_level` setting, None while settings.toml can't be read.
 */
level: "ask" | "auto" | null, 
/**
 * The chat in eevee-chat's format, which solid-ditto's AgentChat draws, with the window of
 * items read (eevee-chat's `ChatWindow`): `chat-read` without a window holds them all, from
 * seq 0; every other chat action holds the newest. The agent's words come from what it read
 * on the disk, so the page draws them with solid-ditto's Markdown, which renders no HTML, no
 * images, and only http(s) links.
 */
chat: ChatWindow | null, };

export type ChatChoice = { ai: ChatAi, model?: string, effort?: string, context_budget?: number, };

export type Scan = { format: 1, 
/**
 * RFC 3339.
 */
started_at: string, finished_at: string, 
/**
 * The home folder's volume, as the scan ended.
 */
space: Space, 
/**
 * Items smaller than this, in bytes, both in what deleting them frees and on disk, are
 * counted in their folder and not listed.
 */
smallest: number, 
/**
 * Each folder scanned, such as the home folder and the temporary folder.
 */
roots: Array<Node>, 
/**
 * The items Trubbish recognized, each with its verdict and why, largest first. The page's
 * views filter this one list.
 */
items: Array<Item>, 
/**
 * What kept part of the scan from running, such as a root that isn't there.
 */
problems: Array<string>, };

export type Space = { total: number, free: number, };

export type Node = { 
/**
 * A root's absolute path, else the file name.
 */
name: string, kind: NodeKind, 
/**
 * What deleting it would free, in bytes: on APFS, leaving out blocks shared with clones and
 * snapshots; hard links counted once in the whole scan.
 */
private: number, 
/**
 * What it takes on disk, in bytes, as `du` counts: every clone in full.
 */
blocks: number, 
/**
 * The files, links, and others beneath it, hard links counted once.
 */
files: number, 
/**
 * The newest modification time of anything in it, seconds since 1970.
 */
modified: number, 
/**
 * Trubbish couldn't list it, so its sizes leave out what's in it.
 */
unreadable: boolean, 
/**
 * Folders in it go deeper than Prompting Time's storage helper measures (256 folders), so its
 * sizes leave out what's below that.
 */
measured_short: boolean, 
/**
 * What's in it at or above the scan's `smallest`, and every folder it couldn't read, largest
 * first.
 */
children: Array<Node>, };

export type NodeKind = "folder" | "file";

export type Item = { 
/**
 * Its path, or for Docker `docker:volume:<name>`, `docker:image:<id>`, or
 * `docker:build-cache`. `explain` and `keep` take it.
 */
id: string, 
/**
 * What the page shows: the path, or such as `Docker volume app_db`.
 */
name: string, 
/**
 * The kind's ID in Trubbish's table, such as `cargo-target`.
 */
kind: string, 
/**
 * Such as `Rust build output`.
 */
label: string, 
/**
 * What deleting it would free, in bytes, as `Node::private` counts.
 */
private: number, blocks: number, 
/**
 * When anything in it was last written, seconds since 1970; for a Docker image when it was
 * made, for the build cache when a build last used it, and 0 for a volume.
 */
modified: number, 
/**
 * A command can make it again, such as `cargo build` for `target/`, so once nothing uses it it
 * can be deleted. Otherwise it holds your work and is at most Check first.
 */
temporary: boolean, 
/**
 * Why it is or isn't temporary, such as `cargo build makes it again`.
 */
why: string, verdict: Verdict, 
/**
 * Set when only a recent write holds it back, each check that found it in use, its own or one
 * of an item inside it, being the recent-write check: In use for a kind holding work, Check
 * first for one a command makes again (`checks::judge`). None otherwise.
 */
written_recently?: WrittenRecently | null, 
/**
 * Each in-use check and what it found, in the kind's order.
 */
checks: Array<CheckResult>, 
/**
 * Its size in the scan nearest 24 hours before this one; None when no scan 12 to 36 hours
 * before this one is kept.
 */
change: Change | null, 
/**
 * For a kind whose old files may go alone (`kinds::Kind::old_files`), the files in it last
 * written before the recent-write window as the scan began, when it holds any. `view` keeps it
 * only where a clean offers to take them (`clean::old_files_offered`).
 */
old_files?: OldFiles | null, };

export type Verdict = { "is": "can_be_deleted" } | { "is": "check_first" } | { "is": "in_use", reasons: Array<string>, } | { "is": "kept", why: string, };

export type WrittenRecently = { 
/**
 * When nothing in it is newer than the window, seconds since 1970: its last write, or the
 * last of the items inside it that are written recently, plus the window. A scan after this
 * offers it, unless it is written again.
 */
offered_from: number, 
/**
 * The window, in hours: the Written recently setting (`recent_hours`) the scan used.
 */
hours: number, };

export type CheckResult = { 
/**
 * Such as `processes`, `recent_writes`, `unsaved_git`, `tool`, or `containers`.
 */
check: string, in_use: boolean, 
/**
 * What it found, such as `last written 3 h ago` or `no process works in it or holds a file in it`.
 */
says: string, };

export type Change = { 
/**
 * When that scan finished, RFC 3339.
 */
since: string, 
/**
 * What the item would have freed then, in bytes; None when that scan didn't list it, being
 * new or under the size floor.
 */
was: number | null, };

export type Totals = { can_be_deleted: number, check_first: number, };

export type HistoryLine = { 
/**
 * When the scan finished, RFC 3339.
 */
at: string, free: number, used: number, can_be_deleted: number, check_first: number, };

export type ScanProgressResponse = { format: 1, 
/**
 * None when no scan runs, or it hasn't written its progress yet.
 */
progress: ScanProgress | null, };

export type ScanProgress = { 
/**
 * RFC 3339.
 */
started_at: string, step: ScanStep, 
/**
 * The folder being walked, such as the home folder; None once the walk is done.
 */
root: string | null, 
/**
 * Folders and files seen so far, a hard-linked file once.
 */
folders: number, files: number, 
/**
 * What they take on disk so far, in bytes.
 */
bytes: number, 
/**
 * How long the scan had run when this was written.
 */
elapsed_seconds: number, 
/**
 * When each step so far started, the first walking and the last `step`.
 */
steps: Array<ScanStepStart>, 
/**
 * The folder being read now, from the home folder, such as `~/repos/app/src`; None outside
 * the walk.
 */
current: string | null, 
/**
 * Files counted per second over the last few seconds; 0 outside the walk.
 */
files_per_second: number, 
/**
 * The disk map so far: the folders in each root that the walk finished, each with the
 * largest finished folders in it, and each folder it's still walking as a busy tile with
 * what it has counted so far. At most about 150 tiles in all (`scan_progress::MAX_TILES`).
 */
tiles: Array<ScanTile>, 
/**
 * What the scan has seen, oldest first: at most the last 50 (`scan_progress::MAX_LOG`).
 */
log: Array<ScanLogLine>, };

export type ScanStep = "walking" | "checking" | "saving";

export type ScanStepStart = { step: ScanStep, 
/**
 * RFC 3339.
 */
at: string, 
/**
 * How long the scan had run when the step started.
 */
after_seconds: number, };

export type ScanTile = { 
/**
 * From the home folder, such as `~/repos` or `/private/tmp/build`; for `rest`, the root's.
 */
path: string, 
/**
 * Stands for the `folded` smaller folders in the root `path`, not for a folder of its own.
 */
rest: boolean, private: number, blocks: number, files: number, 
/**
 * Still being walked: its sizes are what it has counted so far.
 */
busy: boolean, 
/**
 * The folders it stands for beyond `children`: the smaller folders in it, counted in its
 * sizes and left out of `children`, or a root's tile's folders.
 */
folded: number, 
/**
 * The largest folders in it the walk finished, without children of their own; what they
 * leave of its sizes is its files and the smaller folders.
 */
children: Array<ScanTile>, };

export type ScanLogLine = { 
/**
 * RFC 3339, to the second.
 */
at: string, text: string, };

export type CleanProgressResponse = { cleaning: Cleaning | null, };

export type Cleaning = { 
/**
 * RFC 3339.
 */
started_at: string, 
/**
 * None while it runs.
 */
finished_at: string | null, 
/**
 * `clean-stop` asked it to stop: it ends once the item it's on is done, and the rest stay.
 */
stopping: boolean, 
/**
 * The volume's free bytes before the clean and after it (`statfs`): what it freed is the
 * difference, which a Trash move frees only once the Trash is emptied.
 */
free_before: number | null, free_after: number | null, 
/**
 * Why the whole clean couldn't run or ended early, such as no sandbox for the remover.
 */
problem: string | null, 
/**
 * The confirmed items, in the order they go; for the agent's clean, then what it asked for
 * that it may not clean itself, each skipped saying why.
 */
items: Array<CleaningItem>, 
/**
 * The chat's agent cleaned these with its `clean` tool, which takes only Can be deleted build
 * output and caches, rather than Matt confirming them.
 */
by_agent: boolean, };

export type CleaningItem = { id: string, name: string, 
/**
 * What deleting it frees, by the scan Matt confirmed.
 */
private: number, 
/**
 * It goes to the Trash rather than being deleted.
 */
to_trash: boolean, 
/**
 * It goes to Prompting Time's holding folder, which deletes it 7 days later.
 */
to_hold: boolean, state: CleaningState, 
/**
 * What the remover does now, such as `Saving the uncommitted work`.
 */
step: string | null, 
/**
 * How far it is, of `total`, in bytes or steps as the remover measures them; None when the
 * work can't say, such as a tool's own command.
 */
done: number | null, total: number | null, 
/**
 * Why it was skipped or failed, or what it saved, such as
 * `cargo (process 41) works in its project`.
 */
says: string | null, };

export type CleaningState = "waiting" | "working" | "deleted" | "trashed" | "held" | "skipped" | "failed";

export type HeldResponse = { 
/**
 * Prompting Time gives Trubbish its storage helper here, which holds Check first items.
 */
available: boolean, entries: Array<Held>, };

export type Held = { 
/**
 * What `put-back` takes.
 */
held_id: string, 
/**
 * Where it was, and goes back to; with U+FFFD for bytes that aren't UTF-8 when `lossy`.
 */
path: string, lossy: boolean, bytes: number, files: number, 
/**
 * When it was held, and when Prompting Time deletes it, in milliseconds since 1970.
 */
held_at: number, deletes_at: number, };

export type ItemTreeResponse = { format: 1, 
/**
 * The item's ID.
 */
id: string, 
/**
 * Why no folder in it goes on its own, such as `Trubbish cleans Git worktree only whole`;
 * None when its folders are judged alone.
 */
whole_only: string | null, 
/**
 * The item's node, its children what the tree lists in it; None when the tree doesn't list
 * it, as for Docker's items.
 */
tree: TreeNode | null, };

export type TreeNode = { 
/**
 * Its path, which a clean takes as the part's ID.
 */
path: string, name: string, kind: NodeKind, private: number, blocks: number, files: number, modified: number, 
/**
 * Its verdict, for a folder judged alone: a part of the item, or an item of its own inside
 * it, such as a worktree's `target/`. None for a file, the item itself, and a folder only
 * the whole item takes.
 */
verdict: Verdict | null, written_recently: WrittenRecently | null, 
/**
 * Its files not written within the recent-write window, when a clean offers to take them
 * while newer ones stay (`clean::old_files_offered`); None otherwise.
 */
old_files: OldFiles | null, 
/**
 * What's in it at or above the scan's `smallest`, largest first.
 */
children: Array<TreeNode>, };

export type OldFiles = { private: number, files: number, };

export type MemoryResponse = { format: 1, 
/**
 * When the sampler read it, seconds since 1970.
 */
sampled_at: number, pressure: Pressure, 
/**
 * The Mac's memory, and what is used of it as Activity Monitor counts Memory Used: app
 * memory, wired, and compressed; bytes.
 */
total: number, used: number, compressed: number, swap_used: number, swap_total: number, 
/**
 * The Mac's CPU since the sample before, 0 to 100 of the whole Mac, from its CPU tick
 * counters; 0 unless `cpu_known`.
 */
cpu_percent: number, 
/**
 * False on the sampler's first sample, after a gap such as sleep, or where the counters
 * can't be read: the page shows the CPU as unknown rather than 0%.
 */
cpu_known: boolean, 
/**
 * The Mac's cores; 0 where the counters can't be read.
 */
cores: number, 
/**
 * Every group, largest footprint first.
 */
groups: Array<MemoryGroup>, 
/**
 * The last 24 hours, oldest first, at most 300 points.
 */
history: Array<MemoryPoint>, 
/**
 * The stop under way, or the last one for 10 minutes after it ends; else None.
 */
stopping: MemoryStopping | null, };

export type Pressure = "normal" | "warning" | "critical";

export type MemoryKind = "app" | "agent" | "build" | "server" | "docker" | "system" | "other";

export type MemoryGroup = { 
/**
 * `<kind>:<root pid>:<root start>`, the same while its first process runs; `system` for the
 * system's.
 */
id: string, kind: MemoryKind, 
/**
 * Such as `cargo test`, `claude`, or `Google Chrome`.
 */
label: string, 
/**
 * The folder it works in, from `~`, such as `~/repos/app`; None for an app.
 */
where: string | null, 
/**
 * The sum of its processes' footprints, what Activity Monitor shows as Memory; bytes.
 */
footprint: number, 
/**
 * Its processes' CPU since the sample before, 100 a core.
 */
cpu_percent: number, 
/**
 * How long it has used under 1% CPU; 0 while it uses more.
 */
idle_seconds: number, 
/**
 * How long it has used at least 80% of a core in every sample, seconds, as the running
 * sampler saw it: 0 when it isn't busy, and from 0 again after a gap such as sleep or a
 * restart of `trubbish run`.
 */
busy_seconds: number, 
/**
 * Its largest processes, at most 20.
 */
processes: Array<MemoryProcess>, verdict: MemoryVerdict, how: StopHow, };

export type MemoryProcess = { pid: number, name: string, footprint: number, cpu_percent: number, };

export type MemoryVerdict = { is: StopVerdict, 
/**
 * Plain words, such as `idle 3 h, its terminal is gone`.
 */
reasons: Array<string>, };

export type StopVerdict = "can_be_stopped" | "check_first" | "never";

export type StopHow = "stop" | "quit";

export type MemoryPoint = { at: number, pressure: Pressure, used: number, swap_used: number, 
/**
 * The Mac's CPU then, 0 to 100 of the whole Mac; None when it wasn't known, such as on the
 * sampler's first sample or after sleep, where the chart leaves a gap.
 */
cpu_percent: number | null, 
/**
 * The largest group then.
 */
top: MemoryTop | null, };

export type MemoryTop = { 
/**
 * Such as `cargo test in ~/repos/app`.
 */
label: string, footprint: number, };

export type MemoryStopping = { 
/**
 * RFC 3339.
 */
started_at: string, 
/**
 * None while it runs.
 */
finished_at: string | null, 
/**
 * The chat's agent stopped these leftovers itself, rather than Matt confirming them.
 */
by_agent: boolean, 
/**
 * Why the whole stop couldn't run, such as no reading of the processes.
 */
problem: string | null, 
/**
 * The groups, in the order confirmed.
 */
items: Array<StoppingGroup>, 
/**
 * The footprint of the groups that ended, by the reading the stop was confirmed from.
 */
freed: number, pressure_before: Pressure, 
/**
 * Read once the stop ends.
 */
pressure_after: Pressure | null, };

export type StoppingGroup = { id: string, 
/**
 * Such as `cargo test in ~/repos/app`.
 */
name: string, 
/**
 * Its footprint when Matt confirmed, what stopping it frees.
 */
footprint: number, how: StopHow, state: StoppingState, 
/**
 * Why it failed or was skipped, such as `its verdict changed to Check first: using CPU now`.
 */
says: string | null, };

export type StoppingState = "waiting" | "working" | "stopped" | "failed" | "skipped";
