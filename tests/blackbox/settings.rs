//! `get-settings` and `save-settings`, and the next scan using what they saved.

use serde_json::{Value, json};

use crate::common::*;

#[test]
fn settings_save_check_and_apply_to_the_next_scan() {
    let trubbish = Trubbish::new();
    assert_eq!(
        trubbish.json(&["get-settings"]),
        json!({"smallest_mib": 100, "recent_hours": 24})
    );
    let refused = trubbish.refused(&["save-settings", r#"{"smallest_mib": 2}"#]);
    assert!(refused.contains("smallest_mib"), "{refused}");
    assert_eq!(
        trubbish.json(&["save-settings", r#"{"smallest_mib": 16}"#]),
        json!({"smallest_mib": 16, "recent_hours": 24})
    );
    assert_eq!(
        trubbish.json(&["get-settings"]),
        json!({"smallest_mib": 16, "recent_hours": 24})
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
