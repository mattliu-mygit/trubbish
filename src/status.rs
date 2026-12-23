//! `status`: Prompting Time's status format 2. Trubbish's row says how much space is free and when
//! it last scanned, such as `358 GiB free · scanned 00:52`, which the menu bar shows. It reads files
//! only, since Prompting Time runs it often. Phase 3 adds the low-disk item.

use std::path::Path;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use prompting_time_plugin::run_lock;
use prompting_time_plugin::status::{Agent, Blocker, Dot, Status};

use crate::page_types::Scan;
use crate::{Result, scan, settings, state};

pub fn print() -> Result<()> {
    let state = state::dir()?;
    println!(
        "{}",
        serde_json::to_string(&status(&state)).expect("a status is JSON")
    );
    Ok(())
}

fn status(state: &Path) -> Status {
    let mut blockers = Vec::new();
    if let Err(error) = settings::load(state) {
        blockers.push(blocker(
            "settings",
            format!("Trubbish can't read its settings: {error}"),
        ));
    }
    let newest = scan::newest(state).unwrap_or_else(|error| {
        blockers.push(blocker(
            "scan",
            format!("Trubbish can't read its newest scan: {error}"),
        ));
        None
    });
    let running = run_lock::holder(state, state::NAME).is_some();
    let scanning = running && state.join(state::SCANNING).exists();
    let words = match (running, &newest) {
        (false, _) => "Not running".to_string(),
        (true, None) if scanning => "Scanning…".to_string(),
        (true, None) => "No scan yet".to_string(),
        (true, Some(scan)) if scanning => format!("{} · scanning…", summary(scan)),
        (true, Some(scan)) => summary(scan),
    };
    let dot = if scanning { Dot::Running } else { Dot::Idle };
    Status::new(Some(Agent { words, dot }), blockers, Vec::new())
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

/// Such as `358 GiB free · scanned 00:52`, or `· scanned Dec 22 23:10` for a scan before today.
fn summary(scan: &Scan) -> String {
    let free = gib(scan.space.free);
    match scan.finished_at.parse::<Timestamp>() {
        Ok(at) => {
            let at = at.to_zoned_datetime(TimeZone::system());
            let today = Timestamp::now()
                .to_zoned_datetime(TimeZone::system())
                .date();
            let format = if at.date() == today {
                "%H:%M"
            } else {
                "%b %-d %H:%M"
            };
            format!("{free} free · scanned {}", at.strftime(format))
        }
        Err(_) => format!("{free} free"),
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
    use super::gib;

    #[test]
    fn gib_keeps_a_decimal_only_under_10() {
        assert_eq!(gib(0), "0.0 GiB");
        assert_eq!(gib(9_400 << 20), "9.2 GiB");
        assert_eq!(gib(358 << 30), "358 GiB");
    }
}
