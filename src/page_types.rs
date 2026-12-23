//! The JSON the page's actions print (`view`), which is also what each scan file holds, and its
//! TypeScript types, which the page imports from page/src/api.gen.ts. ts-rs renders them from the
//! same types the actions print, so the page's types follow the output; the test below fails when
//! api.gen.ts is stale, and `TRUBBISH_WRITE_PAGE_TYPES=1 cargo test --bin trubbish page_types` (the
//! page's `npm run generate:types`) rewrites it.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::disk::Space;

/// `view`: the newest scan, and whether Trubbish runs and scans now.
#[derive(Serialize, TS)]
pub struct ViewResponse {
    #[ts(type = "1")]
    pub format: u32,
    /// None before the first scan.
    pub scan: Option<Scan>,
    /// Whether `trubbish run` runs, so Scan now can work.
    pub running: bool,
    /// When the scan that runs now started, RFC 3339; None when none runs.
    pub scanning_since: Option<String>,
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
    /// Each folder scanned, such as the home folder and the temporary folder.
    pub roots: Vec<Node>,
    /// What kept part of the scan from running, such as a root that isn't there.
    pub problems: Vec<String>,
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

#[cfg(test)]
const HEADER: &str = "// Generated from src/page_types.rs by ts-rs; don't edit. Regenerate with\n// `npm run generate:types`.\n";

/// page/src/api.gen.ts as the types render now; only the test below uses it.
#[cfg(test)]
fn render() -> String {
    let config = ts_rs::Config::default();
    let declarations = [
        ViewResponse::decl(&config),
        Scan::decl(&config),
        Space::decl(&config),
        Node::decl(&config),
        NodeKind::decl(&config),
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
