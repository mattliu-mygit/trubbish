//! `memory/samples.jsonl`: the last 24 hours of memory, one line a sample, so a spike can be
//! named after the fact. The sampler appends a line every 10 s and rewrites the file every 5
//! minutes (`compact`): the last hour keeps every sample with its 20 largest groups; before that,
//! one sample in each 5 minutes, the worst (highest pressure, then most used), with its 10
//! largest; nothing older than 24 hours; and at most `MOST_BYTES`, dropping the oldest first.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::page_types::{MemoryPoint, MemoryTop, Pressure};
use crate::state;

pub const FILE: &str = "samples.jsonl";
/// How long the ring keeps samples.
pub const KEEP: i64 = 24 * 3600;
/// How long every sample stays before it is thinned to one per `BUCKET`.
pub const RECENT: i64 = 3600;
pub const BUCKET: i64 = 5 * 60;
/// The largest groups a sample keeps, in the last hour and before it.
pub const TOP_RECENT: usize = 20;
pub const TOP_OLDER: usize = 10;
pub const MOST_BYTES: usize = 1 << 20;
/// The most points `history` gives the page.
pub const POINTS: usize = 300;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub at: i64,
    pub pressure: Pressure,
    pub used: u64,
    pub compressed: u64,
    pub swap_used: u64,
    /// The largest groups, largest first.
    pub top: Vec<Top>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Top {
    /// Such as `cargo test in ~/repos/app`.
    pub label: String,
    pub footprint: u64,
}

fn path(state: &Path) -> PathBuf {
    super::folder(state).join(FILE)
}

/// Appends one sample.
pub fn append(state: &Path, line: &Line) -> std::io::Result<()> {
    let path = path(state);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(format!("{}\n", serde_json::to_string(line).expect("a line is JSON")).as_bytes())
}

/// Every sample in the file, oldest first; a line that isn't one, such as a half-written last
/// line, is left out.
pub fn read(state: &Path) -> Vec<Line> {
    let text = fs::read_to_string(path(state)).unwrap_or_default();
    let mut lines: Vec<Line> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    lines.sort_by_key(|line| line.at);
    lines
}

/// Rewrites the file as `compact` keeps it.
pub fn rewrite(state: &Path, now: i64) -> std::io::Result<()> {
    let kept = compact(read(state), now);
    state::write_atomic(&path(state), &render(&kept))
}

fn render(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|line| format!("{}\n", serde_json::to_string(line).expect("a line is JSON")))
        .collect()
}

/// Which of two samples shows memory worse: higher pressure, then more used.
fn worse(line: &Line) -> (Pressure, u64) {
    (line.pressure, line.used)
}

/// What the ring keeps of `lines` at `now`.
pub fn compact(lines: Vec<Line>, now: i64) -> Vec<Line> {
    let mut older: BTreeMap<i64, Line> = BTreeMap::new();
    let mut recent = Vec::new();
    for mut line in lines {
        if line.at < now - KEEP || line.at > now + 60 {
            continue;
        }
        if line.at >= now - RECENT {
            line.top.truncate(TOP_RECENT);
            recent.push(line);
            continue;
        }
        line.top.truncate(TOP_OLDER);
        let bucket = line.at.div_euclid(BUCKET);
        match older.get(&bucket) {
            Some(kept) if worse(kept) >= worse(&line) => {}
            _ => {
                older.insert(bucket, line);
            }
        }
    }
    let mut kept: Vec<Line> = older.into_values().chain(recent).collect();
    kept.sort_by_key(|line| line.at);
    let mut bytes = render(&kept).len();
    let mut drop = 0;
    while bytes > MOST_BYTES && drop < kept.len() {
        bytes -= render(&kept[drop..=drop]).len();
        drop += 1;
    }
    kept.split_off(drop)
}

/// The last 24 hours for the page's chart, at most `POINTS`: the worst sample of each of
/// `POINTS` equal spans of time.
pub fn history(lines: &[Line], now: i64) -> Vec<MemoryPoint> {
    let lines: Vec<&Line> = (lines.iter())
        .filter(|line| line.at >= now - KEEP)
        .collect();
    let chosen: Vec<&Line> = if lines.len() <= POINTS {
        lines
    } else {
        let span = (KEEP / POINTS as i64).max(1);
        let mut spans: BTreeMap<i64, &Line> = BTreeMap::new();
        for line in lines {
            let at = (line.at - (now - KEEP)).div_euclid(span);
            match spans.get(&at) {
                Some(kept) if worse(kept) >= worse(line) => {}
                _ => {
                    spans.insert(at, line);
                }
            }
        }
        spans.into_values().collect()
    };
    chosen
        .into_iter()
        .map(|line| MemoryPoint {
            at: line.at,
            pressure: line.pressure,
            used: line.used,
            swap_used: line.swap_used,
            top: line.top.first().map(|top| MemoryTop {
                label: top.label.clone(),
                footprint: top.footprint,
            }),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sample at `at` with 20 groups whose labels are long.
    fn sample(at: i64, pressure: Pressure, used: u64) -> Line {
        Line {
            at,
            pressure,
            used,
            compressed: 3_000_000_000,
            swap_used: 9_600_000_000,
            top: (0..TOP_RECENT as u64)
                .map(|n| Top {
                    label: format!("cargo test in ~/repos/a-long-worktree-name-{n}"),
                    footprint: 6_500_000_000 - n,
                })
                .collect(),
        }
    }

    #[test]
    fn the_ring_keeps_every_sample_an_hour_then_the_worst_of_each_5_minutes_for_a_day_in_1_mib() {
        let now = 1_798_050_000;
        // 25 hours of samples every 10 s; critical once, 3 hours ago.
        let spike = now - 3 * 3600 + 130;
        let lines: Vec<Line> = (0..25 * 360)
            .map(|n| now - 25 * 3600 + n * 10)
            .map(|at| {
                let pressure = if at == spike {
                    Pressure::Critical
                } else {
                    Pressure::Normal
                };
                sample(at, pressure, 30_000_000_000 + (at % 7) as u64)
            })
            .collect();
        let kept = compact(lines, now);
        let bytes = render(&kept).len();
        assert!(bytes <= MOST_BYTES, "{bytes} bytes");
        assert!(kept.iter().all(|line| line.at >= now - KEEP));
        let recent: Vec<&Line> = kept.iter().filter(|line| line.at >= now - RECENT).collect();
        assert_eq!(recent.len(), 360);
        assert!(recent.iter().all(|line| line.top.len() == TOP_RECENT));
        let older: Vec<&Line> = kept.iter().filter(|line| line.at < now - RECENT).collect();
        assert!((275..=277).contains(&older.len()), "{}", older.len());
        assert!(older.iter().all(|line| line.top.len() == TOP_OLDER));
        // One per 5 minutes, and the spike is the one its 5 minutes keep.
        for pair in older.windows(2) {
            assert_ne!(pair[0].at.div_euclid(BUCKET), pair[1].at.div_euclid(BUCKET));
        }
        assert!(
            older
                .iter()
                .any(|line| line.at == spike && line.pressure == Pressure::Critical)
        );
        // Compacting again changes nothing.
        assert_eq!(compact(kept.clone(), now), kept);

        // The chart: at most 300 points, the spike among them.
        let points = history(&kept, now);
        assert!(points.len() <= POINTS, "{}", points.len());
        assert!(
            points
                .iter()
                .any(|point| point.pressure == Pressure::Critical)
        );
        assert_eq!(
            points[0].top.as_ref().unwrap().label,
            "cargo test in ~/repos/a-long-worktree-name-0"
        );

        // A ring over its bytes drops its oldest samples first.
        let huge: Vec<Line> = (0..360)
            .map(|n| {
                let mut line = sample(now - n * 10, Pressure::Normal, 1);
                line.top[0].label = "x".repeat(4000);
                line
            })
            .collect();
        let kept = compact(huge, now);
        assert!(render(&kept).len() <= MOST_BYTES);
        assert_eq!(kept.last().unwrap().at, now);
        assert!(kept.len() < 360);
    }
}
