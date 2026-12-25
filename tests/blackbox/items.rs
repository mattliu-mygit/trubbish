//! Items in a scan: what Trubbish recognizes, each check's result, and the verdict, in `view` and
//! `explain`; and the Keep list, from `keep` and `unkeep` and the shared file other agents write.

use serde_json::{Value, json};

use crate::common::*;

fn file(path: &str, private: u64, mtime: i64) -> Value {
    json!({"path": path, "kind": "file", "private": private, "blocks": private, "mtime": mtime})
}

fn folder(path: &str) -> Value {
    json!({"path": path, "kind": "folder"})
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A home folder with two Rust projects, one cargo builds in now; a worktree with uncommitted
/// files; and Docker with a volume a running container uses.
fn machine(trubbish: &Trubbish) {
    let old = now() - 5 * 86_400;
    trubbish.machine(
        358 * GIB,
        json!([
            folder("~/repos"),
            folder("~/repos/idle"),
            file("~/repos/idle/Cargo.toml", 1, old),
            folder("~/repos/idle/target"),
            file("~/repos/idle/target/build", 2 * GIB, old),
            folder("~/repos/busy"),
            file("~/repos/busy/Cargo.toml", 1, old),
            folder("~/repos/busy/target"),
            file("~/repos/busy/target/build", 3 * GIB, old),
            folder("~/repos/wt"),
            file("~/repos/wt/.git", 1, old),
            file("~/repos/wt/data.bin", 500 * MIB, old),
        ]),
        json!({
            "processes": [{"pid": 41, "name": "cargo", "cwd": "~/repos/busy", "files": ["~/repos/busy/target/debug/.cargo-lock"]}],
            "git": {"~/repos/wt": {"uncommitted": 38}},
            "docker": {
                "volumes": [{"name": "app_db", "size": 4 * GIB}],
                "containers": [{"name": "app-db-1", "running": true, "mounts": ["app_db"]}]
            }
        }),
    );
}

#[test]
fn view_lists_each_item_with_its_verdict_and_reasons() {
    let trubbish = Trubbish::new();
    machine(&trubbish);
    let scan = trubbish.scan_once();
    let ids: Vec<&str> = scan["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    let (busy, idle, wt) = (
        trubbish.path("~/repos/busy/target"),
        trubbish.path("~/repos/idle/target"),
        trubbish.path("~/repos/wt"),
    );
    assert_eq!(
        ids,
        [
            "docker:volume:app_db",
            busy.as_str(),
            idle.as_str(),
            wt.as_str()
        ]
    );

    let idle = Trubbish::item(&scan, &idle);
    assert_eq!(idle["verdict"], json!({"is": "can_be_deleted"}));
    assert_eq!(idle["label"], "Rust build output");
    assert_eq!(idle["temporary"], true);
    assert_eq!(idle["why"], "cargo build makes it again");

    let busy = Trubbish::item(&scan, &busy);
    assert_eq!(
        busy["verdict"],
        json!({"is": "in_use", "reasons": [
            "cargo (process 41) holds debug/.cargo-lock",
            "cargo (process 41) works in its project",
        ]})
    );
    assert_eq!(
        Trubbish::item(&scan, &wt)["verdict"],
        json!({"is": "in_use", "reasons": ["holds 38 uncommitted files"]})
    );
    assert_eq!(
        Trubbish::item(&scan, "docker:volume:app_db")["verdict"],
        json!({"is": "in_use", "reasons": ["container app-db-1 (running) uses it"]})
    );
}

#[test]
fn explain_prints_the_kind_the_verdict_and_each_check() {
    let trubbish = Trubbish::new();
    machine(&trubbish);
    trubbish.scan_once();
    let target = trubbish.path("~/repos/idle/target");
    let text = trubbish.ok(&["explain", &target]);
    assert!(
        text.starts_with(&format!(
            "{target}\nRust build output (cargo-target) · frees 2.0 GiB"
        )),
        "{text}"
    );
    for line in [
        "Verdict: Can be deleted",
        "Temporary: yes, cargo build makes it again",
        "  unused  processes: no process works in it or holds a file in it",
        "  unused  recent_writes: last written 5 days ago",
        "Removed by: deleted, only in a clean you confirm",
    ] {
        assert!(text.contains(line), "{line:?} in {text}");
    }
    let inside = trubbish.ok(&["explain", &format!("{target}/debug/app")]);
    assert!(
        inside.starts_with(&format!("{target}/debug/app is inside {target}.")),
        "{inside}"
    );
    let unknown = trubbish.ok(&["explain", "~/Downloads/backup.tar.gz"]);
    assert!(
        unknown.contains("is no item Trubbish recognized"),
        "{unknown}"
    );
}

#[test]
fn keep_and_unkeep_change_the_verdict_at_once_and_the_shared_file_keeps_too() {
    let trubbish = Trubbish::new();
    machine(&trubbish);
    trubbish.shared_keep("# from another session\n~/repos/wt/notes # session x reviews here\n");
    let scan = trubbish.scan_once();
    let (idle, wt) = (
        trubbish.path("~/repos/idle/target"),
        trubbish.path("~/repos/wt"),
    );
    assert_eq!(
        Trubbish::item(&scan, &wt)["verdict"],
        json!({"is": "kept", "why": "session x reviews here"})
    );

    let said = trubbish.ok(&["keep", &idle, "--why", "benchmark baseline"]);
    assert_eq!(
        said.trim(),
        format!("Trubbish keeps {idle}: benchmark baseline")
    );
    let scan = trubbish.json(&["view"])["scan"].clone();
    assert_eq!(
        Trubbish::item(&scan, &idle)["verdict"],
        json!({"is": "kept", "why": "benchmark baseline"})
    );
    assert!(
        trubbish
            .ok(&["explain", &idle])
            .contains("Verdict: Kept: benchmark baseline")
    );

    trubbish.ok(&["unkeep", &idle]);
    let scan = trubbish.json(&["view"])["scan"].clone();
    assert_eq!(
        Trubbish::item(&scan, &idle)["verdict"],
        json!({"is": "can_be_deleted"})
    );

    let refused = trubbish.refused(&["unkeep", &format!("{wt}/notes")]);
    assert!(refused.contains("which other agents write"), "{refused}");
    assert!(
        trubbish
            .refused(&["keep", "relative", "--why", "x"])
            .contains("isn't an absolute path")
    );
}

/// A running container with the project mounted uses its `node_modules`: on a Mac its processes run
/// in Docker's VM, where the process checks can't see them.
#[test]
fn a_running_container_that_mounts_the_project_uses_its_build_output() {
    let trubbish = Trubbish::new();
    let old = now() - 5 * 86_400;
    trubbish.machine(
        358 * GIB,
        json!([
            folder("~/repos"),
            folder("~/repos/app"),
            file("~/repos/app/package.json", 1, old),
            folder("~/repos/app/node_modules"),
            file("~/repos/app/node_modules/pkg", 2 * GIB, old),
            folder("~/repos/idle"),
            file("~/repos/idle/package.json", 1, old),
            folder("~/repos/idle/node_modules"),
            file("~/repos/idle/node_modules/pkg", 2 * GIB, old),
        ]),
        json!({"docker": {"containers": [
            {"name": "app-dev-1", "running": true, "mounts": ["~/repos/app"]},
            {"name": "idle-dev-1", "running": false, "mounts": ["~/repos/idle"]}
        ]}}),
    );
    let scan = trubbish.scan_once();
    assert_eq!(
        Trubbish::item(&scan, &trubbish.path("~/repos/app/node_modules"))["verdict"],
        json!({"is": "in_use", "reasons": [format!(
            "container app-dev-1 (running) mounts {}, which holds it",
            trubbish.path("~/repos/app")
        )]})
    );
    assert_eq!(
        Trubbish::item(&scan, &trubbish.path("~/repos/idle/node_modules"))["verdict"],
        json!({"is": "can_be_deleted"}),
        "a stopped container uses nothing"
    );
}

/// A main checkout holding a worktree with unpushed commits is In use too, naming the worktree,
/// in `view`, `explain`, and the totals; a clean one beside it stays Check first.
#[test]
fn a_checkout_holding_an_item_in_use_is_in_use() {
    let trubbish = Trubbish::new();
    let old = now() - 5 * 86_400;
    trubbish.machine(
        358 * GIB,
        json!([
            folder("~/repos"),
            folder("~/repos/main"),
            folder("~/repos/main/.git"),
            file("~/repos/main/data.bin", GIB, old),
            folder("~/repos/main/.worktrees"),
            folder("~/repos/main/.worktrees/b"),
            file("~/repos/main/.worktrees/b/.git", 1, old),
            file("~/repos/main/.worktrees/b/data.bin", GIB, old),
            folder("~/repos/clean"),
            folder("~/repos/clean/.git"),
            file("~/repos/clean/data.bin", GIB, old),
        ]),
        json!({"git": {
            "~/repos/main": {},
            "~/repos/main/.worktrees/b": {"unpushed": 2},
            "~/repos/clean": {}
        }}),
    );
    let scan = trubbish.scan_once();
    let main = trubbish.path("~/repos/main");
    assert_eq!(
        Trubbish::item(&scan, &main)["verdict"],
        json!({"is": "in_use", "reasons": [
            "holds .worktrees/b, which is in use: holds 2 commits on no remote"
        ]})
    );
    assert_eq!(
        Trubbish::item(&scan, &trubbish.path("~/repos/clean"))["verdict"],
        json!({"is": "check_first"})
    );
    assert!(
        trubbish
            .ok(&["explain", &main])
            .contains("Verdict: In use: holds .worktrees/b, which is in use"),
    );
    // Only the clean checkout counts as Check first.
    assert_eq!(
        trubbish.json(&["view"])["totals"],
        json!({"can_be_deleted": 0, "check_first": GIB})
    );
}

/// A worktree under the size floor is still an item, so the repository holding it can be no safer
/// than it: the repository's own `git status` misses its files when `.worktrees/` is gitignored.
/// A small checkout in a small folder is an item too.
#[test]
fn a_checkout_under_the_size_floor_is_still_an_item() {
    let trubbish = Trubbish::new();
    let old = now() - 5 * 86_400;
    trubbish.machine(
        358 * GIB,
        json!([
            folder("~/repos"),
            folder("~/repos/app"),
            folder("~/repos/app/.git"),
            file("~/repos/app/data.bin", 280 * MIB, old),
            folder("~/repos/app/.worktrees"),
            folder("~/repos/app/.worktrees/b"),
            file("~/repos/app/.worktrees/b/.git", 1, old),
            file("~/repos/app/.worktrees/b/notes.md", 20 * MIB, old),
            folder("~/tools"),
            folder("~/tools/dotfiles"),
            folder("~/tools/dotfiles/.git"),
            file("~/tools/dotfiles/vimrc", MIB, old),
        ]),
        json!({"git": {
            "~/repos/app": {},
            "~/repos/app/.worktrees/b": {"uncommitted": 3},
            "~/tools/dotfiles": {}
        }}),
    );
    let scan = trubbish.scan_once();
    assert_eq!(scan["smallest"], 100 * MIB);
    assert_eq!(
        Trubbish::item(&scan, &trubbish.path("~/repos/app"))["verdict"],
        json!({"is": "in_use", "reasons": [
            "holds .worktrees/b, which is in use: holds 3 uncommitted files"
        ]})
    );
    let worktree = Trubbish::item(&scan, &trubbish.path("~/repos/app/.worktrees/b"));
    assert_eq!(worktree["private"], 20 * MIB + 1);
    assert_eq!(
        Trubbish::item(&scan, &trubbish.path("~/tools/dotfiles"))["verdict"],
        json!({"is": "check_first"})
    );
}

/// The page sends a reason as one `--why=<text>` argument, which keeps one starting with a dash
/// from reading as an option.
#[test]
fn keep_takes_a_reason_starting_with_a_dash_as_one_argument() {
    let trubbish = Trubbish::new();
    let path = trubbish.path("~/scratch");
    let said = trubbish.ok(&["keep", &path, "--why=- scratch for PR 12"]);
    assert_eq!(
        said.trim(),
        format!("Trubbish keeps {path}: - scratch for PR 12")
    );
}

/// A checkout inside a cache item, as a package manager's git dependency is: the cache is no
/// safer than the checkout, here with 3 uncommitted files, and a clean checkout makes it Check
/// first, since deleting the cache deletes the checkout too.
#[test]
fn a_checkout_inside_a_cache_item_makes_it_no_safer() {
    let old = now() - 60 * 86_400;
    let trubbish = Trubbish::new();
    trubbish.machine(
        400 * GIB,
        json!([
            folder("~/app"),
            file("~/app/package.json", 1, old),
            folder("~/app/node_modules"),
            file("~/app/node_modules/big", 2 * GIB, old),
            folder("~/app/node_modules/dep"),
            file("~/app/node_modules/dep/.git", 1, old),
            folder("~/web"),
            file("~/web/package.json", 1, old),
            folder("~/web/node_modules"),
            file("~/web/node_modules/big", 2 * GIB, old),
            folder("~/web/node_modules/lib"),
            folder("~/web/node_modules/lib/.git"),
            file("~/web/node_modules/lib/.git/HEAD", 1, old),
        ]),
        json!({"git": {
            "~/app/node_modules/dep": {"uncommitted": 3},
            "~/web/node_modules/lib": {},
        }}),
    );
    let scan = trubbish.scan_once();
    let app = Trubbish::item(&scan, &trubbish.path("~/app/node_modules"));
    assert_eq!(app["verdict"]["is"], "in_use", "{app:#}");
    assert!(
        app["verdict"]["reasons"][0]
            .as_str()
            .unwrap()
            .contains("holds dep, which is in use: holds 3 uncommitted files"),
        "{app:#}"
    );
    let web = Trubbish::item(&scan, &trubbish.path("~/web/node_modules"));
    assert_eq!(web["verdict"]["is"], "check_first", "{web:#}");
}

/// `~/app/node_modules` holding a 2 GiB file and `d/d/…` folders `levels` deep, with `last` in
/// the deepest, each path relative to it; and the deepest folder's path.
fn deep_modules(levels: usize, last: &[Value]) -> (Vec<Value>, String) {
    let old = now() - 60 * 86_400;
    let mut entries = vec![
        folder("~/app"),
        file("~/app/package.json", 1, old),
        folder("~/app/node_modules"),
        file("~/app/node_modules/big", 2 * GIB, old),
    ];
    let mut deep = "~/app/node_modules".to_owned();
    for _ in 0..levels {
        deep.push_str("/d");
        entries.push(folder(&deep));
    }
    for entry in last {
        let mut entry = entry.clone();
        entry["path"] = format!("{deep}/{}", entry["path"].as_str().unwrap()).into();
        entries.push(entry);
    }
    (entries, deep)
}

/// A scan lists folders 48 deep and counts deeper ones in the folder at that depth: a large file
/// below that, with nothing that changes a verdict, leaves the cache Can be deleted, and a tree 60
/// deep still reads back.
#[test]
fn a_large_file_deeper_than_the_list_goes_leaves_a_cache_can_be_deleted() {
    for levels in [46, 47, 48, 60] {
        let trubbish = Trubbish::new();
        let (entries, _) = deep_modules(levels, &[file("huge.bin", GIB, now() - 60 * 86_400)]);
        trubbish.disk(400 * GIB, json!(entries));
        let scan = trubbish.scan_once();
        let item = Trubbish::item(&scan, &trubbish.path("~/app/node_modules"));
        assert_eq!(
            item["verdict"]["is"], "can_be_deleted",
            "{levels}: {item:#}"
        );
        assert_eq!(item["private"], 3 * GIB, "{levels}: {item:#}");
    }
}

/// A checkout deeper than the list goes, with uncommitted files, makes the cache holding it In
/// use, since the scan can't check it.
#[test]
fn a_checkout_deeper_than_the_list_goes_makes_a_cache_in_use() {
    let trubbish = Trubbish::new();
    let (entries, deep) = deep_modules(47, &[file(".git", 1, now() - 60 * 86_400)]);
    trubbish.machine(
        400 * GIB,
        json!(entries),
        json!({"git": {deep: {"uncommitted": 3}}}),
    );
    let scan = trubbish.scan_once();
    let item = Trubbish::item(&scan, &trubbish.path("~/app/node_modules"));
    assert_eq!(item["verdict"]["is"], "in_use", "{item:#}");
    assert!(
        item["verdict"]["reasons"]
            .to_string()
            .contains("more than 48 folders deep"),
        "{item:#}"
    );
}

/// Whooper's cache holds Whooper's own clones, which it makes again for its next review: a clean,
/// pushed clone in it leaves the cache Can be deleted, while one holding uncommitted files makes
/// it In use. `node_modules` keeps the full rule: a clean checkout in it makes it Check first.
#[test]
fn a_tool_s_own_clones_pass_up_only_what_is_in_use() {
    let old = now() - 60 * 86_400;
    let whooper = |trubbish: &Trubbish, git: Value| {
        trubbish.machine(
            400 * GIB,
            json!([
                folder("~/.cache"),
                folder("~/.cache/whooper"),
                folder("~/.cache/whooper/checkouts"),
                folder("~/.cache/whooper/checkouts/pr-1"),
                folder("~/.cache/whooper/checkouts/pr-1/.git"),
                file("~/.cache/whooper/checkouts/pr-1/.git/HEAD", 1, old),
                file("~/.cache/whooper/checkouts/pr-1/data", 2 * GIB, old),
                folder("~/app"),
                file("~/app/package.json", 1, old),
                folder("~/app/node_modules"),
                file("~/app/node_modules/big", 2 * GIB, old),
                folder("~/app/node_modules/dep"),
                folder("~/app/node_modules/dep/.git"),
                file("~/app/node_modules/dep/.git/HEAD", 1, old),
            ]),
            json!({"git": {"~/.cache/whooper/checkouts/pr-1": git, "~/app/node_modules/dep": {}}}),
        );
    };
    let verdict = |trubbish: &Trubbish, scan: &Value, path: &str| {
        Trubbish::item(scan, &trubbish.path(path))["verdict"].clone()
    };

    let trubbish = Trubbish::new();
    whooper(&trubbish, json!({}));
    let scan = trubbish.scan_once();
    let cache = verdict(&trubbish, &scan, "~/.cache/whooper/checkouts");
    assert_eq!(cache["is"], "can_be_deleted", "{cache:#}");
    let clone = verdict(&trubbish, &scan, "~/.cache/whooper/checkouts/pr-1");
    assert_eq!(clone["is"], "check_first", "{clone:#}");
    let modules = verdict(&trubbish, &scan, "~/app/node_modules");
    assert_eq!(modules["is"], "check_first", "{modules:#}");

    let trubbish = Trubbish::new();
    whooper(&trubbish, json!({"uncommitted": 3}));
    let scan = trubbish.scan_once();
    let cache = verdict(&trubbish, &scan, "~/.cache/whooper/checkouts");
    assert_eq!(cache["is"], "in_use", "{cache:#}");
    assert!(
        cache["reasons"][0]
            .as_str()
            .unwrap()
            .contains("holds pr-1, which is in use: holds 3 uncommitted files"),
        "{cache:#}"
    );
}

/// Each path in the state folder with its mode, size, and last change and write, to the
/// nanosecond, so a mode set again, as by a store opened for a read, shows as a change.
fn state_files(trubbish: &Trubbish) -> Vec<(String, u32, u64, i64, i64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let mut found = Vec::new();
    let mut folders = vec![trubbish.state.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                folders.push(path.clone());
            }
            found.push((
                path.display().to_string(),
                meta.mode(),
                meta.size(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec(),
            ));
        }
    }
    found.sort();
    found
}

/// Prompting Time reads Trubbish's page again when a file in its state folder changes, so an
/// action that only reads writes nothing there, not even a folder's mode, or the page would read
/// again and again.
#[test]
fn reading_actions_change_nothing_in_the_state_folder() {
    let trubbish = Trubbish::new();
    machine(&trubbish);
    trubbish.scan_once();
    let chat = trubbish.json(&["chat-send", "--new", "--ai", "claude", "What can I delete?"]);
    let chat = chat["chat_id"].as_str().unwrap().to_owned();
    let before = state_files(&trubbish);
    let item = trubbish.path("~/repos/idle/target");
    for args in [
        &["status"][..],
        &["view"],
        &["scan-progress"],
        &["explain", &item],
        &["item-tree", &item],
        &["held"],
        &["clean-progress"],
        &["get-settings"],
        &["chat-read"],
        &["chat-read", "--item", &chat, "--limit", "1"],
        &["chat-list"],
    ] {
        trubbish.ok(args);
        assert_eq!(
            state_files(&trubbish),
            before,
            "{args:?} changed the state folder"
        );
    }
}
