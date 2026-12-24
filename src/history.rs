//! Thirty days of scans. Each scan stays as its own file, `scans/<time>.json`, and adds one line
//! to `scans/history.jsonl`, the disk's free and used bytes and the scan's totals, which the page's
//! chart draws. After each scan, scan files and lines older than 30 days are deleted. At scan time
//! each item gets its size in the scan nearest 24 hours before, so the page can say such as
//! `+18 GiB since yesterday` without reading older scans.
//!
//! A scan's totals count each byte once. Items nest: a worktree's size includes its `target/`,
//! which is an item of its own. Each byte counts in the innermost item that holds it, under that
//! item's verdict: an item's own share is its size less the sizes of the items directly inside it.
//! A worktree of 10 GiB that is Check first, holding a 8 GiB `target/` that Can be deleted, adds
//! 8 GiB to Can be deleted and 2 GiB to Check first, and the two totals never add up to more than
//! the items hold. A `target/` inside a worktree that is in use still adds its 8 GiB to Can be
//! deleted, and the worktree's other 2 GiB count in neither.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::page_types::{Change, HistoryLine, Item, Scan, Totals, Verdict};
use crate::{Result, scan, state};

/// How long scan files and history lines are kept.
const KEEP_SECONDS: i64 = 30 * DAY;
const DAY: i64 = 24 * 60 * 60;
const HOUR: i64 = 60 * 60;
/// How far back a scan may be to count as yesterday's: the one nearest 24 hours before, 12 to 36
/// hours before.
const YESTERDAY: std::ops::RangeInclusive<i64> = 12 * HOUR..=36 * HOUR;

fn history_file(state: &Path) -> PathBuf {
    state.join(state::SCANS).join(state::HISTORY)
}

/// The items' totals by verdict, each byte counted once, in the innermost item that holds it
/// (see the module's comment). Docker's items hold no path and nest in nothing.
pub fn totals(items: &[Item]) -> Totals {
    let by_path: HashMap<&Path, usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.id.starts_with('/'))
        .map(|(at, item)| (Path::new(&item.id), at))
        .collect();
    // What the items directly inside each item hold.
    let mut inside = vec![0u64; items.len()];
    for (path, &at) in &by_path {
        if let Some(&outer) = path
            .ancestors()
            .skip(1)
            .find_map(|folder| by_path.get(folder))
        {
            inside[outer] += items[at].private;
        }
    }
    let mut totals = Totals::default();
    for (item, inside) in items.iter().zip(inside) {
        let own = item.private.saturating_sub(inside);
        match item.verdict {
            Verdict::CanBeDeleted => totals.can_be_deleted += own,
            Verdict::CheckFirst => totals.check_first += own,
            Verdict::InUse { .. } | Verdict::Kept { .. } => {}
        }
    }
    totals
}

/// Sets each of `scan`'s items' `change` from the kept scan nearest 24 hours before it, 12 to 36
/// hours before; with none, each stays None. An earlier scan it can't read is one of `scan`'s
/// problems.
pub fn compare(state: &Path, scan: &mut Scan) {
    let Ok(started) = scan.started_at.parse::<Timestamp>() else {
        return;
    };
    let files = match scan::files(state) {
        Ok(files) => files,
        Err(error) => {
            scan.problems.push(error);
            return;
        }
    };
    let Some((_, path)) = files
        .iter()
        .filter(|(at, _)| YESTERDAY.contains(&(started.as_second() - at.as_second())))
        .min_by_key(|(at, _)| (started.as_second() - at.as_second() - DAY).abs())
    else {
        return;
    };
    let earlier = match scan::read(path) {
        Ok(earlier) => earlier,
        Err(error) => {
            scan.problems
                .push(format!("can't compare with the scan a day before: {error}"));
            return;
        }
    };
    let was: HashMap<&str, u64> = earlier
        .items
        .iter()
        .map(|item| (item.id.as_str(), item.private))
        .collect();
    for item in &mut scan.items {
        item.change = Some(Change {
            since: earlier.finished_at.clone(),
            was: was.get(item.id.as_str()).copied(),
        });
    }
}

/// Adds `scan`'s line to `history.jsonl`, then deletes the lines and scan files more than 30
/// days older than it. The scan files are Trubbish's own; nothing else is deleted.
pub fn record(state: &Path, scan: &Scan) -> Result<()> {
    let at: Timestamp = scan
        .finished_at
        .parse()
        .map_err(|error| format!("the scan's end {} isn't a time: {error}", scan.finished_at))?;
    let oldest = at.as_second() - KEEP_SECONDS;
    let kept = |time: &str| {
        time.parse::<Timestamp>()
            .is_ok_and(|time| time.as_second() >= oldest)
    };
    let mut lines = read(state)?;
    lines.retain(|line| kept(&line.at));
    lines.push(HistoryLine {
        at: scan.finished_at.clone(),
        free: scan.space.free,
        used: scan.space.total.saturating_sub(scan.space.free),
        totals: totals(&scan.items),
    });
    let text: String = lines
        .iter()
        .map(|line| serde_json::to_string(line).expect("a history line is JSON") + "\n")
        .collect();
    let path = history_file(state);
    eevee_os::fs::write_atomic(&path, text.as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", path.display()))?;

    let mut problems = Vec::new();
    for (time, file) in scan::files(state)? {
        if time.as_second() < oldest
            && let Err(error) = fs::remove_file(&file)
            && error.kind() != ErrorKind::NotFound
        {
            problems.push(format!("can't delete {}: {error}", file.display()));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// `history.jsonl`'s lines, oldest first; none before the first scan. A line that isn't one is
/// left out, so one bad line costs one point of the chart.
pub fn read(state: &Path) -> Result<Vec<HistoryLine>> {
    let path = history_file(state);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("can't read {}: {error}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_types::Verdict;

    const GIB: u64 = 1 << 30;

    fn item(id: &str, gib: u64, verdict: Verdict) -> Item {
        Item {
            id: id.into(),
            name: id.into(),
            kind: "cargo-target".into(),
            label: String::new(),
            private: gib * GIB,
            blocks: gib * GIB,
            modified: 0,
            temporary: true,
            why: String::new(),
            verdict,
            written_recently: None,
            checks: Vec::new(),
            change: None,
            parts: Vec::new(),
            old_files: None,
        }
    }

    fn in_use() -> Verdict {
        Verdict::InUse {
            reasons: vec!["unpushed commits".into()],
        }
    }

    #[test]
    fn a_byte_counts_once_in_the_innermost_item_that_holds_it() {
        let items = [
            // A worktree to check first, holding build output that can go and a nested worktree
            // to check first that holds more build output.
            item("/home/me/wt", 10, Verdict::CheckFirst),
            item("/home/me/wt/target", 6, Verdict::CanBeDeleted),
            item("/home/me/wt/.worktrees/b", 3, Verdict::CheckFirst),
            item("/home/me/wt/.worktrees/b/target", 2, Verdict::CanBeDeleted),
            // Build output in a worktree that is in use.
            item("/home/me/busy", 5, in_use()),
            item("/home/me/busy/node_modules", 4, Verdict::CanBeDeleted),
            // A name that starts like another's path isn't inside it.
            item("/home/me/wt-old", 1, Verdict::CheckFirst),
            item("docker:volume:app_db", 7, Verdict::CanBeDeleted),
        ];
        assert_eq!(
            totals(&items),
            Totals {
                can_be_deleted: (6 + 2 + 4 + 7) * GIB,
                // wt's own 1 GiB, b's own 1 GiB, and wt-old.
                check_first: (1 + 1 + 1) * GIB,
            }
        );
    }

    #[test]
    fn a_kept_item_counts_in_neither_total() {
        let items = [
            item("/tmp/review", 4, Verdict::Kept { why: "x".into() }),
            item("/tmp/review/target", 3, Verdict::Kept { why: "x".into() }),
        ];
        assert_eq!(totals(&items), Totals::default());
    }
}
