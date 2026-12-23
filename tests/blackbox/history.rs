//! Thirty days of scans: `history.jsonl` with each scan's totals, pruning after each scan, each
//! item's size a day before; and `status`'s line and its Disk almost full item.

use std::fs;

use jiff::Timestamp;
use serde_json::{Value, json};

use crate::common::*;

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;

fn file(path: &str, private: u64) -> Value {
    let old = Timestamp::now().as_second() - 5 * DAY;
    json!({"path": path, "kind": "file", "private": private, "blocks": private, "mtime": old})
}

fn folder(path: &str) -> Value {
    json!({"path": path, "kind": "folder"})
}

/// A clean worktree nothing uses (Check first) holding Rust build output (Can be deleted), and
/// build output in a project outside it.
fn machine(trubbish: &Trubbish, free: u64, target: u64) {
    trubbish.machine(
        free,
        json!([
            folder("~/repos"),
            folder("~/repos/wt"),
            file("~/repos/wt/.git", 1),
            file("~/repos/wt/Cargo.toml", 1),
            file("~/repos/wt/data.bin", GIB),
            folder("~/repos/wt/target"),
            file("~/repos/wt/target/build", target),
            folder("~/repos/app"),
            file("~/repos/app/Cargo.toml", 1),
            folder("~/repos/app/target"),
            file("~/repos/app/target/build", 2 * GIB),
        ]),
        json!({"git": {"~/repos/wt": {}}}),
    );
}

/// `scan` as an earlier scan that started `ago` seconds ago, saved under its time's name.
fn earlier(trubbish: &Trubbish, scan: &Value, ago: i64) -> std::path::PathBuf {
    let at = Timestamp::from_second(Timestamp::now().as_second() - ago).unwrap();
    let mut scan = scan.clone();
    scan["started_at"] = at.to_string().into();
    scan["finished_at"] = at.to_string().into();
    let path = trubbish
        .state
        .join("scans")
        .join(format!("{}.json", at.strftime("%Y-%m-%dT%H-%M-%SZ")));
    fs::write(&path, scan.to_string()).unwrap();
    path
}

fn history(trubbish: &Trubbish) -> Vec<Value> {
    fs::read_to_string(trubbish.state.join("scans/history.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The worktree's 9 GiB hold its 8 GiB build output: Can be deleted counts the two build outputs,
/// 10 GiB, and Check first only the worktree's own 1 GiB, not the 8 GiB again.
#[test]
fn totals_count_a_nested_item_once_in_view_and_in_the_history() {
    let trubbish = Trubbish::new();
    machine(&trubbish, 358 * GIB, 8 * GIB);
    let scan = trubbish.scan_once();
    assert_eq!(
        Trubbish::item(&scan, &trubbish.path("~/repos/wt"))["verdict"],
        json!({"is": "check_first"})
    );
    let view = trubbish.json(&["view"]);
    let totals = json!({"can_be_deleted": 10 * GIB, "check_first": GIB + 2});
    assert_eq!(view["totals"], totals);
    let lines = history(&trubbish);
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0],
        json!({
            "at": scan["finished_at"],
            "free": 358 * GIB,
            "used": 642 * GIB,
            "can_be_deleted": 10 * GIB,
            "check_first": GIB + 2,
        })
    );
    assert_eq!(view["history"], json!(lines));
}

/// Each item gets its size in the scan nearest 24 hours before, among those 12 to 36 hours
/// before; an item that scan didn't list gets none. Scan files and history lines more than 30
/// days old go after the scan; younger ones stay.
#[test]
fn a_scan_compares_with_yesterdays_and_prunes_what_is_older_than_30_days() {
    let trubbish = Trubbish::new();
    machine(&trubbish, 358 * GIB, 8 * GIB);
    let first = trubbish.scan_once();
    for path in trubbish.scans() {
        fs::remove_file(path).unwrap();
    }
    let app = trubbish.path("~/repos/app/target");
    let wt_target = trubbish.path("~/repos/wt/target");
    // Yesterday the worktree's build output was 3 GiB, and the other wasn't listed.
    let mut yesterday = first.clone();
    let items = yesterday["items"].as_array_mut().unwrap();
    items.retain(|item| item["id"] != app.as_str());
    for item in items.iter_mut() {
        if item["id"] == wt_target.as_str() {
            item["private"] = (3 * GIB).into();
        }
    }
    let day_before = earlier(&trubbish, &yesterday, DAY + HOUR);
    // Nearer now, but further from 24 hours.
    let mut morning = first.clone();
    for item in morning["items"].as_array_mut().unwrap() {
        item["private"] = 0.into();
    }
    let kept = earlier(&trubbish, &morning, 13 * HOUR);
    let month = earlier(&trubbish, &first, 29 * DAY);
    let too_old = earlier(&trubbish, &first, 31 * DAY);
    let line = |ago: i64| {
        let at = Timestamp::from_second(Timestamp::now().as_second() - ago).unwrap();
        json!({"at": at.to_string(), "free": GIB, "used": GIB, "can_be_deleted": 0, "check_first": 0})
    };
    let month_line = line(29 * DAY);
    let mut lines = vec![line(31 * DAY), month_line.clone()];
    lines.extend(history(&trubbish));
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(trubbish.state.join("scans/history.jsonl"), text).unwrap();

    machine(&trubbish, 340 * GIB, 26 * GIB);
    let _running = trubbish.start();
    trubbish.ok(&["scan-now"]);
    wait_for("the scan older than 30 days to go", || !too_old.exists());
    let scan = trubbish.json(&["view"])["scan"].clone();
    let yesterday_at = Timestamp::from_second(Timestamp::now().as_second() - DAY - HOUR).unwrap();
    let change = &Trubbish::item(&scan, &wt_target)["change"];
    assert_eq!(change["was"], 3 * GIB);
    let since: Timestamp = change["since"].as_str().unwrap().parse().unwrap();
    assert!(
        (since.as_second() - yesterday_at.as_second()).abs() < 60,
        "{change}"
    );
    assert_eq!(
        Trubbish::item(&scan, &app)["change"]["was"],
        Value::Null,
        "the scan a day before didn't list it"
    );

    assert!(day_before.exists() && kept.exists() && month.exists());
    let lines = history(&trubbish);
    assert_eq!(lines.len(), 3, "{lines:#?}");
    assert_eq!(lines[0], month_line);
    assert_eq!(lines[2]["free"], 340 * GIB);
    assert_eq!(lines[2]["can_be_deleted"], 28 * GIB);
}

/// With no scan 12 to 36 hours before, no item has a change.
#[test]
fn the_first_scan_has_nothing_to_compare_with() {
    let trubbish = Trubbish::new();
    machine(&trubbish, 358 * GIB, 8 * GIB);
    let scan = trubbish.scan_once();
    for item in scan["items"].as_array().unwrap() {
        assert_eq!(item["change"], Value::Null, "{item}");
    }
}

#[test]
fn status_says_what_can_be_deleted_and_warns_below_the_threshold_until_free_space_is_back() {
    let trubbish = Trubbish::new();
    machine(&trubbish, 41 * GIB, 8 * GIB);
    let _running = trubbish.start();
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || trubbish.scans().len() == 1);
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    let status = trubbish.checked_status();
    assert_eq!(
        status["agent"],
        json!({"words": "41 GiB free · 10 GiB can be deleted", "dot": "idle"})
    );
    let items = status["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{status}");
    assert_eq!(items[0]["group"], "low-disk");
    assert_eq!(
        items[0]["title"],
        "Disk almost full: 41 GiB free · 10 GiB can be deleted"
    );
    assert_eq!(items[0]["dot"], "attention");
    assert_eq!(items[0]["route"], "/");

    // Free space is read from the volume, so the item goes without waiting for a scan.
    machine(&trubbish, 60 * GIB, 8 * GIB);
    let status = trubbish.checked_status();
    assert_eq!(status["items"], json!([]));
    assert_eq!(
        status["agent"]["words"],
        "60 GiB free · 10 GiB can be deleted"
    );

    // A threshold above the free space brings it back.
    trubbish.ok(&["save-settings", r#"{"low_disk_gib": 100}"#]);
    let status = trubbish.checked_status();
    assert_eq!(
        status["items"][0]["title"],
        "Disk almost full: 60 GiB free · 10 GiB can be deleted"
    );
}
