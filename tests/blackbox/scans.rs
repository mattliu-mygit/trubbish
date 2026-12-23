//! `run`, `scan-now`, `view`, and `status`: a scan on Scan now, never as Trubbish starts, the
//! newest scan for the page, and the words on Trubbish's row. The schedule's timing, off by
//! default, is `run.rs`'s unit test.

use std::time::Duration;

use serde_json::{Value, json};

use crate::common::*;

fn file(path: &str, private: u64, blocks: u64) -> Value {
    json!({"path": path, "kind": "file", "private": private, "blocks": blocks})
}

fn folder(path: &str) -> Value {
    json!({"path": path, "kind": "folder"})
}

/// Each node of `node` as `name private-MiB/blocks-MiB`, indented by depth.
fn outline(node: &Value) -> Vec<String> {
    fn walk(node: &Value, depth: usize, lines: &mut Vec<String>) {
        lines.push(format!(
            "{}{} {}/{}{}",
            "  ".repeat(depth),
            node["name"].as_str().unwrap(),
            node["private"].as_u64().unwrap() / MIB,
            node["blocks"].as_u64().unwrap() / MIB,
            if node["unreadable"] == true {
                " not readable"
            } else {
                ""
            }
        ));
        for child in node["children"].as_array().unwrap() {
            walk(child, depth + 1, lines);
        }
    }
    let mut lines = Vec::new();
    walk(node, 0, &mut lines);
    lines
}

#[test]
fn run_scans_only_on_scan_now_and_view_shows_the_largest_items() {
    let trubbish = Trubbish::new();
    trubbish.disk(
        358 * GIB,
        json!([
            folder("~/repos"),
            folder("~/repos/app"),
            folder("~/repos/app/node_modules"),
            // Clones of a package store: deleting frees far less than du counts.
            file("~/repos/app/node_modules/pkg", 34 * MIB, 332 * MIB),
            folder("~/repos/app/target"),
            file("~/repos/app/target/build", 2 * GIB, 2 * GIB),
            file("~/notes.txt", MIB, MIB),
            {"path": "~/Pictures", "kind": "unreadable"},
            folder(&format!("{TEMPORARY}/worktree")),
            file(&format!("{TEMPORARY}/worktree/big.log"), 500 * MIB, 500 * MIB),
        ]),
    );
    let view = trubbish.json(&["view"]);
    assert_eq!(view["scan"], Value::Null);
    assert_eq!(view["running"], false);

    let _running = trubbish.start();
    // Starting doesn't scan: the loop has looked several times, and there is no scan.
    std::thread::sleep(Duration::from_millis(1000));
    assert!(trubbish.scans().is_empty(), "{:?}", trubbish.scans());
    assert!(!trubbish.state.join("scanning").exists());
    let view = trubbish.json(&["view"]);
    assert_eq!(view["running"], true);
    assert_eq!(view["scan"], Value::Null);
    assert!(
        trubbish
            .checked_status()
            .to_string()
            .contains("358 GiB free · no scan yet")
    );

    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || trubbish.scans().len() == 1);
    let view = trubbish.json(&["view"]);
    assert_eq!(view["running"], true);
    let scan = &view["scan"];
    assert_eq!(scan["format"], 1);
    assert_eq!(
        scan["space"],
        json!({"total": 1000 * GIB, "free": 358 * GIB})
    );
    assert_eq!(scan["problems"], json!([]));
    assert_eq!(scan["smallest"], 100 * MIB);
    let home = trubbish.home.display().to_string();
    assert_eq!(
        outline(&scan["roots"][0]),
        [
            format!("{home} 2083/2381"),
            "  repos 2082/2380".into(),
            "    app 2082/2380".into(),
            "      target 2048/2048".into(),
            "        build 2048/2048".into(),
            "      node_modules 34/332".into(),
            "        pkg 34/332".into(),
            "  Pictures 0/0 not readable".into(),
        ]
    );
    assert_eq!(
        outline(&scan["roots"][1]),
        [
            format!("{TEMPORARY} 500/500"),
            "  worktree 500/500".into(),
            "    big.log 500/500".into(),
        ]
    );
}

#[test]
fn status_says_how_much_is_free_and_that_a_scan_runs() {
    let trubbish = Trubbish::new();
    let stopped = trubbish.checked_status();
    assert_eq!(stopped["agent"]["words"], "Not running");
    assert_eq!(stopped["items"], json!([]));

    trubbish.disk(358 * GIB, json!([]));
    let _running = trubbish.start();
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || trubbish.scans().len() == 1);
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    let status = trubbish.checked_status();
    assert_eq!(
        status["agent"],
        json!({"words": "358 GiB free · 0.0 GiB can be deleted", "dot": "idle"})
    );

    // As `trubbish run` writes it while a scan runs.
    std::fs::write(trubbish.state.join("scanning"), "2026-12-23T10:00:00Z\n").unwrap();
    let status = trubbish.checked_status();
    assert_eq!(
        status["agent"],
        json!({"words": "358 GiB free · 0.0 GiB can be deleted · scanning…", "dot": "running"})
    );
}

#[test]
fn scan_progress_says_what_a_running_scan_has_counted_so_far() {
    let trubbish = Trubbish::new();
    trubbish.disk(
        358 * GIB,
        json!([
            file("~/a.bin", 2 * GIB, 2 * GIB),
            folder("~/sub"),
            folder("~/sub/deep"),
            file("~/sub/deep/b.bin", GIB, GIB),
            file("~/sub/c.txt", MIB, MIB),
        ]),
    );
    assert_eq!(trubbish.json(&["scan-progress"])["progress"], Value::Null);
    let gate = trubbish.root.join("scan-gate");
    std::fs::create_dir_all(&gate).unwrap();
    let _running = trubbish.start_with(&[("TRUBBISH_TEST_SCAN_GATE", &gate)]);
    trubbish.ok(&["scan-now"]);
    // The scan waits at the gate once it has walked the home folder.
    let mut progress = Value::Null;
    wait_for("the home folder's progress", || {
        progress = trubbish.json(&["scan-progress"])["progress"].clone();
        progress["files"] == 3
    });
    let home = trubbish.home.display().to_string();
    assert_eq!(progress["step"], "walking");
    assert_eq!(progress["root"], home.as_str());
    // The home folder, sub, and deep.
    assert_eq!(progress["folders"], 3);
    assert_eq!(progress["bytes"], 3 * GIB + MIB);
    assert!(progress["started_at"].is_string());
    assert!(progress["elapsed_seconds"].is_u64());
    assert_eq!(progress["steps"][0]["step"], "walking");
    assert!(progress["files_per_second"].is_u64());
    // The disk map so far: the folder in the home folder, and the folder in that.
    assert_eq!(
        progress["tiles"],
        json!([{
            "path": "~/sub", "rest": false, "private": GIB + MIB, "blocks": GIB + MIB, "files": 2,
            "busy": false, "folded": 0,
            "children": [{
                "path": "~/sub/deep", "rest": false, "private": GIB, "blocks": GIB, "files": 1,
                "busy": false, "folded": 0, "children": []
            }]
        }])
    );
    let log: Vec<&str> = progress["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        log[..3],
        [
            "Walking ~",
            "~/sub/deep: 1.0 GiB, 1 file",
            "~/sub: 1.0 GiB, 2 files"
        ]
    );
    assert!(
        log[3].starts_with("Walked ~: 3 files, 3.0 GiB in "),
        "{log:?}"
    );
    assert!(progress["log"][0]["at"].is_string());
    assert!(trubbish.json(&["view"])["scanning_since"].is_string());
    assert!(
        trubbish.checked_status()["agent"]["words"]
            .as_str()
            .unwrap()
            .ends_with("scanning… 3.0 GiB so far"),
    );

    std::fs::write(gate.join("go"), "").unwrap();
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    assert_eq!(trubbish.json(&["scan-progress"])["progress"], Value::Null);
}

#[test]
fn scan_now_scans_again_and_view_shows_the_newer_scan() {
    let trubbish = Trubbish::new();
    assert!(
        trubbish
            .refused(&["scan-now"])
            .contains("Trubbish isn't running")
    );
    let _running = trubbish.start();
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || trubbish.scans().len() == 1);
    let first = trubbish.json(&["view"])["scan"]["started_at"].clone();

    // Scan files are named by the second a scan starts.
    std::thread::sleep(Duration::from_millis(1100));
    trubbish.disk(
        120 * GIB,
        json!([folder("~/cache"), file("~/cache/blob", 3 * GIB, 3 * GIB)]),
    );
    assert!(trubbish.ok(&["scan-now"]).contains("scanning now"));
    wait_for("the second scan", || trubbish.scans().len() == 2);
    let scan = trubbish.json(&["view"])["scan"].clone();
    assert_ne!(scan["started_at"], first);
    assert_eq!(scan["space"]["free"], 120 * GIB);
    assert_eq!(scan["roots"][0]["children"][0]["name"], "cache");
}

#[test]
fn a_second_run_refuses_and_sigterm_stops_the_first() {
    let trubbish = Trubbish::new();
    let mut running = trubbish.start();
    let second = trubbish.refused(&["run"]);
    assert!(second.contains("is already running Trubbish"), "{second}");
    running.signal(libc::SIGTERM);
    running.wait_ended(Duration::from_secs(2));
    assert!(trubbish.log().contains("stopped"), "{}", trubbish.log());
    assert_eq!(trubbish.checked_status()["agent"]["words"], "Not running");
}

#[test]
fn a_root_that_is_missing_is_reported_and_the_rest_still_scans() {
    let trubbish = Trubbish::new();
    // A disk without the temporary folder.
    let home = trubbish.home.display().to_string();
    std::fs::write(
        trubbish.root.join("disk.json"),
        json!({"space": {"total": GIB, "free": GIB}, "entries": [folder(&home)]}).to_string(),
    )
    .unwrap();
    let _running = trubbish.start();
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || trubbish.scans().len() == 1);
    let scan = trubbish.json(&["view"])["scan"].clone();
    assert_eq!(scan["roots"].as_array().unwrap().len(), 1);
    assert_eq!(
        scan["problems"],
        json!([format!("{TEMPORARY} is not a folder")])
    );
    wait_for("the problem in the log", || {
        trubbish.log().contains("is not a folder")
    });
}

#[test]
fn scan_now_while_a_scan_runs_says_so_and_no_second_scan_starts() {
    let trubbish = Trubbish::new();
    trubbish.disk(358 * GIB, json!([file("~/a.bin", 2 * GIB, 2 * GIB)]));
    let gate = trubbish.root.join("scan-gate");
    std::fs::create_dir_all(&gate).unwrap();
    let _running = trubbish.start_with(&[("TRUBBISH_TEST_SCAN_GATE", &gate)]);
    assert!(trubbish.ok(&["scan-now"]).contains("scanning now"));
    // The scan waits at the gate after the home folder.
    wait_for("the scan to start", || {
        trubbish.state.join("scanning").exists()
    });
    let said = trubbish.ok(&["scan-now"]);
    assert!(said.contains("already scanning, since "), "{said}");
    assert!(!trubbish.state.join("scan-now").exists());

    std::fs::write(gate.join("go"), "").unwrap();
    wait_for("the scan to end", || {
        trubbish.scans().len() == 1 && !trubbish.state.join("scanning").exists()
    });
    // Long enough for a second scan, had one been asked for, to take its request.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(trubbish.scans().len(), 1);
    assert!(!trubbish.state.join("scanning").exists());
}

#[test]
fn a_scan_skips_while_another_process_holds_the_scan_lock() {
    let trubbish = Trubbish::new();
    trubbish.disk(358 * GIB, json!([file("~/a.bin", 2 * GIB, 2 * GIB)]));
    let scans = trubbish.state.join("scans");
    std::fs::create_dir_all(&scans).unwrap();
    // This test's process stands in for another Trubbish scanning the same state folder.
    let held = std::fs::File::create(scans.join("scan.lock")).unwrap();
    held.lock().unwrap();
    let _running = trubbish.start();
    trubbish.ok(&["scan-now"]);
    wait_for("the scan to skip", || {
        trubbish.log().contains("another process is scanning")
    });
    assert!(trubbish.scans().is_empty());
    assert!(!trubbish.state.join("scanning").exists());

    drop(held);
    trubbish.ok(&["scan-now"]);
    wait_for("the scan once the lock is free", || {
        trubbish.scans().len() == 1
    });
}
