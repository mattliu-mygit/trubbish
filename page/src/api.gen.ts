// Generated from src/page_types.rs by ts-rs; don't edit. Regenerate with
// `npm run generate:types`.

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
scanning_since: string | null, };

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
 * Each in-use check and what it found, in the kind's order.
 */
checks: Array<CheckResult>, 
/**
 * Its size in the scan nearest 24 hours before this one; None when no scan 12 to 36 hours
 * before this one is kept.
 */
change: Change | null, };

export type Verdict = { "is": "can_be_deleted" } | { "is": "check_first" } | { "is": "in_use", reasons: Array<string>, } | { "is": "kept", why: string, };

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
