// Generated from src/page_types.rs by ts-rs; don't edit. Regenerate with
// `npm run generate:types`.

export type ViewResponse = { format: 1, 
/**
 * None before the first scan.
 */
scan: Scan | null, 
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
