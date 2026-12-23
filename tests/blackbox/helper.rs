//! Scans on Prompting Time's storage helper (`Trubbish::on_helper`): what its listings mark, and
//! what its refusals of `holders` mean.

use serde_json::{Value, json};

use crate::common::*;

fn old() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 60 * 86_400
}

/// The folder at `path` (names from the root down) in the scan's first root.
fn node<'a>(scan: &'a Value, path: &[&str]) -> &'a Value {
    let mut at = &scan["roots"][0];
    for name in path {
        at = at["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|child| child["name"] == *name)
            .unwrap_or_else(|| panic!("no {name} in {at:#}"));
    }
    at
}

fn reasons(item: &Value) -> String {
    item["verdict"]["reasons"].to_string()
}

/// Two folders whose names aren't UTF-8 and show alike: each is listed by its id, under a name of
/// its own, with what's in it; an item in one is never offered, since nothing can name it to the
/// helper by path.
#[test]
fn names_that_are_not_utf8_are_listed_apart_and_never_offered() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(
        400 * GIB,
        json!([
            {"path": "~/w", "kind": "folder"},
            {"path": "~/w/a1", "kind": "folder", "shows": "a\u{FFFD}"},
            {"path": "~/w/a1/package.json", "kind": "file", "blocks": 1, "mtime": old()},
            {"path": "~/w/a1/node_modules", "kind": "folder"},
            {"path": "~/w/a1/node_modules/big", "kind": "file", "blocks": 2 * GIB, "mtime": old()},
            {"path": "~/w/a2", "kind": "folder", "shows": "a\u{FFFD}"},
            {"path": "~/w/a2/data.bin", "kind": "file", "blocks": GIB, "mtime": old()},
        ]),
    );
    let scan = trubbish.scan_once();
    assert_eq!(scan["problems"], json!([]), "{scan:#}");
    assert_eq!(node(&scan, &["w", "a\u{FFFD}"])["blocks"], 2 * GIB + 1);
    assert_eq!(node(&scan, &["w", "a\u{FFFD} (2)"])["blocks"], GIB);
    let id = trubbish.path("~/w/a\u{FFFD}/node_modules");
    let item = Trubbish::item(&scan, &id);
    assert_eq!(item["verdict"]["is"], "in_use", "{item:#}");
    assert!(reasons(&item).contains("isn't UTF-8"), "{item:#}");
}

/// A folder with folders deeper than the helper measures: the walk follows it as deep as the
/// helper measures and no further, shows it Not fully measured, and never offers it.
#[test]
fn a_folder_too_deep_for_the_helper_is_measured_short_and_never_offered() {
    let trubbish = Trubbish::on_helper();
    let mut entries = vec![
        json!({"path": "~/app", "kind": "folder"}),
        json!({"path": "~/app/package.json", "kind": "file", "blocks": 1, "mtime": old()}),
        json!({"path": "~/app/node_modules", "kind": "folder"}),
    ];
    let mut deep = "~/app/node_modules".to_owned();
    for _ in 0..300 {
        deep.push_str("/d");
        entries.push(json!({"path": deep, "kind": "folder"}));
    }
    entries.push(json!({"path": format!("{deep}/x"), "kind": "folder", "too_deep": true}));
    entries.push(
        json!({"path": format!("{deep}/x/big"), "kind": "file", "blocks": 2 * GIB, "mtime": old()}),
    );
    trubbish.disk(400 * GIB, json!(entries));
    let scan = trubbish.scan_once();
    assert_eq!(scan["problems"], json!([]), "{scan:#}");
    let modules = node(&scan, &["app", "node_modules"]);
    assert_eq!(modules["measured_short"], true, "{modules:#}");
    let id = trubbish.path("~/app/node_modules");
    let item = Trubbish::item(&scan, &id);
    assert_eq!(item["verdict"]["is"], "in_use", "{item:#}");
    assert!(reasons(&item).contains("more than 256 deep"), "{item:#}");
}

/// The helper won't say what holds what Prompting Time keeps, or its roots: a check that asks
/// finds nothing holding it rather than failing, and an item holding what Prompting Time keeps is
/// never offered for that reason.
#[test]
fn holders_refused_for_what_prompting_time_keeps_or_a_root_fail_no_check() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(
        400 * GIB,
        json!([
            {"path": "~/.cache", "kind": "folder"},
            {"path": "~/.cache/uv", "kind": "folder"},
            {"path": "~/.cache/uv/.lock", "kind": "file", "blocks": 0, "mtime": old(), "protected": true},
            {"path": "~/.cache/uv/data", "kind": "file", "blocks": 2 * GIB, "mtime": old()},
            // An item whose project is the temporary folder, a root of the helper's.
            {"path": format!("{TEMPORARY}/package.json"), "kind": "file", "blocks": 1, "mtime": old()},
            {"path": format!("{TEMPORARY}/node_modules"), "kind": "folder"},
            {"path": format!("{TEMPORARY}/node_modules/big"), "kind": "file", "blocks": 2 * GIB, "mtime": old()},
        ]),
    );
    let scan = trubbish.scan_once();
    let uv = Trubbish::item(&scan, &trubbish.path("~/.cache/uv"));
    let tool = uv["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["check"] == "tool")
        .unwrap();
    assert_eq!(tool["in_use"], false, "{uv:#}");
    assert!(reasons(&uv).contains("Prompting Time keeps it"), "{uv:#}");
    let modules = Trubbish::item(&scan, &format!("{TEMPORARY}/node_modules"));
    assert_eq!(modules["verdict"]["is"], "can_be_deleted", "{modules:#}");
}
