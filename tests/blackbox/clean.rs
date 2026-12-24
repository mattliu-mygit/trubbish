//! Cleaning: `clean --print`, then `clean --expect` as Prompting Time runs it once Matt confirms,
//! and the running Trubbish's sandboxed remover, on real folders in the test's own temporary home
//! folder. The fake disk tells the scan and the remover's checks what the machine holds; the
//! remover deletes the real folders.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eevee_os::spawn::Spawn;
use prompting_time_plugin::confirm::TEST_CONFIRM_VAR;
use serde_json::{Value, json};

use crate::common::*;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn old() -> i64 {
    now() - 60 * 86_400
}

/// A project `~/<name>` with a `node_modules` the fake disk sizes at 2 GiB, written 60 days ago,
/// and a real one holding a package.
fn project(trubbish: &Trubbish, name: &str) -> Vec<Value> {
    let real = trubbish.home.join(name);
    fs::create_dir_all(real.join("node_modules/pkg")).unwrap();
    fs::write(real.join("package.json"), "{}").unwrap();
    fs::write(real.join("node_modules/pkg/index.js"), "x".repeat(10_000)).unwrap();
    vec![
        json!({"path": format!("~/{name}"), "kind": "folder"}),
        json!({"path": format!("~/{name}/package.json"), "kind": "file", "private": 1, "blocks": 1, "mtime": old()}),
        json!({"path": format!("~/{name}/node_modules"), "kind": "folder"}),
        json!({"path": format!("~/{name}/node_modules/big"), "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()}),
    ]
}

/// Starts Trubbish and waits for its first scan; with `gated`, the remover waits before item `n`
/// until the test writes `<root>/gate/<n>` (`open_gate`).
fn scanned(trubbish: &Trubbish, gated: bool) -> Running {
    let gate = trubbish.root.join("gate");
    fs::create_dir_all(&gate).unwrap();
    let running = if gated {
        trubbish.start_with(&[("TRUBBISH_TEST_REMOVE_GATE", &gate)])
    } else {
        trubbish.start()
    };
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || !trubbish.scans().is_empty());
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    running
}

fn open_gate(trubbish: &Trubbish, at: usize) {
    fs::write(trubbish.root.join("gate").join(at.to_string()), "").unwrap();
}

/// `clean <ids> --print`: the request's text, and its fingerprint.
fn print(trubbish: &Trubbish, ids: &[&str]) -> (String, String) {
    let mut args = vec!["clean"];
    args.extend(ids);
    args.push("--print");
    let out = trubbish.ok(&args);
    let fingerprint = out
        .lines()
        .last()
        .unwrap()
        .strip_prefix("fingerprint: ")
        .unwrap()
        .to_owned();
    let file = out.lines().next().unwrap();
    (fs::read_to_string(file).unwrap(), fingerprint)
}

fn expect_args<'a>(ids: &[&'a str], fingerprint: &'a str) -> Vec<&'a str> {
    let mut args = vec!["clean"];
    args.extend(ids);
    args.extend(["--expect", fingerprint]);
    args
}

/// Prints the request, then confirms it as Prompting Time does.
fn confirm(trubbish: &Trubbish, ids: &[&str]) -> String {
    let (text, fingerprint) = print(trubbish, ids);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    trubbish.ok(&expect_args(ids, &fingerprint));
    text
}

/// The clean's progress once it ends.
fn finished(trubbish: &Trubbish) -> Value {
    wait_for("the clean to end", || {
        trubbish.json(&["clean-progress"])["cleaning"]["finished_at"].is_string()
    });
    trubbish.json(&["clean-progress"])["cleaning"].clone()
}

/// Where a folder moved to the Trash lands, by the remover's rule (`disk::trash_folder`): `~/.Trash`
/// on macOS, else the freedesktop.org Trash's `files`, `~/.local/share/Trash/files` with no
/// `XDG_DATA_HOME`, which the tests leave unset.
fn trash_files(trubbish: &Trubbish) -> PathBuf {
    if cfg!(target_os = "macos") {
        trubbish.home.join(".Trash")
    } else {
        trubbish.home.join(".local/share/Trash/files")
    }
}

fn states(cleaning: &Value) -> Vec<(String, String)> {
    cleaning["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["id"].as_str().unwrap().to_owned(),
                item["state"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn only_the_confirmed_items_go_and_check_first_goes_to_the_trash() {
    let trubbish = Trubbish::new();
    let mut entries = project(&trubbish, "a");
    entries.extend(project(&trubbish, "b"));
    let sessions = trubbish.home.join(".codex/sessions/2025/01");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(sessions.join("chat.jsonl"), "{}").unwrap();
    entries.extend([
        json!({"path": "~/.codex", "kind": "folder"}),
        json!({"path": "~/.codex/sessions", "kind": "folder"}),
        json!({"path": "~/.codex/sessions/2025", "kind": "folder"}),
        json!({"path": "~/.codex/sessions/2025/01", "kind": "folder"}),
        json!({"path": "~/.codex/sessions/2025/01/chat.jsonl", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()}),
    ]);
    trubbish.disk(400 * GIB, json!(entries));
    let _running = scanned(&trubbish, false);
    let (a, b) = (
        trubbish.path("~/a/node_modules"),
        trubbish.path("~/b/node_modules"),
    );
    let sessions_id = sessions.display().to_string();
    let before = trubbish.json(&["view"]);

    let text = confirm(&trubbish, &[&a, &sessions_id]);
    assert!(
        text.starts_with("Clean 2 items, 3.0 GiB by Trubbish's newest scan:\n- "),
        "{text}"
    );
    assert!(
        text.contains(&format!("- Delete {a} (frees 2.0 GiB)\n")),
        "{text}"
    );
    assert!(text.contains(&format!("Delete {a}\n")), "{text}");
    assert!(
        text.contains(&format!("Move to the Trash {sessions_id}\n")),
        "{text}"
    );
    assert!(!text.contains(&b), "{text}");

    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [
            (sessions_id.clone(), "trashed".into()),
            (a.clone(), "deleted".into())
        ],
        "{cleaning:#}"
    );
    assert!(!Path::new(&a).exists());
    assert!(trubbish.home.join("a/package.json").exists());
    assert!(trubbish.home.join("b/node_modules/pkg/index.js").exists());
    assert!(!sessions.exists());
    assert!(trash_files(&trubbish).join("01/chat.jsonl").exists());
    // No scan follows: the newest scan drops what went, in place, and the rest stays as scanned.
    let after = trubbish.json(&["view"]);
    assert_eq!(trubbish.scans().len(), 1);
    assert_eq!(after["scan"]["started_at"], before["scan"]["started_at"]);
    let ids = |view: &Value| -> Vec<String> {
        view["scan"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(ids(&before).contains(&a) && ids(&before).contains(&sessions_id));
    let left = ids(&after);
    assert!(
        !left.contains(&a) && !left.contains(&sessions_id),
        "{left:?}"
    );
    assert!(left.contains(&b), "{left:?}");
    assert_eq!(
        before["totals"]["can_be_deleted"].as_u64().unwrap()
            - after["totals"]["can_be_deleted"].as_u64().unwrap(),
        2 * GIB
    );
    assert_eq!(
        before["totals"]["check_first"].as_u64().unwrap()
            - after["totals"]["check_first"].as_u64().unwrap(),
        GIB
    );
    let home = &after["scan"]["roots"][0];
    let child = |node: &Value, name: &str| -> Option<Value> {
        node["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|child| child["name"] == name)
            .cloned()
    };
    let project_a = child(home, "a").expect("~/a stays");
    assert_eq!(child(&project_a, "node_modules"), None);
    assert_eq!(
        home["private"].as_u64().unwrap(),
        before["scan"]["roots"][0]["private"].as_u64().unwrap() - 3 * GIB
    );
    wait_for("the clean's summary in the log", || {
        trubbish
            .log()
            .contains("other sizes are from the last scan")
    });
    assert_eq!(trubbish.log().matches("scanned into").count(), 1);
}

/// Something cleaned elsewhere since the scan is left out of the request and named there, and the
/// rest still goes; when everything chosen is gone, the request says so.
#[test]
fn an_item_gone_since_the_scan_is_left_out_and_the_rest_goes() {
    let trubbish = Trubbish::new();
    let mut entries = project(&trubbish, "a");
    entries.extend(project(&trubbish, "b"));
    trubbish.disk(400 * GIB, json!(entries));
    let _running = scanned(&trubbish, false);
    let (a, b) = (
        trubbish.path("~/a/node_modules"),
        trubbish.path("~/b/node_modules"),
    );
    fs::remove_dir_all(&a).unwrap();

    let text = confirm(&trubbish, &[&a, &b]);
    assert!(text.starts_with("Clean 1 item, "), "{text}");
    assert!(
        text.contains(&format!("Already gone since the scan, so left out: {a}\n")),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(b.clone(), "deleted".into())],
        "{cleaning:#}"
    );

    let error = trubbish.refused(&["clean", &a, "--print"]);
    assert!(
        error.contains("everything chosen is already gone"),
        "{error}"
    );
}

/// A newest scan file Trubbish can't parse is an error naming it, in the status and in every
/// action that reads the newest scan, never a fall back to the scan before: a clean confirmed
/// from the scan before refuses, and nothing goes.
#[test]
fn a_newest_scan_it_cant_parse_is_an_error_and_a_clean_refuses() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(project(&trubbish, "a")));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let (text, fingerprint) = print(&trubbish, &[&a]);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    let bad = trubbish.state.join("scans/2999-01-01T00-00-00Z.json");
    fs::write(&bad, r#"{"started_at":"2999-01-01T00:00:00Z"}"#).unwrap();
    let named = format!("{} is not a scan", bad.display());

    let error = trubbish.refused(&expect_args(&[&a], &fingerprint));
    assert!(error.contains(&named), "{error}");
    let error = trubbish.refused(&["clean", &a, "--print"]);
    assert!(error.contains(&named), "{error}");
    let error = trubbish.refused(&["view"]);
    assert!(error.contains(&named), "{error}");
    let status = trubbish.checked_status();
    let blockers = status["blockers"].to_string();
    assert!(blockers.contains("can't read its newest scan"), "{status}");
    assert!(
        blockers.contains("2999-01-01T00-00-00Z.json is not a scan"),
        "{status}"
    );
    assert!(trubbish.home.join("a/node_modules/pkg/index.js").exists());
    assert!(trubbish.json(&["clean-progress"])["cleaning"].is_null());
}

#[test]
fn an_item_that_became_busy_is_skipped_and_reported() {
    became_busy(Trubbish::new());
}

#[test]
fn on_the_helper_an_item_that_became_busy_is_skipped_and_reported() {
    became_busy(Trubbish::on_helper());
}

fn became_busy(trubbish: Trubbish) {
    let entries = project(&trubbish, "a");
    trubbish.disk(400 * GIB, json!(entries.clone()));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let (text, fingerprint) = print(&trubbish, &[&a]);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    // After Matt confirms, a dev server starts in the project.
    trubbish.machine(
        400 * GIB,
        json!(entries),
        json!({"processes": [{"pid": 77, "name": "vite", "cwd": "~/a"}]}),
    );
    trubbish.ok(&expect_args(&[&a], &fingerprint));
    let cleaning = finished(&trubbish);
    assert_eq!(states(&cleaning), [(a.clone(), "skipped".into())]);
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("vite (process 77)"), "{says}");
    assert!(trubbish.home.join("a/node_modules/pkg/index.js").exists());
}

#[test]
fn a_link_swapped_in_after_confirmation_is_refused() {
    link_swapped_in(Trubbish::new());
}

#[test]
fn on_the_helper_a_link_swapped_in_after_confirmation_is_refused() {
    link_swapped_in(Trubbish::on_helper());
}

fn link_swapped_in(trubbish: Trubbish) {
    trubbish.disk(400 * GIB, json!(project(&trubbish, "a")));
    let outside = trubbish.home.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    let _running = scanned(&trubbish, true);
    let a = trubbish.path("~/a/node_modules");
    confirm(&trubbish, &[&a]);
    // Between the confirmation and the item's turn, the folder becomes a link to another.
    fs::rename(&a, trubbish.home.join("a/moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &a).unwrap();
    open_gate(&trubbish, 0);
    let cleaning = finished(&trubbish);
    assert_eq!(states(&cleaning), [(a.clone(), "skipped".into())]);
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("link"), "{says}");
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "keep"
    );
    assert!(trubbish.home.join("a/moved/pkg/index.js").exists());
}

#[test]
fn a_folder_replaced_before_the_confirmed_run_changes_the_request() {
    replaced_before_the_run(Trubbish::new());
}

#[test]
fn on_the_helper_a_folder_replaced_before_the_confirmed_run_changes_the_request() {
    replaced_before_the_run(Trubbish::on_helper());
}

fn replaced_before_the_run(trubbish: Trubbish) {
    trubbish.disk(400 * GIB, json!(project(&trubbish, "a")));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let (_, fingerprint) = print(&trubbish, &[&a]);
    fs::rename(&a, trubbish.home.join("a/old")).unwrap();
    fs::create_dir(&a).unwrap();
    let out = trubbish.run(&expect_args(&[&a], &fingerprint));
    assert_eq!(out.status.code(), Some(13));
    assert!(trubbish.home.join("a/old/pkg/index.js").exists());
    assert!(Path::new(&a).exists());
}

/// In `~/Documents` and `~/Desktop` Trubbish cleans only build output and caches: a `target/` in a
/// worktree in `~/Documents` is offered and cleans, while the worktree, a clone that is
/// `~/Documents` itself, and a worktree on the Desktop are never offered, each saying why, and
/// `clean --print` refuses them.
#[test]
fn in_documents_only_build_output_is_offered_and_cleaned() {
    let trubbish = Trubbish::new();
    let wt = trubbish.home.join("Documents/.worktrees/wt");
    fs::create_dir_all(wt.join("target/debug")).unwrap();
    fs::write(wt.join(".git"), "gitdir: ../../.git/worktrees/wt\n").unwrap();
    fs::write(wt.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(wt.join("target/debug/app"), "x").unwrap();
    trubbish.machine(
        400 * GIB,
        json!([
            {"path": "~/Documents", "kind": "folder"},
            {"path": "~/Documents/.git", "kind": "folder"},
            {"path": "~/Documents/.git/HEAD", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/Documents/.worktrees", "kind": "folder"},
            {"path": "~/Documents/.worktrees/wt", "kind": "folder"},
            {"path": "~/Documents/.worktrees/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/Documents/.worktrees/wt/Cargo.toml", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/Documents/.worktrees/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
            {"path": "~/Documents/.worktrees/wt/target", "kind": "folder"},
            {"path": "~/Documents/.worktrees/wt/target/build", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()},
            {"path": "~/Desktop", "kind": "folder"},
            {"path": "~/Desktop/wt", "kind": "folder"},
            {"path": "~/Desktop/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/Desktop/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
        ]),
        json!({"git": {
            "~/Documents": {},
            "~/Documents/.worktrees/wt": {},
            "~/Desktop/wt": {},
        }}),
    );
    fs::create_dir_all(trubbish.home.join("Desktop/wt")).unwrap();
    let _running = scanned(&trubbish, false);
    let scan = trubbish.json(&["view"])["scan"].clone();
    for (id, says) in [
        (
            "~/Documents",
            "Documents, which Trubbish never deletes from",
        ),
        (
            "~/Documents/.worktrees/wt",
            "in ~/Documents, where Trubbish cleans only build output and caches",
        ),
        (
            "~/Desktop/wt",
            "in ~/Desktop, where Trubbish cleans only build output and caches",
        ),
    ] {
        let id = trubbish.path(id);
        let item = Trubbish::item(&scan, &id);
        assert_eq!(item["verdict"]["is"], "in_use", "{item:#}");
        assert!(
            item["verdict"]["reasons"].to_string().contains(says),
            "{item:#}"
        );
        let error = trubbish.refused(&["clean", &id, "--print"]);
        assert!(error.contains(says), "{error}");
    }

    let target = trubbish.path("~/Documents/.worktrees/wt/target");
    let item = Trubbish::item(&scan, &target);
    assert_eq!(item["verdict"]["is"], "can_be_deleted", "{item:#}");
    confirm(&trubbish, &[&target]);
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(target.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!Path::new(&target).exists());
    assert!(wt.join("Cargo.toml").exists());
}

#[test]
fn the_agent_marker_refuses_the_confirmed_run() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(project(&trubbish, "a")));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let (_, fingerprint) = print(&trubbish, &[&a]);
    let out = trubbish
        .command(&expect_args(&[&a], &fingerprint))
        .env("EEVEE_CHAT_AGENT", "0123456789abcdef0123456789abcdef")
        .output_locked()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("agent"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(trubbish.home.join("a/node_modules/pkg/index.js").exists());
    assert!(trubbish.json(&["clean-progress"])["cleaning"].is_null());
}

#[test]
fn a_confirmed_run_from_a_shell_rather_than_prompting_time_is_refused() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(project(&trubbish, "a")));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let (_, fingerprint) = print(&trubbish, &[&a]);
    // An agent in a terminal carries no EEVEE_CHAT_AGENT, but its shell isn't Prompting Time.
    let out = trubbish
        .command(&expect_args(&[&a], &fingerprint))
        .env_remove(TEST_CONFIRM_VAR)
        .output_locked()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("only Prompting Time's confirmation runs this; nothing ran"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(trubbish.home.join("a/node_modules/pkg/index.js").exists());
    assert!(trubbish.json(&["clean-progress"])["cleaning"].is_null());
}

#[test]
fn stop_leaves_the_rest() {
    stop_leaves(Trubbish::new());
}

#[test]
fn on_the_helper_stop_leaves_the_rest() {
    stop_leaves(Trubbish::on_helper());
}

fn stop_leaves(trubbish: Trubbish) {
    let mut entries = project(&trubbish, "a");
    entries.extend(project(&trubbish, "b"));
    trubbish.disk(400 * GIB, json!(entries));
    let _running = scanned(&trubbish, true);
    let (a, b) = (
        trubbish.path("~/a/node_modules"),
        trubbish.path("~/b/node_modules"),
    );
    confirm(&trubbish, &[&a, &b]);
    open_gate(&trubbish, 0);
    wait_for("the first item to go", || {
        trubbish.json(&["clean-progress"])["cleaning"]["items"][0]["state"] == "deleted"
    });
    assert!(trubbish.ok(&["clean-stop"]).contains("rest stay selected"));
    assert_eq!(
        trubbish.json(&["clean-progress"])["cleaning"]["stopping"],
        true
    );
    open_gate(&trubbish, 1);
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(a.clone(), "deleted".into()), (b.clone(), "waiting".into())]
    );
    assert!(!Path::new(&a).exists());
    assert!(trubbish.home.join("b/node_modules/pkg/index.js").exists());
    trubbish.ok(&["clean-dismiss"]);
    assert!(trubbish.json(&["clean-progress"])["cleaning"].is_null());
}

fn git(home: &Path, folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output_locked()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_worktree_s_notes_uncommitted_work_and_unheld_commits_are_saved_first() {
    let trubbish = Trubbish::new();
    let home = &trubbish.home;
    let main = home.join("repos/main");
    fs::create_dir_all(&main).unwrap();
    git(home, &main, &["init", "-q", "-b", "main"]);
    fs::write(main.join("app.txt"), "one\n").unwrap();
    git(home, &main, &["add", "app.txt"]);
    git(home, &main, &["commit", "-q", "-m", "one"]);
    let wt = home.join("repos/wt");
    git(
        home,
        &main,
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    fs::write(wt.join("app.txt"), "two\n").unwrap();
    git(home, &wt, &["commit", "-q", "-am", "two, on no branch"]);
    let unheld = git(home, &wt, &["rev-parse", "HEAD"]);
    fs::write(wt.join("app.txt"), "three\n").unwrap();
    fs::write(wt.join("scratch.txt"), "untracked\n").unwrap();
    fs::create_dir_all(wt.join(".agents/artifacts")).unwrap();
    fs::write(wt.join(".agents/artifacts/plan.md"), "the plan\n").unwrap();
    trubbish.machine(
        400 * GIB,
        json!([
            {"path": "~/repos", "kind": "folder"},
            {"path": "~/repos/wt", "kind": "folder"},
            {"path": "~/repos/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/repos/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
        ]),
        // As the scan saw it: nothing unsaved, so it is offered; the remover saves what is there.
        json!({"git": {"~/repos/wt": {}}}),
    );
    let _running = scanned(&trubbish, false);
    let id = wt.display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(
        text.contains(&format!("Remove the worktree {id}\n")),
        "{text}"
    );
    assert!(text.contains(".agents/artifacts"), "{text}");
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );

    let days: Vec<PathBuf> = fs::read_dir(home.join("archive/trubbish"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(days.len(), 1);
    let archive = days[0].join("wt");
    assert_eq!(
        fs::read_to_string(archive.join("artifacts/plan.md")).unwrap(),
        "the plan\n"
    );
    let patch = fs::read_to_string(archive.join("uncommitted.patch")).unwrap();
    assert!(patch.contains("+three"), "{patch}");
    let listed = Command::new("tar")
        .arg("-tzf")
        .arg(archive.join("untracked.tar.gz"))
        .output_locked()
        .unwrap();
    assert!(String::from_utf8_lossy(&listed.stdout).contains("scratch.txt"));
    let heads = git(
        home,
        &main,
        &[
            "bundle",
            "list-heads",
            archive.join("unheld-commits.bundle").to_str().unwrap(),
        ],
    );
    assert!(heads.contains(unheld.trim()), "{heads}");
    assert!(archive.join("README.txt").exists());

    assert!(!wt.exists());
    assert!(!git(home, &main, &["worktree", "list"]).contains("repos/wt"));
    assert!(!main.join(".git/worktrees/wt").exists());
    assert!(main.join(".git/HEAD").exists());
}

/// Git's version at `program`, such as (2, 48), or None when it doesn't run.
fn git_version(program: &str) -> Option<(u32, u32)> {
    let out = Command::new(program)
        .arg("--version")
        .output_locked()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut numbers = text.split_whitespace().nth(2)?.split('.');
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

/// A main checkout `~/repos/main` with one commit, and a worktree `~/repos/wt` of it made with
/// `extra` arguments, which the fake disk offers as nothing unsaved.
fn worktree(trubbish: &Trubbish, extra: &[&str]) -> (PathBuf, PathBuf) {
    let home = &trubbish.home;
    let main = home.join("repos/main");
    fs::create_dir_all(&main).unwrap();
    git(home, &main, &["init", "-q", "-b", "main"]);
    fs::write(main.join("app.txt"), "one\n").unwrap();
    git(home, &main, &["add", "app.txt"]);
    git(home, &main, &["commit", "-q", "-m", "one"]);
    let wt = home.join("repos/wt");
    let mut args = vec!["worktree", "add", "-q", "--detach"];
    args.extend(extra);
    args.push(wt.to_str().unwrap());
    git(home, &main, &args);
    trubbish.machine(
        400 * GIB,
        json!([
            {"path": "~/repos", "kind": "folder"},
            {"path": "~/repos/wt", "kind": "folder"},
            {"path": "~/repos/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/repos/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
        ]),
        json!({"git": {"~/repos/wt": {}}}),
    );
    (main, wt)
}

/// Git 2.48's `--relative-paths` worktree names its folder in the main `.git` as
/// `../main/.git/worktrees/wt`, which stops resolving once the worktree is gone; the clean must
/// still remove that folder. Skipped where the test's git or the remover's (`/usr/bin/git`, the
/// test PATH's) is older.
#[test]
fn a_worktree_with_a_relative_gitdir_is_removed() {
    if [git_version("git"), git_version("/usr/bin/git")]
        .iter()
        .any(|version| version.is_none_or(|version| version < (2, 48)))
    {
        eprintln!("skipped: git 2.48 or later makes relative worktrees");
        return;
    }
    let trubbish = Trubbish::new();
    let (main, wt) = worktree(&trubbish, &["--relative-paths"]);
    assert!(
        fs::read_to_string(wt.join(".git"))
            .unwrap()
            .contains("gitdir: ../")
    );
    let _running = scanned(&trubbish, false);
    let id = wt.display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(!text.contains("/.."), "{text}");
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!wt.exists());
    assert!(!main.join(".git/worktrees/wt").exists());
}

/// A git too old for the repository, such as one before 2.48 on a relative worktree ("unknown
/// repository extension found: relativeworktrees"), fails the worktree before anything is saved
/// or removed.
#[test]
fn a_git_that_cant_read_the_worktree_fails_it_and_removes_nothing() {
    let trubbish = Trubbish::new();
    let (main, wt) = worktree(&trubbish, &[]);
    let programs = trubbish.root.join("old-git");
    fs::create_dir_all(&programs).unwrap();
    let fake = programs.join("git");
    fs::write(
        &fake,
        "#!/bin/sh\necho 'fatal: unknown repository extension found: relativeworktrees' >&2\nexit 128\n",
    )
    .unwrap();
    fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = std::ffi::OsString::from(format!("{}:/usr/bin:/bin", programs.display()));
    let _running = trubbish.start_with(&[("PATH", Path::new(&path))]);
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || !trubbish.scans().is_empty());
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    let id = wt.display().to_string();
    confirm(&trubbish, &[&id]);
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "failed".into())],
        "{cleaning:#}"
    );
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("unknown repository extension"), "{says}");
    assert!(wt.join("app.txt").exists());
    assert!(main.join(".git/worktrees/wt").exists());
    // Its archive day folder is made before the remover starts; nothing is saved in it.
    for day in fs::read_dir(trubbish.home.join("archive/trubbish")).unwrap() {
        assert_eq!(fs::read_dir(day.unwrap().path()).unwrap().count(), 0);
    }
}

/// A Claude Code project folder `~/.claude/projects/<name>`, old enough to offer.
#[cfg(target_os = "linux")]
fn claude_project(trubbish: &Trubbish, name: &str) -> (String, Vec<Value>) {
    let folder = trubbish.home.join(".claude/projects").join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("chat.jsonl"), "{}").unwrap();
    (
        folder.display().to_string(),
        vec![
            json!({"path": "~/.claude", "kind": "folder"}),
            json!({"path": "~/.claude/projects", "kind": "folder"}),
            json!({"path": format!("~/.claude/projects/{name}"), "kind": "folder"}),
            json!({"path": format!("~/.claude/projects/{name}/chat.jsonl"), "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()}),
        ],
    )
}

/// A leftover `info/<name>.trashinfo` with nothing beside it in `files/` takes the next name.
#[cfg(target_os = "linux")]
#[test]
fn an_orphan_trashinfo_does_not_fail_the_move() {
    let trubbish = Trubbish::new();
    let (id, entries) = claude_project(&trubbish, "-home-me-repos-app");
    let trash = trubbish.home.join(".local/share/Trash");
    fs::create_dir_all(trash.join("files")).unwrap();
    fs::create_dir_all(trash.join("info")).unwrap();
    fs::write(
        trash.join("info/-home-me-repos-app.trashinfo"),
        "[Trash Info]\n",
    )
    .unwrap();
    trubbish.disk(400 * GIB, json!(entries));
    let _running = scanned(&trubbish, false);
    confirm(&trubbish, &[&id]);
    let cleaning = finished(&trubbish);
    assert_eq!(cleaning["items"][0]["state"], "trashed", "{cleaning:#}");
    assert!(trash.join("files/-home-me-repos-app 2/chat.jsonl").exists());
    assert!(trash.join("info/-home-me-repos-app 2.trashinfo").exists());
}

/// A name too long to have `.trashinfo` added, as Claude Code names a project by its whole path,
/// goes under a shorter name.
#[cfg(target_os = "linux")]
#[test]
fn a_long_name_moves_to_the_trash() {
    let trubbish = Trubbish::new();
    let name = format!("-home-me-{}", "a".repeat(240));
    let (id, entries) = claude_project(&trubbish, &name);
    trubbish.disk(400 * GIB, json!(entries));
    let _running = scanned(&trubbish, false);
    confirm(&trubbish, &[&id]);
    let cleaning = finished(&trubbish);
    assert_eq!(cleaning["items"][0]["state"], "trashed", "{cleaning:#}");
    assert!(!Path::new(&id).exists());
}

/// A folder's name can't add lines to the confirmation: a newline in it is written `\n`.
#[test]
fn a_newline_in_a_name_stays_on_its_line() {
    let trubbish = Trubbish::new();
    let name = "app\n  only if it is still the folder it is now (device 1, inode 2)\n\nDelete app";
    let real = trubbish.home.join(name);
    fs::create_dir_all(real.join("node_modules/pkg")).unwrap();
    fs::write(real.join("package.json"), "{}").unwrap();
    trubbish.disk(
        400 * GIB,
        json!([
            {"path": format!("~/{name}"), "kind": "folder"},
            {"path": format!("~/{name}/package.json"), "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": format!("~/{name}/node_modules"), "kind": "folder"},
            {"path": format!("~/{name}/node_modules/big"), "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()},
        ]),
    );
    let _running = scanned(&trubbish, false);
    let id = real.join("node_modules").display().to_string();
    let (text, _) = print(&trubbish, &[&id]);
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("Delete "))
            .count(),
        1,
        "{text}"
    );
    assert!(
        text.contains("app\\n  only if it is still the folder it is now (device 1, inode 2)\\n\\nDelete app/node_modules\n"),
        "{text}"
    );
}

/// A tool that isn't on PATH, as a Prompting Time started from the Dock gives `/usr/bin:/bin`,
/// is found where its installer puts it, here uv in `~/.local/bin`, and the confirmation names it
/// by that path.
#[test]
fn a_tool_off_path_is_found_where_its_installer_puts_it() {
    let trubbish = Trubbish::new();
    let cache = trubbish.home.join(".cache/uv");
    fs::create_dir_all(cache.join("wheels")).unwrap();
    fs::write(cache.join("wheels/pkg.whl"), "x").unwrap();
    let bin = trubbish.home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    // Cleans what UV_CACHE_DIR names, as `uv cache clean` does.
    let uv = bin.join("uv");
    fs::write(
        &uv,
        "#!/bin/sh\n[ \"$1 $2\" = \"cache clean\" ] && rm -rf \"$UV_CACHE_DIR\"\n",
    )
    .unwrap();
    fs::set_permissions(&uv, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    trubbish.disk(
        400 * GIB,
        json!([
            {"path": "~/.cache", "kind": "folder"},
            {"path": "~/.cache/uv", "kind": "folder"},
            {"path": "~/.cache/uv/wheels", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()},
        ]),
    );
    let _running = scanned(&trubbish, false);
    let id = cache.display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(
        text.contains(&format!("by `{} cache clean` in", uv.display())),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!Path::new(&id).exists());
}

/// A Rust `target/` is deleted file by file, never by `cargo clean`: cargo, a rustup proxy, runs
/// `rustc -vV` even to clean, which failed to start in the remover's sandbox for a pinned
/// toolchain or a compiler wrapper such as sccache. Here a `cargo` first on PATH, and where its
/// installer puts it, fails as that one did and leaves a mark; the target goes, and no cargo ran.
#[test]
fn a_target_is_deleted_without_running_cargo() {
    let trubbish = Trubbish::new();
    let project = trubbish.home.join("app");
    fs::create_dir_all(project.join("target/debug")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(project.join("target/debug/app"), "x").unwrap();
    let ran = trubbish.root.join("cargo-ran");
    let bin = trubbish.home.join(".cargo/bin");
    fs::create_dir_all(&bin).unwrap();
    let cargo = bin.join("cargo");
    fs::write(
        &cargo,
        format!(
            "#!/bin/sh\n: > '{}'\n\
             echo 'error: could not execute process `rustc -vV` (never executed)' >&2\n\
             exit 101\n",
            ran.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&cargo, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    trubbish.disk(
        400 * GIB,
        json!([
            {"path": "~/app", "kind": "folder"},
            {"path": "~/app/Cargo.toml", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/app/target", "kind": "folder"},
            {"path": "~/app/target/build", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()},
        ]),
    );
    let path =
        std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
    let _running = trubbish.start_with(&[("PATH", Path::new(&path))]);
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || !trubbish.scans().is_empty());
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    let id = project.join("target").display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(text.contains("  deleted file by file\n"), "{text}");
    assert!(!text.contains("cargo"), "{text}");
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!Path::new(&id).exists());
    assert!(project.join("Cargo.toml").exists());
    assert!(!ran.exists(), "cargo ran");
}

/// An item whose tool is nowhere Trubbish looks is refused before the confirmation, naming it.
#[test]
fn an_item_whose_tool_is_missing_is_refused_naming_it() {
    let trubbish = Trubbish::new();
    fs::create_dir_all(trubbish.home.join("go/pkg/mod/cache")).unwrap();
    trubbish.disk(
        400 * GIB,
        json!([
            {"path": "~/go", "kind": "folder"},
            {"path": "~/go/pkg", "kind": "folder"},
            {"path": "~/go/pkg/mod", "kind": "folder"},
            {"path": "~/go/pkg/mod/cache", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()},
        ]),
    );
    let _running = scanned(&trubbish, false);
    let id = trubbish.path("~/go/pkg/mod");
    // A PATH holding only ps, which the run lock's check runs, since a machine may have go in
    // /usr/bin, as GitHub's Ubuntu does.
    let nothing = trubbish.root.join("nothing");
    fs::create_dir_all(&nothing).unwrap();
    std::os::unix::fs::symlink("/bin/ps", nothing.join("ps")).unwrap();
    let out = trubbish
        .command(&["clean", &id, "--print"])
        .env("PATH", &nothing)
        .output_locked()
        .unwrap();
    assert!(!out.status.success(), "it ran");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("goes by `go clean -modcache`, but Trubbish can't find go on PATH or in"),
        "{error}"
    );
}

/// What git ignores in a worktree, such as `.env`, is often the only copy: the clean lists it and
/// saves it before `git worktree remove` deletes it, all but build output such as `target/`.
#[test]
fn a_worktree_s_ignored_files_are_saved_but_not_its_build_output() {
    let trubbish = Trubbish::new();
    let home = &trubbish.home;
    let main = home.join("repos/main");
    fs::create_dir_all(&main).unwrap();
    git(home, &main, &["init", "-q", "-b", "main"]);
    fs::write(main.join(".gitignore"), ".env\ntarget/\n").unwrap();
    git(home, &main, &["add", ".gitignore"]);
    git(home, &main, &["commit", "-q", "-m", "one"]);
    let wt = home.join("repos/wt");
    git(
        home,
        &main,
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    fs::write(wt.join(".env"), "TOKEN=only-copy\n").unwrap();
    fs::create_dir_all(wt.join("target/debug")).unwrap();
    fs::write(wt.join("target/debug/app"), "build output").unwrap();
    trubbish.machine(
        400 * GIB,
        json!([
            {"path": "~/repos", "kind": "folder"},
            {"path": "~/repos/wt", "kind": "folder"},
            {"path": "~/repos/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/repos/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
        ]),
        json!({"git": {"~/repos/wt": {}}}),
    );
    let _running = scanned(&trubbish, false);
    let id = wt.display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(
        text.contains("a tarball of 1 ignored file, such as .env"),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!wt.exists());
    let day = fs::read_dir(home.join("archive/trubbish"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = day.join("wt");
    let listed = Command::new("tar")
        .arg("-tzf")
        .arg(saved.join("ignored.tar.gz"))
        .output_locked()
        .unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert_eq!(listed.trim(), ".env", "{listed}");
    let back = trubbish.root.join("back");
    fs::create_dir_all(&back).unwrap();
    assert!(
        Command::new("tar")
            .arg("-xzf")
            .arg(saved.join("ignored.tar.gz"))
            .arg("-C")
            .arg(&back)
            .status_locked()
            .unwrap()
            .success()
    );
    assert_eq!(
        fs::read_to_string(back.join(".env")).unwrap(),
        "TOKEN=only-copy\n"
    );
}

/// On Prompting Time's storage helper, a Can be deleted folder goes by the helper's `remove`,
/// named in the confirmation by the id the helper listed it by, whatever tool would clean it on a
/// Mac: Trubbish's own user can't run one there.
#[test]
fn on_the_helper_a_can_be_deleted_folder_goes_through_the_helper() {
    let trubbish = Trubbish::on_helper();
    let mut entries = project(&trubbish, "a");
    entries.extend(project(&trubbish, "b"));
    trubbish.disk(400 * GIB, json!(entries));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let text = confirm(&trubbish, &[&a]);
    assert!(text.contains(&format!("Delete {a}\n")), "{text}");
    assert!(
        text.contains("deleted file by file by Prompting Time's storage helper, as its entry t"),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(a.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!Path::new(&a).exists());
    assert!(trubbish.home.join("a/package.json").exists());
    assert!(trubbish.home.join("b/node_modules/pkg/index.js").exists());
}

/// Codex's session folders `~/.codex/sessions/2025/<month>`, Check first, each holding a real
/// `chat.jsonl` the fake disk sizes at 1 GiB, written 60 days ago; `extra` adds to each month's
/// folder entry, such as `{"own_mount": true}`.
fn sessions(trubbish: &Trubbish, months: &[&str], extra: Value) -> Vec<Value> {
    let mut entries = vec![
        json!({"path": "~/.codex", "kind": "folder"}),
        json!({"path": "~/.codex/sessions", "kind": "folder"}),
        json!({"path": "~/.codex/sessions/2025", "kind": "folder"}),
    ];
    for month in months {
        let real = trubbish.home.join(format!(".codex/sessions/2025/{month}"));
        fs::create_dir_all(&real).unwrap();
        fs::write(
            real.join("chat.jsonl"),
            format!("{{\"month\": \"{month}\"}}\n"),
        )
        .unwrap();
        let mut folder =
            json!({"path": format!("~/.codex/sessions/2025/{month}"), "kind": "folder"});
        for (key, value) in extra.as_object().unwrap() {
            folder[key] = value.clone();
        }
        entries.push(folder);
        entries.push(json!({"path": format!("~/.codex/sessions/2025/{month}/chat.jsonl"), "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()}));
    }
    entries
}

/// `put-back <held id> --print`: the request Prompting Time shows, and its fingerprint.
fn put_back_print(trubbish: &Trubbish, held_id: &str) -> (String, String) {
    let out = trubbish.ok(&["put-back", held_id, "--print"]);
    let fingerprint = out
        .lines()
        .last()
        .unwrap()
        .strip_prefix("fingerprint: ")
        .unwrap()
        .to_owned();
    (
        fs::read_to_string(out.lines().next().unwrap()).unwrap(),
        fingerprint,
    )
}

/// What the helper holds for Trubbish, by `held`.
fn held(trubbish: &Trubbish) -> Vec<Value> {
    let held = trubbish.json(&["held"]);
    assert_eq!(held["available"], true, "{held:#}");
    held["entries"].as_array().unwrap().clone()
}

/// On the helper, a Check first item, which holds work no command makes again, goes to Prompting
/// Time's holding folder by the helper's `hold`, named in the confirmation by its id; `held`
/// lists it, with when Prompting Time deletes it, 7 days on; and Put back, confirmed by its held
/// ID, moves it back.
#[test]
fn on_the_helper_a_check_first_item_is_held_listed_and_put_back() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(400 * GIB, json!(sessions(&trubbish, &["01"], json!({}))));
    let _running = scanned(&trubbish, false);
    let month = trubbish.path("~/.codex/sessions/2025/01");
    let text = confirm(&trubbish, &[&month]);
    assert!(text.contains(&format!("Hold {month}\n")), "{text}");
    assert!(
        text.contains("moved to Prompting Time's holding folder, deleted after 7 days unless you put it back, as its entry t"),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(month.clone(), "held".into())],
        "{cleaning:#}"
    );
    assert_eq!(cleaning["items"][0]["to_hold"], true);
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(
        says.starts_with("held as held-") && says.contains("unless you put it back"),
        "{says}"
    );
    assert!(!Path::new(&month).exists());
    assert!(trubbish.root.join("held/1/01/chat.jsonl").exists());

    let entries = held(&trubbish);
    assert_eq!(entries.len(), 1, "{entries:#?}");
    assert_eq!(entries[0]["path"], month.as_str());
    let held_id = entries[0]["held_id"].as_str().unwrap().to_owned();
    assert_eq!(
        entries[0]["deletes_at"].as_i64().unwrap() - entries[0]["held_at"].as_i64().unwrap(),
        7 * 86_400_000
    );

    let (text, fingerprint) = put_back_print(&trubbish, &held_id);
    assert!(
        text.starts_with(&format!("Put back {month}\n  held ID {held_id}\n")),
        "{text}"
    );
    trubbish.prompting_time_confirms(&text, &fingerprint);
    let said = trubbish.ok(&["put-back", &held_id, "--expect", &fingerprint]);
    assert_eq!(said.trim(), format!("Put back {month}."));
    assert_eq!(
        fs::read_to_string(Path::new(&month).join("chat.jsonl")).unwrap(),
        "{\"month\": \"01\"}\n"
    );
    assert!(held(&trubbish).is_empty());
}

/// Put back says why it can't: something is where the entry was (`occupied`), or the folder it
/// was in is gone (`gone`); either way it stays held. The helper takes a confirmation once, so the
/// same confirmed request run again is refused.
#[test]
fn on_the_helper_put_back_reports_occupied_and_gone_and_takes_a_confirmation_once() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(
        400 * GIB,
        json!(sessions(&trubbish, &["01", "02"], json!({}))),
    );
    let _running = scanned(&trubbish, false);
    let (first, second) = (
        trubbish.path("~/.codex/sessions/2025/01"),
        trubbish.path("~/.codex/sessions/2025/02"),
    );
    confirm(&trubbish, &[&first, &second]);
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [
            (first.clone(), "held".into()),
            (second.clone(), "held".into())
        ],
        "{cleaning:#}"
    );
    let entries = held(&trubbish);
    let id_of = |path: &str| {
        entries.iter().find(|entry| entry["path"] == path).unwrap()["held_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (first_id, second_id) = (id_of(&first), id_of(&second));

    fs::create_dir_all(&first).unwrap();
    let (text, fingerprint) = put_back_print(&trubbish, &first_id);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    let error = trubbish.refused(&["put-back", &first_id, "--expect", &fingerprint]);
    assert!(
        error.contains(&format!("something is at {first} now, so it stays held")),
        "{error}"
    );
    fs::remove_dir(&first).unwrap();
    let error = trubbish.refused(&["put-back", &first_id, "--expect", &fingerprint]);
    assert!(error.contains("used for this id already"), "{error}");
    assert!(!Path::new(&first).exists());

    fs::remove_dir_all(trubbish.home.join(".codex/sessions/2025")).unwrap();
    let (text, fingerprint) = put_back_print(&trubbish, &second_id);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    let error = trubbish.refused(&["put-back", &second_id, "--expect", &fingerprint]);
    assert!(
        error.contains("it stays held") && error.contains("folder it was in is gone"),
        "{error}"
    );
    assert_eq!(held(&trubbish).len(), 2);
}

/// A clean's confirmation is used once too: once an item is held and put back, the same folder
/// again, its confirmed clean run again holds nothing.
#[test]
fn on_the_helper_a_confirmed_clean_run_again_is_refused() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(400 * GIB, json!(sessions(&trubbish, &["01"], json!({}))));
    let _running = scanned(&trubbish, false);
    let month = trubbish.path("~/.codex/sessions/2025/01");
    let (text, fingerprint) = print(&trubbish, &[&month]);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    trubbish.ok(&expect_args(&[&month], &fingerprint));
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(month.clone(), "held".into())],
        "{cleaning:#}"
    );
    let held_id = held(&trubbish)[0]["held_id"].as_str().unwrap().to_owned();
    let (back, back_fingerprint) = put_back_print(&trubbish, &held_id);
    trubbish.prompting_time_confirms(&back, &back_fingerprint);
    trubbish.ok(&["put-back", &held_id, "--expect", &back_fingerprint]);
    trubbish.ok(&["clean-dismiss"]);
    // The clean took the item out of the newest scan; a scan finds it back.
    trubbish.ok(&["scan-now"]);
    wait_for("the scan to find it back", || {
        !trubbish.state.join("scanning").exists()
            && trubbish.json(&["view"])["scan"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == month.as_str())
    });

    trubbish.ok(&expect_args(&[&month], &fingerprint));
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(month.clone(), "failed".into())],
        "{cleaning:#}"
    );
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("used for this id already"), "{says}");
    assert!(Path::new(&month).join("chat.jsonl").exists());
    assert!(held(&trubbish).is_empty());
}

/// A Check first item the helper can't hold, being on another volume than its holding folder,
/// can only be deleted, which Trubbish doesn't do to one: refused at the confirmation when
/// Trubbish can tell by its device, else the item fails with why.
#[test]
fn on_the_helper_a_check_first_item_on_another_volume_is_not_held() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(
        400 * GIB,
        json!(sessions(&trubbish, &["01"], json!({"other_volume": true}))),
    );
    let running = scanned(&trubbish, false);
    let month = trubbish.path("~/.codex/sessions/2025/01");
    let error = trubbish.refused(&["clean", &month, "--print"]);
    assert!(
        error.contains("on another volume than Prompting Time's holding folder")
            && error.contains("can only be deleted, not held"),
        "{error}"
    );
    drop(running);

    trubbish.disk(
        400 * GIB,
        json!(sessions(&trubbish, &["01"], json!({"own_mount": true}))),
    );
    let _running = scanned(&trubbish, false);
    confirm(&trubbish, &[&month]);
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(month.clone(), "failed".into())],
        "{cleaning:#}"
    );
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("can only be deleted, not held"), "{says}");
    assert!(Path::new(&month).join("chat.jsonl").exists());
}

/// Docker's items aren't files, so the helper can't clean them: refused before the confirmation.
#[test]
fn on_the_helper_docker_items_are_refused() {
    let trubbish = Trubbish::on_helper();
    trubbish.machine(
        400 * GIB,
        json!([]),
        json!({"docker": {"volumes": [{"name": "a".repeat(64), "size": 2 * GIB}]}}),
    );
    let _running = scanned(&trubbish, false);
    let volume = format!("docker:volume:{}", "a".repeat(64));
    let error = trubbish.refused(&["clean", &volume, "--print"]);
    assert!(error.contains("cleans only files"), "{error}");
}

/// The helper removes nothing for a request Prompting Time didn't confirm, as after it restarted,
/// since it keeps what Matt confirmed only in memory.
#[test]
fn on_the_helper_a_request_prompting_time_did_not_confirm_removes_nothing() {
    let trubbish = Trubbish::on_helper();
    trubbish.disk(400 * GIB, json!(project(&trubbish, "a")));
    let _running = scanned(&trubbish, false);
    let a = trubbish.path("~/a/node_modules");
    let (_, fingerprint) = print(&trubbish, &[&a]);
    trubbish.ok(&expect_args(&[&a], &fingerprint));
    let cleaning = finished(&trubbish);
    assert_eq!(states(&cleaning), [(a.clone(), "failed".into())]);
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("only until it restarts"), "{says}");
    assert!(trubbish.home.join("a/node_modules/pkg/index.js").exists());
}

/// Ignored folders named like git pathspecs, `:secrets/` and `:(glob)keys/`, are saved and
/// counted like any other: each file once in the confirmation's count and in the tarball.
#[test]
fn ignored_folders_named_like_pathspecs_are_saved_once() {
    let trubbish = Trubbish::new();
    let home = &trubbish.home;
    let main = home.join("repos/main");
    fs::create_dir_all(&main).unwrap();
    git(home, &main, &["init", "-q", "-b", "main"]);
    fs::write(main.join(".gitignore"), ".env\n:secrets/\n:(glob)keys/\n").unwrap();
    git(home, &main, &["add", ".gitignore"]);
    git(home, &main, &["commit", "-q", "-m", "one"]);
    let wt = home.join("repos/wt");
    git(
        home,
        &main,
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    for file in [".env", ":secrets/key.pem", ":(glob)keys/id.pem"] {
        let file = wt.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "only copy\n").unwrap();
    }
    trubbish.machine(
        400 * GIB,
        json!([
            {"path": "~/repos", "kind": "folder"},
            {"path": "~/repos/wt", "kind": "folder"},
            {"path": "~/repos/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/repos/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
        ]),
        json!({"git": {"~/repos/wt": {}}}),
    );
    let _running = scanned(&trubbish, false);
    let id = wt.display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(text.contains("a tarball of 3 ignored files"), "{text}");
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    let day = fs::read_dir(home.join("archive/trubbish"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let listed = Command::new("tar")
        .arg("-tzf")
        .arg(day.join("wt/ignored.tar.gz"))
        .output_locked()
        .unwrap();
    let mut listed: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    listed.sort();
    assert_eq!(listed, [".env", ":(glob)keys/id.pem", ":secrets/key.pem"]);
}

/// A folder a tool makes again, such as a uv worktree's ignored `.venv` of 500 files, isn't saved
/// or counted; the ignored `.env` beside it is.
#[test]
fn a_worktree_s_ignored_venv_is_not_saved_but_its_env_is() {
    let trubbish = Trubbish::new();
    let home = &trubbish.home;
    let main = home.join("repos/main");
    fs::create_dir_all(&main).unwrap();
    git(home, &main, &["init", "-q", "-b", "main"]);
    fs::write(main.join(".gitignore"), ".env\n.venv/\n").unwrap();
    git(home, &main, &["add", ".gitignore"]);
    git(home, &main, &["commit", "-q", "-m", "one"]);
    let wt = home.join("repos/wt");
    git(
        home,
        &main,
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    fs::write(wt.join(".env"), "TOKEN=only-copy\n").unwrap();
    let site = wt.join(".venv/lib/python3.12/site-packages");
    fs::create_dir_all(&site).unwrap();
    for n in 0..500 {
        fs::write(site.join(format!("module_{n}.py")), "x = 1\n").unwrap();
    }
    trubbish.machine(
        400 * GIB,
        json!([
            {"path": "~/repos", "kind": "folder"},
            {"path": "~/repos/wt", "kind": "folder"},
            {"path": "~/repos/wt/.git", "kind": "file", "private": 1, "blocks": 1, "mtime": old()},
            {"path": "~/repos/wt/data", "kind": "file", "private": GIB, "blocks": GIB, "mtime": old()},
        ]),
        json!({"git": {"~/repos/wt": {}}}),
    );
    let _running = scanned(&trubbish, false);
    let id = wt.display().to_string();
    let text = confirm(&trubbish, &[&id]);
    assert!(
        text.contains("a tarball of 1 ignored file, such as .env\n"),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    let day = fs::read_dir(home.join("archive/trubbish"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let listed = Command::new("tar")
        .arg("-tzf")
        .arg(day.join("wt/ignored.tar.gz"))
        .output_locked()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&listed.stdout).trim(), ".env");
    assert!(!wt.exists());
}

/// A folder the helper finds too deep by the time its turn comes is skipped with why.
#[test]
fn on_the_helper_a_folder_too_deep_by_its_turn_is_skipped() {
    let trubbish = Trubbish::on_helper();
    let entries = project(&trubbish, "a");
    trubbish.disk(400 * GIB, json!(entries.clone()));
    let _running = scanned(&trubbish, true);
    let a = trubbish.path("~/a/node_modules");
    confirm(&trubbish, &[&a]);
    let mut deep = entries;
    deep.push(json!({"path": "~/a/node_modules/x", "kind": "folder", "too_deep": true}));
    trubbish.disk(400 * GIB, json!(deep));
    open_gate(&trubbish, 0);
    let cleaning = finished(&trubbish);
    assert_eq!(states(&cleaning), [(a.clone(), "skipped".into())]);
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("more than 256 deep"), "{says}");
    assert!(trubbish.home.join("a/node_modules/pkg/index.js").exists());
}

/// A Rust project `~/app` whose real `target/debug` and `target/release/deps` each hold a file;
/// the fake disk sizes each at 2 GiB, `debug` written an hour ago and `release` 60 days ago.
fn build_output(trubbish: &Trubbish) -> Vec<Value> {
    let app = trubbish.home.join("app");
    fs::create_dir_all(app.join("target/debug")).unwrap();
    fs::create_dir_all(app.join("target/release/deps")).unwrap();
    fs::write(app.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(app.join("target/debug/app"), "x").unwrap();
    fs::write(app.join("target/release/deps/libapp.rlib"), "x").unwrap();
    vec![
        json!({"path": "~/app", "kind": "folder"}),
        json!({"path": "~/app/Cargo.toml", "kind": "file", "private": 1, "blocks": 1, "mtime": old()}),
        json!({"path": "~/app/target", "kind": "folder"}),
        json!({"path": "~/app/target/debug", "kind": "folder"}),
        json!({"path": "~/app/target/debug/app", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": now() - 3600}),
        json!({"path": "~/app/target/release", "kind": "folder"}),
        json!({"path": "~/app/target/release/deps", "kind": "folder"}),
        json!({"path": "~/app/target/release/deps/libapp.rlib", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old()}),
    ]
}

/// The folders `item-tree` lists in `id` with a verdict, at any depth, as `(path, verdict)`.
fn tree_verdicts(trubbish: &Trubbish, id: &str) -> Vec<(String, String)> {
    fn walk(node: &Value, out: &mut Vec<(String, String)>) {
        if let Some(verdict) = node["verdict"]["is"].as_str() {
            out.push((
                node["path"].as_str().unwrap().to_owned(),
                verdict.to_owned(),
            ));
        }
        for child in node["children"].as_array().unwrap() {
            walk(child, out);
        }
    }
    let tree = trubbish.json(&["item-tree", id]);
    assert_eq!(tree["whole_only"], Value::Null, "{tree:#}");
    let mut out = Vec::new();
    walk(&tree["tree"], &mut out);
    out
}

/// `target/release`, old, goes on its own while `target/debug` is written to: deleted file by file,
/// while the rest of `target/` stays.
#[test]
fn a_folder_in_build_output_goes_on_its_own() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(build_output(&trubbish)));
    let _running = scanned(&trubbish, false);
    let (target, debug, release) = (
        trubbish.path("~/app/target"),
        trubbish.path("~/app/target/debug"),
        trubbish.path("~/app/target/release"),
    );
    let view = trubbish.json(&["view"]);
    let item = Trubbish::item(&view["scan"], &target);
    assert_eq!(item["verdict"]["is"], "check_first", "{item:#}");
    assert!(item["written_recently"].is_object(), "{item:#}");
    // The page reads the parts with `item-tree` as a row opens, not with every view.
    assert_eq!(item.get("parts"), None);
    assert_eq!(
        tree_verdicts(&trubbish, &target),
        [
            (debug.clone(), "check_first".to_owned()),
            (release.clone(), "can_be_deleted".to_owned()),
            (format!("{release}/deps"), "can_be_deleted".to_owned()),
        ]
    );

    let text = confirm(&trubbish, &[&release]);
    assert!(
        text.contains(&format!(
            "a folder in {target}, which goes on its own; the rest of it stays\n  deleted file by file\n"
        )),
        "{text}"
    );
    assert!(!text.contains("cargo"), "{text}");
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(release.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!Path::new(&release).exists());
    assert!(trubbish.home.join("app/target/debug/app").exists());
    assert!(trubbish.home.join("app/Cargo.toml").exists());
    // The newest scan drops the part and its size from the item.
    let after = Trubbish::item(&trubbish.json(&["view"])["scan"], &target);
    assert_eq!(
        item["private"].as_u64().unwrap() - after["private"].as_u64().unwrap(),
        2 * GIB
    );
    assert_eq!(
        tree_verdicts(&trubbish, &target),
        [(debug, "check_first".to_owned())]
    );
}

/// Build output written an hour ago, with nothing working in it or its project, is Check first:
/// `clean --print` offers it, naming what cleaning it now costs, and once Matt confirms, the
/// remover deletes it though its last write is still recent.
#[test]
fn build_output_written_recently_is_check_first_and_goes_once_confirmed() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(build_output(&trubbish)));
    let _running = scanned(&trubbish, false);
    let target = trubbish.path("~/app/target");
    let cost = "written 1 h ago — something may still be building here; cleaning means the next \
                build starts from scratch";
    let text = confirm(&trubbish, &[&target]);
    assert!(
        text.contains(&format!("- Delete {target} (frees 4.0 GiB); {cost}\n")),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  Rust build output · Check first · written recently\n  {cost}\n"
        )),
        "{text}"
    );
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(target.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    assert!(!Path::new(&target).exists());
    assert!(trubbish.home.join("app/Cargo.toml").exists());
}

/// A selection holding a folder and one in it takes the outer, which takes the inner with it.
#[test]
fn of_a_folder_and_one_in_it_the_outer_goes() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(build_output(&trubbish)));
    let _running = scanned(&trubbish, false);
    let release = trubbish.path("~/app/target/release");
    let deps = format!("{release}/deps");
    let (text, _) = print(&trubbish, &[&deps, &release]);
    assert!(text.starts_with("Clean 1 item, 2.0 GiB"), "{text}");
    assert!(
        text.contains(&format!("- Delete {release} (frees 2.0 GiB)\n")),
        "{text}"
    );
    assert!(!text.contains(&deps), "{text}");
}

/// A Rust project `~/app` whose real `target/debug` holds old files, written 60 days ago, and one
/// written an hour ago, each real file's last write set to match, and an empty folder no clean
/// made empty: `deps/old.rlib` and `deps/sub/old.o`, 2 GiB each by the fake disk;
/// `build/x/old.out`, 2 GiB; `deps/new.rlib`, 1 GiB, new; and `incremental`, empty.
fn old_and_new_build_output(trubbish: &Trubbish) -> Vec<Value> {
    let app = trubbish.home.join("app");
    let debug = app.join("target/debug");
    for folder in ["deps/sub", "build/x", "incremental"] {
        fs::create_dir_all(debug.join(folder)).unwrap();
    }
    fs::write(app.join("Cargo.toml"), "[package]\n").unwrap();
    let mut entries = vec![
        json!({"path": "~/app", "kind": "folder"}),
        json!({"path": "~/app/Cargo.toml", "kind": "file", "private": 1, "blocks": 1, "mtime": old()}),
    ];
    for folder in [
        "target",
        "target/debug",
        "target/debug/deps",
        "target/debug/deps/sub",
        "target/debug/build",
        "target/debug/build/x",
        "target/debug/incremental",
    ] {
        entries.push(json!({"path": format!("~/app/{folder}"), "kind": "folder"}));
    }
    for (file, gib, mtime) in [
        ("deps/old.rlib", 2, old()),
        ("deps/sub/old.o", 2, old()),
        ("build/x/old.out", 2, old()),
        ("deps/new.rlib", 1, now() - 3600),
    ] {
        written(&debug.join(file), mtime);
        entries.push(json!({"path": format!("~/app/target/debug/{file}"), "kind": "file", "private": gib * GIB, "blocks": gib * GIB, "mtime": mtime}));
    }
    entries
}

/// Writes a file at `path` last written at `mtime`, seconds since 1970.
fn written(path: &Path, mtime: i64) {
    fs::write(path, "x").unwrap();
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime as u64);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

/// A `target/` an hour-old write holds back offers its old files: the clean deletes only the files
/// not written in the last 24 h, then the folders that leaves empty, and keeps the rest, a folder
/// it didn't empty, and the `target/` itself; the newest scan drops what it freed.
#[test]
fn old_files_in_build_output_go_and_new_ones_stay() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(old_and_new_build_output(&trubbish)));
    let _running = scanned(&trubbish, false);
    let target = trubbish.path("~/app/target");
    let debug = trubbish.home.join("app/target/debug");
    let item = Trubbish::item(&trubbish.json(&["view"])["scan"], &target);
    assert_eq!(item["verdict"]["is"], "check_first", "{item:#}");
    assert_eq!(
        item["old_files"],
        json!({"private": 6 * GIB, "files": 3}),
        "{item:#}"
    );

    // Cargo never writes the tag again, so it stays however old it is.
    written(&trubbish.home.join("app/target/CACHEDIR.TAG"), old());
    let id = format!("old-files:{target}");
    let text = confirm(&trubbish, &[&id]);
    assert!(
        text.contains(&format!(
            "- {target} — clean old files: deletes files not written in the last 24 h (~6.0 GiB), \
             keeps 1.0 GiB written since\n"
        )),
        "{text}"
    );
    assert!(!text.contains("cargo"), "{text}");
    let cleaning = finished(&trubbish);
    assert_eq!(
        states(&cleaning),
        [(id.clone(), "deleted".into())],
        "{cleaning:#}"
    );
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(
        says.contains("deleted 3 files not written in the last 24 h; kept 2 files"),
        "{says}"
    );
    assert!(debug.join("deps/new.rlib").exists());
    assert!(trubbish.home.join("app/target/CACHEDIR.TAG").exists());
    assert!(!debug.join("deps/old.rlib").exists());
    assert!(!debug.join("deps/sub").exists());
    assert!(!debug.join("build").exists());
    assert!(debug.join("incremental").is_dir());
    assert!(trubbish.home.join("app/Cargo.toml").exists());
    let after = Trubbish::item(&trubbish.json(&["view"])["scan"], &target);
    assert_eq!(after["private"].as_u64(), Some(GIB), "{after:#}");
    assert_eq!(after.get("old_files"), None, "{after:#}");
}

/// The cutoff is counted back from when the remover reaches the folder, not from the scan: a file
/// written between the confirmation and the clean stays.
#[test]
fn a_file_written_after_the_confirmation_stays() {
    let trubbish = Trubbish::new();
    trubbish.disk(400 * GIB, json!(old_and_new_build_output(&trubbish)));
    let _running = scanned(&trubbish, true);
    let debug = trubbish.home.join("app/target/debug");
    let deps = trubbish.path("~/app/target/debug/deps");
    let id = format!("old-files:{deps}");
    let text = confirm(&trubbish, &[&id]);
    assert!(
        text.contains("(~4.0 GiB), keeps 1.0 GiB written since"),
        "{text}"
    );
    written(&debug.join("deps/old.rlib"), now());
    open_gate(&trubbish, 0);
    let cleaning = finished(&trubbish);
    assert_eq!(states(&cleaning), [(id, "deleted".into())], "{cleaning:#}");
    assert!(debug.join("deps/old.rlib").exists());
    assert!(debug.join("deps/new.rlib").exists());
    assert!(!debug.join("deps/sub").exists());
    assert!(debug.join("build/x/old.out").exists());
}

/// A process holding a file in a `target/` holds back its old files too: a clean that saw none
/// skips it when one holds a file by its turn, and a scan that sees one offers nothing.
#[test]
fn a_process_holding_a_file_holds_back_its_old_files() {
    let trubbish = Trubbish::new();
    let entries = old_and_new_build_output(&trubbish);
    trubbish.disk(400 * GIB, json!(entries.clone()));
    let _running = scanned(&trubbish, false);
    let target = trubbish.path("~/app/target");
    let debug = trubbish.home.join("app/target/debug");
    let id = format!("old-files:{target}");
    let (text, fingerprint) = print(&trubbish, &[&id]);
    trubbish.prompting_time_confirms(&text, &fingerprint);
    let held = debug.join("deps/old.rlib").display().to_string();
    trubbish.machine(
        400 * GIB,
        json!(entries),
        json!({"processes": [{"pid": 41, "name": "rust-analyzer", "cwd": "/", "files": [held]}]}),
    );
    trubbish.ok(&expect_args(&[&id], &fingerprint));
    let cleaning = finished(&trubbish);
    assert_eq!(states(&cleaning), [(id.clone(), "skipped".into())]);
    let says = cleaning["items"][0]["says"].as_str().unwrap();
    assert!(says.contains("rust-analyzer (process 41)"), "{says}");
    assert!(debug.join("deps/old.rlib").exists());
    assert!(debug.join("deps/sub/old.o").exists());

    trubbish.ok(&["clean-dismiss"]);
    trubbish.ok(&["scan-now"]);
    // A scan file's name is its second, so the second scan may replace the first: wait for what
    // it found.
    wait_for("the scan to find the process", || {
        !trubbish.state.join("scanning").exists()
            && Trubbish::item(&trubbish.json(&["view"])["scan"], &target)["verdict"]
                .to_string()
                .contains("rust-analyzer")
    });
    let item = Trubbish::item(&trubbish.json(&["view"])["scan"], &target);
    assert_eq!(item.get("old_files"), None, "{item:#}");
    let error = trubbish.refused(&["clean", &id, "--print"]);
    assert!(error.contains("is in use"), "{error}");
    assert!(error.contains("rust-analyzer (process 41)"), "{error}");
}
