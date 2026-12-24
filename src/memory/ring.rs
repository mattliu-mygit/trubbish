//! `memory/samples.jsonl`: the last 24 hours of memory, one line a sample, so a spike can be
//! named after the fact. The sampler appends a line every 10 s and rewrites the file every 5
//! minutes (`compact`): the last hour keeps every sample with its 20 largest groups; before that,
//! one sample in each 5 minutes, the worst (highest pressure, then most used), with its 10
//! largest; nothing older than 24 hours; and at most `MOST_BYTES`, dropping the first written
//! first. The file keeps the order samples were written in, so a clock set back loses none: only
//! a sample more than a day ahead of the clock goes, and each label keeps at most 200 characters.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::page_types::{MemoryPoint, MemoryTop, Pressure};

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
    /// The Mac's CPU, 0 to 100 of the whole Mac; null when it wasn't known (`Current::cpu_known`
    /// false), such as after sleep. Required: a line without it, written before Trubbish read the
    /// CPU, doesn't parse and `read` leaves it out.
    #[serde(deserialize_with = "Option::deserialize")]
    pub cpu_percent: Option<f64>,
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
        .mode(0o600)
        .open(path)?;
    file.write_all(format!("{}\n", serde_json::to_string(line).expect("a line is JSON")).as_bytes())
}

/// Every sample in the file, in the order written; a line that isn't one, such as a half-written
/// last line, is left out.
pub fn read(state: &Path) -> Vec<Line> {
    let text = fs::read_to_string(path(state)).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Rewrites the file as `compact` keeps it.
pub fn rewrite(state: &Path, now: i64) -> std::io::Result<()> {
    let kept = compact(read(state), now);
    eevee_os::fs::write_atomic(&path(state), render(&kept).as_bytes(), 0o600)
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

/// What the ring keeps of `lines`, in the order written, at `now`.
pub fn compact(lines: Vec<Line>, now: i64) -> Vec<Line> {
    // Each 5 minutes' place in `kept`, at its first sample.
    let mut older: BTreeMap<i64, usize> = BTreeMap::new();
    let mut kept: Vec<Line> = Vec::new();
    for mut line in lines {
        if line.at < now - KEEP || line.at > now + KEEP {
            continue;
        }
        for top in &mut line.top {
            top.label = super::cap(std::mem::take(&mut top.label));
        }
        if line.at >= now - RECENT {
            line.top.truncate(TOP_RECENT);
            kept.push(line);
            continue;
        }
        line.top.truncate(TOP_OLDER);
        let bucket = line.at.div_euclid(BUCKET);
        match older.get(&bucket) {
            Some(&at) if worse(&kept[at]) >= worse(&line) => {}
            Some(&at) => kept[at] = line,
            None => {
                older.insert(bucket, kept.len());
                kept.push(line);
            }
        }
    }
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
    let mut chosen = chosen;
    chosen.sort_by_key(|line| line.at);
    chosen
        .into_iter()
        .map(|line| MemoryPoint {
            at: line.at,
            pressure: line.pressure,
            used: line.used,
            swap_used: line.swap_used,
            cpu_percent: line.cpu_percent,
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
            cpu_percent: Some(0.0),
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

        // A ring over its bytes drops its first written samples first; a long label is cut.
        let huge: Vec<Line> = (0..1200)
            .map(|n| {
                let mut line = sample(now - 3597 + n * 3, Pressure::Normal, 1);
                line.top[0].label = "x".repeat(4000);
                line
            })
            .collect();
        let kept = compact(huge, now);
        assert!(render(&kept).len() <= MOST_BYTES);
        assert_eq!(kept.last().unwrap().at, now);
        assert!(kept.len() < 1200);
        assert_eq!(kept[0].top[0].label.chars().count(), 200);
    }

    fn short(at: i64, label: &str) -> Line {
        Line {
            at,
            pressure: Pressure::Normal,
            used: 1,
            compressed: 0,
            swap_used: 0,
            cpu_percent: Some(0.0),
            top: vec![Top {
                label: label.into(),
                footprint: 1,
            }],
        }
    }

    #[test]
    fn a_line_without_cpu_is_skipped() {
        let state = tempfile::tempdir().unwrap();
        let mut with = short(1_798_050_000, "a");
        with.cpu_percent = Some(31.0);
        append(state.path(), &with).unwrap();
        // A sample whose CPU wasn't known is kept, as unknown.
        let mut unknown = short(1_798_050_005, "c");
        unknown.cpu_percent = None;
        append(state.path(), &unknown).unwrap();
        // A line as Trubbish wrote it before it read the Mac's CPU.
        let mut old = serde_json::to_value(short(1_798_050_010, "b")).unwrap();
        old.as_object_mut().unwrap().remove("cpu_percent");
        let file = path(state.path());
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str(&format!("{old}\n"));
        fs::write(&file, text).unwrap();
        assert_eq!(read(state.path()), [with, unknown]);
    }

    #[test]
    fn history_carries_cpu() {
        let now = 1_798_050_000;
        let mut line = short(now - 10, "a");
        line.cpu_percent = Some(31.0);
        let mut unknown = short(now - 5, "a");
        unknown.cpu_percent = None;
        let points = history(&[line, unknown], now);
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].cpu_percent, Some(31.0));
        assert_eq!(points[1].cpu_percent, None);
    }

    #[test]
    fn a_long_label_is_shortened_rather_than_emptying_the_ring() {
        let now = 1_798_050_000;
        let lines: Vec<Line> = (0..360)
            .rev()
            .map(|n| short(now - n * 10, &"x".repeat(300 << 10)))
            .collect();
        let kept = compact(lines, now);
        assert_eq!(kept.len(), 360);
        assert!(
            kept.iter()
                .all(|line| line.top[0].label.chars().count() <= 200)
        );
    }

    #[test]
    fn the_clock_set_back_keeps_the_samples_written_before_in_their_order() {
        let then = 1_798_050_000;
        // An hour of samples, then the clock goes back 2 hours and 3 more are written.
        let mut lines: Vec<Line> = (0..360).rev().map(|n| short(then - n * 10, "a")).collect();
        let now = then - 7200 + 20;
        lines.extend((0..3).map(|n| short(then - 7200 + n * 10, "b")));
        let kept = compact(lines, now);
        assert_eq!(kept.len(), 363);
        assert_eq!(kept.last().unwrap().top[0].label, "b");
        assert_eq!(kept[0].at, then - 3590);
        // More than a day ahead is a mistake, and goes.
        assert!(compact(vec![short(now + KEEP + 61, "c")], now).is_empty());
    }
}
