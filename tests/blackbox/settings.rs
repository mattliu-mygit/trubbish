//! `get-settings` and `save-settings`, and the next scan using what they saved.

use serde_json::{Value, json};

use crate::common::*;

#[test]
fn settings_save_check_and_apply_to_the_next_scan() {
    let trubbish = Trubbish::new();
    assert_eq!(
        trubbish.json(&["get-settings"]),
        json!({"smallest_mib": 100, "recent_hours": 24, "scan_every_hours": 6, "low_disk_gib": 50, "chat_ai": "Claude Code", "chat_level": "ask"})
    );
    let refused = trubbish.refused(&["save-settings", r#"{"smallest_mib": 2}"#]);
    assert!(refused.contains("smallest_mib"), "{refused}");
    assert_eq!(
        trubbish.json(&["save-settings", r#"{"smallest_mib": 16}"#]),
        json!({"smallest_mib": 16, "recent_hours": 24, "scan_every_hours": 6, "low_disk_gib": 50, "chat_ai": "Claude Code", "chat_level": "ask"})
    );
    assert_eq!(
        trubbish.json(&["get-settings"]),
        json!({"smallest_mib": 16, "recent_hours": 24, "scan_every_hours": 6, "low_disk_gib": 50, "chat_ai": "Claude Code", "chat_level": "ask"})
    );

    trubbish.disk(
        GIB,
        json!([{"path": "~/small.bin", "kind": "file", "private": 20 * MIB, "blocks": 20 * MIB}]),
    );
    let _running = trubbish.start();
    wait_for("the first scan", || trubbish.scans().len() == 1);
    let scan: Value = trubbish.json(&["view"])["scan"].clone();
    assert_eq!(scan["smallest"], 16 * MIB);
    assert_eq!(scan["roots"][0]["children"][0]["name"], "small.bin");
}

/// `smallest_mib = 100.0` fits the schema, which counts 100.0 as an integer; `status` and a scan
/// read it as 100.
#[test]
fn a_setting_written_as_100_point_0_works() {
    let trubbish = Trubbish::new();
    std::fs::create_dir_all(&trubbish.state).unwrap();
    std::fs::write(
        trubbish.state.join("settings.toml"),
        "smallest_mib = 100.0\n",
    )
    .unwrap();
    let status = trubbish.checked_status();
    assert_eq!(status["blockers"], json!([]), "{status}");
    let scan = trubbish.scan_once();
    assert_eq!(scan["smallest"], 100 * MIB);
}
