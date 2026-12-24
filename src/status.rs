//! `status`: Prompting Time's status format 2. Trubbish's row says how much space is free and how
//! much its newest scan found can be deleted, such as `358 GiB free · 150 GiB can be deleted`,
//! which the menu bar shows. Below the `low_disk_gib` setting (50 GiB by default) it adds one item
//! to Needs you, `Disk almost full: 41 GiB free · 150 GiB can be deleted`, which goes once there is
//! more free again. Free space is read from the volume each time, one `statfs`, so the warning
//! doesn't wait for a scan; the rest is read from files, since Prompting Time runs `status` often.

use std::path::Path;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use prompting_time_plugin::status::{Agent, Blocker, Dot, Item, Status};
use prompting_time_plugin::{RUN_LOCK, run_lock};

use crate::page_types::{Pressure, ScanStep, Totals};
use crate::settings::Settings;
use crate::{Result, disk, history, memory, run, scan, scan_progress, settings, state};

/// The status group of the low-disk item, as `prompting-time-plugin.json` declares it.
const LOW_DISK: &str = "low-disk";
/// The status group of the memory item, its sibling.
const MEMORY: &str = "memory";
/// How long pressure stays at warning before Trubbish warns; critical warns at once.
const WARN_AFTER: i64 = 2 * 60;

pub fn print() -> Result<()> {
    let state = state::dir()?;
    let home = run::home()?;
    println!(
        "{}",
        serde_json::to_string(&status(&state, &home)).expect("a status is JSON")
    );
    Ok(())
}

fn status(state: &Path, home: &Path) -> Status {
    let mut blockers = Vec::new();
    let settings = settings::load(state).unwrap_or_else(|error| {
        blockers.push(blocker(
            "settings",
            format!("Trubbish can't read its settings: {error}"),
        ));
        Settings::default()
    });
    let newest = scan::newest_judged(state, home).unwrap_or_else(|error| {
        blockers.push(blocker(
            "scan",
            format!("Trubbish can't read its newest scan: {error}"),
        ));
        None
    });
    // The volume now, else as the newest scan ended.
    let free = disk::choose(home)
        .and_then(|disk| disk.free_space())
        .map(|space| space.free)
        .ok()
        .or(newest.as_ref().map(|scan| scan.space.free));
    let totals = newest.as_ref().map(|scan| history::totals(&scan.items));
    let running = run_lock::holder(state, RUN_LOCK, state::NAME).is_some();
    let scanning = running && state.join(state::SCANNING).exists();
    let words = if running {
        let mut words = vec![match free {
            Some(free) => format!("{} free", gib(free)),
            None => "Free space unknown".into(),
        }];
        match totals {
            Some(totals) => words.push(deletable(totals)),
            None if !scanning => words.push("no scan yet".into()),
            None => {}
        }
        if scanning {
            words.push(match scan_progress::read(state).ok().flatten() {
                Some(progress) if progress.step == ScanStep::Checking => {
                    "scanning… checking items".into()
                }
                Some(progress) if progress.step == ScanStep::Saving => "scanning… saving".into(),
                Some(progress) if progress.bytes > 0 => {
                    format!("scanning… {} so far", gib(progress.bytes))
                }
                _ => "scanning…".into(),
            });
        }
        words.join(" · ")
    } else {
        "Not running".into()
    };
    let dot = if scanning { Dot::Running } else { Dot::Idle };
    let mut items = Vec::new();
    if let Some(free) = free.filter(|&free| free < settings.low_disk) {
        let mut title = format!("Disk almost full: {} free", gib(free));
        if let Some(totals) = totals {
            title = format!("{title} · {}", deletable(totals));
        }
        items.push(Item {
            id: LOW_DISK.into(),
            group: LOW_DISK.into(),
            title,
            detail: Some(format!(
                "Trubbish warns below {} free, the low_disk_gib setting.",
                gib(settings.low_disk)
            )),
            dot: Dot::Attention,
            project: None,
            // Hide keeps the item out of Needs you until this changes: until the next scan.
            updated_at: newest
                .as_ref()
                .and_then(|scan| scan.finished_at.parse::<Timestamp>().ok())
                .unwrap_or_else(Timestamp::now)
                .to_string(),
            route: "/".into(),
            actions: Vec::new(),
        });
    }
    if let Ok(Some(current)) = memory::read_current(state) {
        items.extend(memory_item(&current, memory::now()));
    }
    Status::new(Some(Agent { words, dot }), blockers, items, false)
}

/// The memory item while a fresh reading's pressure is critical, or has been at warning or above
/// for 2 minutes, naming the largest group, such as
/// `Memory critical: cargo test in ~/repos/app, 6.1 GiB`.
fn memory_item(current: &memory::Current, now: i64) -> Option<Item> {
    if now - current.sampled_at > memory::FRESH_SECONDS {
        return None;
    }
    let since = current.elevated_since?;
    let title = match current.pressure {
        Pressure::Critical => "Memory critical",
        Pressure::Warning if now - since >= WARN_AFTER => "Memory pressure warning",
        _ => return None,
    };
    let title = match current.biggest() {
        Some(biggest) => format!(
            "{title}: {}, {}",
            biggest.named(),
            gib(biggest.group.footprint)
        ),
        None => title.to_string(),
    };
    Some(Item {
        id: MEMORY.into(),
        group: MEMORY.into(),
        title,
        detail: Some(format!(
            "{} of {} used, swap {} of {}. Trubbish warns when memory pressure stays at warning for 2 minutes or turns critical.",
            gib(current.used),
            gib(current.total),
            gib(current.swap_used),
            gib(current.swap_total)
        )),
        dot: Dot::Attention,
        project: None,
        // Hide keeps the item out of Needs you until pressure rises again.
        updated_at: Timestamp::from_second(since)
            .unwrap_or_else(|_| Timestamp::now())
            .to_string(),
        route: "/".into(),
        actions: Vec::new(),
    })
}

/// Such as `150 GiB can be deleted`.
fn deletable(totals: Totals) -> String {
    format!("{} can be deleted", gib(totals.can_be_deleted))
}

fn blocker(id: &str, title: String) -> Blocker {
    Blocker {
        id: id.into(),
        title,
        dot: Dot::Error,
        route: "/".into(),
        action: None,
    }
}

/// An RFC 3339 time in local time, such as `Dec 23 09:56`; the text itself when it isn't one.
pub fn local(at: &str) -> String {
    at.parse::<Timestamp>()
        .map(|at| {
            at.to_zoned_datetime(TimeZone::system())
                .strftime("%b %-d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| at.to_owned())
}

/// Seconds since 1970 in local time, such as `Dec 23 09:56`.
pub fn local_seconds(seconds: i64) -> String {
    Timestamp::from_second(seconds)
        .map(|at| {
            at.to_zoned_datetime(TimeZone::system())
                .strftime("%b %-d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| seconds.to_string())
}

/// Bytes in GiB, such as `358 GiB`, with one decimal under 10, such as `9.4 GiB`.
pub fn gib(bytes: u64) -> String {
    let gib = bytes as f64 / f64::from(1u32 << 30);
    if gib < 10.0 {
        format!("{gib:.1} GiB")
    } else {
        format!("{gib:.0} GiB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Current, Tracked};
    use crate::page_types::{MemoryGroup, MemoryKind, MemoryVerdict, StopHow, StopVerdict};

    #[test]
    fn memory_warns_after_2_minutes_at_warning_or_at_once_when_critical_naming_the_largest_group() {
        let now = 1_798_050_000;
        let group = |label: &str, kind, footprint| Tracked {
            group: MemoryGroup {
                id: format!("{label}:1:1"),
                kind,
                label: label.into(),
                where_: (kind == MemoryKind::Build).then(|| "~/repos/app".into()),
                footprint,
                cpu_percent: 0.0,
                idle_seconds: 0,
                busy_seconds: 0,
                processes: Vec::new(),
                verdict: MemoryVerdict {
                    is: StopVerdict::CheckFirst,
                    reasons: Vec::new(),
                },
                how: StopHow::Stop,
            },
            root_pid: 1,
            root_start: 1,
            bundle_id: None,
        };
        let mut current = Current {
            sampled_at: now - 5,
            pressure: Pressure::Warning,
            elevated_since: Some(now - 90),
            groups: vec![
                group("macOS and other users", MemoryKind::System, 9 << 30),
                group("cargo test", MemoryKind::Build, 6_550_000_000),
                group("Slack", MemoryKind::App, 1 << 30),
            ],
            ..Current::default()
        };
        assert!(memory_item(&current, now).is_none());
        current.elevated_since = Some(now - 120);
        assert_eq!(
            memory_item(&current, now).unwrap().title,
            "Memory pressure warning: cargo test in ~/repos/app, 6.1 GiB"
        );
        current.pressure = Pressure::Critical;
        current.elevated_since = Some(now - 10);
        let item = memory_item(&current, now).unwrap();
        assert_eq!(
            item.title,
            "Memory critical: cargo test in ~/repos/app, 6.1 GiB"
        );
        assert_eq!(item.group, "memory");
        // A stale reading warns of nothing: Trubbish isn't sampling.
        assert!(memory_item(&current, now + 120).is_none());
        current.pressure = Pressure::Normal;
        current.elevated_since = None;
        assert!(memory_item(&current, now).is_none());
    }

    #[test]
    fn gib_keeps_a_decimal_only_under_10() {
        assert_eq!(gib(0), "0.0 GiB");
        assert_eq!(gib(9_400 << 20), "9.2 GiB");
        assert_eq!(gib(358 << 30), "358 GiB");
    }
}
