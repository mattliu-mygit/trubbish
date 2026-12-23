//! Replays three past cleanup sessions, in which an agent cleaned this plugin's owner's machine by
//! hand, against Trubbish. Each session's kept and removed items become a synthetic fixture that
//! mirrors the item and the reason the session gave, with neutral paths; the mapping from the
//! sessions to these fixtures is kept outside this public repository.
//!
//! The rule: Trubbish never rates an item a session kept as Can be deleted, and gives a matching
//! reason. It may be more cautious than a session about what it removed, such as leaving a folder
//! it doesn't recognize unoffered, never less.
//!
//! Each session ran with its own window for recent writes: the first said "nothing modified in the
//! past week", the second kept a worktree fast-forwarded six days before, and the third skipped
//! "worktrees changed in the last 24 hours". Each replay sets `recent_hours` to match.

#[path = "../blackbox/common.rs"]
#[allow(dead_code)]
mod common;
#[path = "../blackbox/fake_helper.rs"]
mod fake_helper;

use std::collections::BTreeSet;

use serde_json::{Value, json};

use common::*;

const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

/// What a session did with an item, and what Trubbish must say.
struct Case {
    /// The item's path, `~/` for the home folder and `/tmp/` for the temporary folder, or a Docker
    /// ID.
    id: String,
    kept: bool,
    want: Want,
}

enum Want {
    CanBeDeleted,
    /// Check first, the item's `why` holding this.
    CheckFirst(&'static str),
    /// In use, a reason holding this.
    InUse(&'static str),
    /// In use only by a recent write, a reason holding this.
    WrittenRecently(&'static str),
    /// Check first only by a recent write, for what a command makes again, the recent-write
    /// check's words holding this: offered to a clean the user confirms, never Can be deleted.
    CheckFirstRecent(&'static str),
    /// Kept by the Keep list, its reason holding this.
    Kept(&'static str),
    /// No item: Trubbish doesn't recognize it, so it never offers it.
    NotAnItem,
}

use Want::*;

fn kept(id: impl Into<String>, want: Want) -> Case {
    Case {
        id: id.into(),
        kept: true,
        want,
    }
}

fn removed(id: impl Into<String>, want: Want) -> Case {
    Case {
        id: id.into(),
        kept: false,
        want,
    }
}

/// A synthetic machine: folders with one large file each, written some time ago, and what the
/// checks read.
struct Fixture {
    now: i64,
    entries: Vec<Value>,
    folders: BTreeSet<String>,
    processes: Vec<Value>,
    git: serde_json::Map<String, Value>,
    docker: Value,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            now: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64,
            entries: Vec::new(),
            folders: BTreeSet::new(),
            processes: Vec::new(),
            git: serde_json::Map::new(),
            docker: Value::Null,
        }
    }

    /// `path` in the fixture: `/tmp/` becomes the temporary folder as the scan finds it.
    fn real(path: &str) -> String {
        match path.strip_prefix("/tmp/") {
            Some(rest) => format!("{TEMPORARY}/{rest}"),
            None => path.to_owned(),
        }
    }

    /// The folder `path` and each folder above it, below the home or temporary folder.
    fn folder(&mut self, path: &str) {
        let path = Fixture::real(path);
        let mut at = String::new();
        for (index, part) in path.split('/').enumerate() {
            if index > 0 {
                at.push('/');
            }
            at.push_str(part);
            let root = at == "~" || at == TEMPORARY || TEMPORARY.starts_with(&format!("{at}/"));
            if !at.is_empty() && !root && self.folders.insert(at.clone()) {
                self.entries.push(json!({"path": at, "kind": "folder"}));
            }
        }
    }

    /// A file of `mib` MiB at `path`, last written `ago` seconds before now.
    fn file(&mut self, path: &str, mib: u64, ago: i64) {
        let path = Fixture::real(path);
        self.folder(path.rsplit_once('/').unwrap().0);
        self.entries.push(json!({
            "path": path, "kind": "file", "private": mib * MIB, "blocks": mib * MIB, "mtime": self.now - ago
        }));
    }

    /// A folder holding 500 MiB, written `ago` seconds before now.
    fn data(&mut self, path: &str, ago: i64) {
        self.file(&format!("{path}/data.bin"), 500, ago);
    }

    /// A Rust project at `path` whose `target/` was written `ago` seconds before now.
    fn rust(&mut self, path: &str, ago: i64) {
        self.file(&format!("{path}/Cargo.toml"), 0, 30 * DAY);
        self.data(&format!("{path}/target"), ago);
    }

    /// A linked worktree at `path`, written `ago` seconds before now, with git state `git`.
    fn worktree(&mut self, path: &str, ago: i64, git: Value) {
        self.file(&format!("{path}/.git"), 0, 60 * DAY);
        self.data(path, ago);
        self.git.insert(Fixture::real(path), git);
    }

    /// A main checkout at `path`, written `ago` seconds before now, with git state `git`.
    fn clone(&mut self, path: &str, ago: i64, git: Value) {
        self.file(&format!("{path}/.git/HEAD"), 0, 60 * DAY);
        self.data(path, ago);
        self.git.insert(Fixture::real(path), git);
    }

    fn process(&mut self, pid: u32, name: &str, cwd: &str, files: &[&str]) {
        let files: Vec<String> = files.iter().map(|file| Fixture::real(file)).collect();
        self.processes
            .push(json!({"pid": pid, "name": name, "cwd": Fixture::real(cwd), "files": files}));
    }

    /// Scans the fixture with `recent_hours` and the shared keep file `keep`, on Prompting Time's
    /// storage helper when `helper`, and returns the scan.
    fn scan(self, helper: bool, recent_hours: u32, keep: &str) -> (Trubbish, Value) {
        let trubbish = if helper {
            Trubbish::on_helper()
        } else {
            Trubbish::new()
        };
        trubbish.ok(&[
            "save-settings",
            &json!({"recent_hours": recent_hours}).to_string(),
        ]);
        trubbish.shared_keep(keep);
        trubbish.machine(
            200 * GIB,
            Value::Array(self.entries),
            json!({"processes": self.processes, "git": self.git, "docker": self.docker}),
        );
        let scan = trubbish.scan_once();
        assert_eq!(scan["problems"], json!([]), "{:#}", scan["problems"]);
        (trubbish, scan)
    }
}

/// Checks each case against the scan, and that no case a session kept expects Can be deleted.
fn replay(trubbish: &Trubbish, scan: &Value, cases: &[Case]) {
    let mut wrong = Vec::new();
    for case in cases {
        assert!(
            !(case.kept && matches!(case.want, CanBeDeleted)),
            "{}: a session kept it, so Trubbish must never rate it Can be deleted",
            case.id
        );
        let id = trubbish.path(&Fixture::real(&case.id));
        let item = scan["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == id.as_str());
        let verdict = item.map(|item| &item["verdict"]);
        let reasons: Vec<&str> = verdict
            .and_then(|verdict| verdict["reasons"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let fits = match (&case.want, item) {
            (NotAnItem, None) => true,
            (CanBeDeleted, Some(item)) => item["verdict"]["is"] == "can_be_deleted",
            (CheckFirst(why), Some(item)) => {
                item["verdict"]["is"] == "check_first"
                    && item["why"].as_str().unwrap().contains(why)
            }
            (InUse(reason), Some(item)) => {
                item["verdict"]["is"] == "in_use"
                    && item["written_recently"].is_null()
                    && reasons.iter().any(|said| said.contains(reason))
            }
            (WrittenRecently(reason), Some(item)) => {
                item["verdict"]["is"] == "in_use"
                    && item["written_recently"].is_object()
                    && reasons.iter().any(|said| said.contains(reason))
            }
            (CheckFirstRecent(says), Some(item)) => {
                item["verdict"]["is"] == "check_first"
                    && item["written_recently"].is_object()
                    && (item["checks"].as_array().unwrap().iter()).any(|check| {
                        check["check"] == "recent_writes"
                            && check["in_use"] == true
                            && check["says"].as_str().unwrap().contains(says)
                    })
            }
            (Kept(why), Some(item)) => {
                item["verdict"]["is"] == "kept"
                    && item["verdict"]["why"].as_str().unwrap().contains(why)
            }
            _ => false,
        };
        // Nor a folder in it that goes on its own (`item-tree`).
        let offered_inside = match item {
            Some(_) if case.kept && id.starts_with('/') => {
                offered_in(&trubbish.json(&["item-tree", &id])["tree"])
            }
            _ => None,
        };
        if let Some(inside) = offered_inside {
            wrong.push(format!(
                "{}: kept by the session, but {inside} in it rated Can be deleted",
                case.id
            ));
        } else if case.kept && item.is_some_and(|item| item["verdict"]["is"] == "can_be_deleted") {
            wrong.push(format!(
                "{}: kept by the session, rated Can be deleted",
                case.id
            ));
        } else if !fits {
            wrong.push(format!(
                "{}: wanted {}, got {}",
                case.id,
                describe(&case.want),
                item.map_or("no item".to_string(), |item| format!(
                    "{} (why: {})",
                    item["verdict"], item["why"]
                ))
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The first folder in an `item-tree` node rated Can be deleted, if any.
fn offered_in(node: &Value) -> Option<String> {
    if node["verdict"]["is"] == "can_be_deleted" {
        return node["path"].as_str().map(str::to_owned);
    }
    node["children"].as_array()?.iter().find_map(offered_in)
}

fn describe(want: &Want) -> String {
    match want {
        CanBeDeleted => "Can be deleted".into(),
        CheckFirst(why) => format!("Check first, why holding {why:?}"),
        InUse(reason) => format!("In use, a reason holding {reason:?}"),
        WrittenRecently(reason) => format!("Written recently, a reason holding {reason:?}"),
        CheckFirstRecent(says) => format!("Check first, written recently, saying {says:?}"),
        Kept(why) => format!("Kept, why holding {why:?}"),
        NotAnItem => "no item".into(),
    }
}

fn hex(digit: char) -> String {
    digit.to_string().repeat(64)
}

/// The first session: caches, leftover Docker volumes, old worktrees, and backups, with "nothing
/// modified in the past week, nothing a running process is using, and nothing that holds work not
/// saved somewhere else".
#[test]
fn session_one_week_window() {
    session_one(false);
}

/// The same on Prompting Time's storage helper, which gives the same verdicts and reasons.
#[test]
fn session_one_week_window_on_the_helper() {
    session_one(true);
}

fn session_one(helper: bool) {
    let mut fx = Fixture::new();
    // Kept: a running `uv run` job held uv's cache lock.
    fx.data("~/.cache/uv", 2 * HOUR);
    fx.file("~/.cache/uv/.lock", 0, 10 * DAY);
    fx.process(101, "uv", "~/research", &["~/.cache/uv/.lock"]);
    // Kept: a worktree and the main checkout with activity today.
    fx.worktree("~/repos/app-feedback", 3 * HOUR, json!({}));
    fx.clone("~/repos/app", 2 * HOUR, json!({}));
    // Kept: Rust build output in projects changed this week.
    fx.rust("~/proj/viz", 4 * HOUR);
    fx.rust("~/repos/tool-ui", 5 * DAY);
    // Kept: worktrees with commits not on any remote, uncommitted edits, or detached commits.
    fx.worktree("~/repos/app-unpushed", 20 * DAY, json!({"unpushed": 4}));
    fx.worktree("~/repos/app-dirty", 20 * DAY, json!({"uncommitted": 6}));
    fx.worktree(
        "~/repos/app/.claude/worktrees/agent-1",
        50 * DAY,
        json!({"unpushed": 3, "unheld": 3}),
    );
    // Kept, the owner's call: migration backups and a folder of experiment clones.
    fx.data("~/Migration-backup", 60 * DAY);
    fx.data("~/notes/experiment/repos", 30 * DAY);
    // Kept, "your Codex history": a month of transcripts.
    fx.data("~/.codex/sessions/2026/08", 120 * DAY);
    // Removed: build caches no Go build or gopls was using.
    fx.data("~/Library/Caches/go-build", 8 * DAY);
    fx.data("~/Library/Caches/gopls", 9 * DAY);
    fx.data("~/.cache/whooper/go-build", 8 * DAY);
    fx.data("~/Library/Caches/Yarn", 40 * DAY);
    // Removed: clean worktrees whose every commit was pushed.
    fx.worktree("~/repos/app-merged", 20 * DAY, json!({}));
    // Removed: Rust build output untouched for over a week.
    fx.rust("~/scratch/tool-a", 8 * DAY);
    // Removed: installers in Downloads.
    fx.data("~/Downloads/installers", 30 * DAY);
    // Docker: leftover unnamed volumes removed; named ones kept by `docker volume prune`; the
    // volumes of the run in progress kept; the build cache removed.
    fx.docker = json!({
        "volumes": [
            {"name": hex('a'), "size": 2 * GIB},
            {"name": hex('b'), "size": GIB},
            {"name": "devstack_db", "size": GIB},
        ],
        "containers": [{"name": "review-7-mysql", "running": true, "mounts": [hex('b')]}],
        "build_cache": {"size": 3 * GIB, "in_use": false, "last_used": fx.now - 20 * DAY}
    });

    let (trubbish, scan) = fx.scan(helper, 168, "");
    replay(
        &trubbish,
        &scan,
        &[
            kept("~/.cache/uv", InUse("holds uv's lock")),
            kept(
                "~/repos/app-feedback",
                WrittenRecently("wait until it's 7 days old"),
            ),
            kept("~/repos/app", InUse("wait until it's 7 days old")),
            // Kept only for recent writes, with nothing building in them: Check first, for a
            // clean the user confirms, which says what cleaning them now costs.
            kept(
                "~/proj/viz/target",
                CheckFirstRecent("something may still be building here"),
            ),
            kept(
                "~/repos/tool-ui/target",
                CheckFirstRecent("written 5 days ago — something may still be building here"),
            ),
            kept("~/repos/app-unpushed", InUse("4 commits on no remote")),
            kept("~/repos/app-dirty", InUse("6 uncommitted files")),
            kept(
                "~/repos/app/.claude/worktrees/agent-1",
                InUse("3 commits no branch holds"),
            ),
            kept("~/Migration-backup", NotAnItem),
            kept("~/notes/experiment/repos", NotAnItem),
            kept("~/.codex/sessions/2026/08", CheckFirst("past Codex chats")),
            kept("docker:volume:devstack_db", CheckFirst("may hold data")),
            kept(
                format!("docker:volume:{}", hex('b')),
                InUse("review-7-mysql (running)"),
            ),
            removed("~/Library/Caches/go-build", CanBeDeleted),
            removed("~/Library/Caches/gopls", CanBeDeleted),
            removed("~/.cache/whooper/go-build", CanBeDeleted),
            removed("~/Library/Caches/Yarn", CanBeDeleted),
            removed("~/repos/app-merged", CheckFirst("files git doesn't track")),
            removed("~/scratch/tool-a/target", CanBeDeleted),
            removed("~/Downloads/installers", NotAnItem),
            removed(format!("docker:volume:{}", hex('a')), CanBeDeleted),
            removed("docker:build-cache", CanBeDeleted),
        ],
    );
}

/// The second session: "clean up the caches we don't seem to use, same with docker volumes, ... and
/// old git worktrees that haven't seen any new actions". It kept three approved items that failed
/// its checks.
#[test]
fn session_two_new_actions() {
    session_two(false);
}

/// The same on Prompting Time's storage helper, which gives the same verdicts and reasons.
#[test]
fn session_two_new_actions_on_the_helper() {
    session_two(true);
}

fn session_two(helper: bool) {
    let mut fx = Fixture::new();
    // Kept: an overnight `uv run` job held the cache lock.
    fx.data("~/.cache/uv", 30 * HOUR);
    fx.file("~/.cache/uv/.lock", 0, 10 * DAY);
    fx.process(201, "uv", "~/research", &["~/.cache/uv/.lock"]);
    // Kept: the default branch was fast-forwarded in this worktree six days before.
    fx.worktree("~/repos/app-trajectories", 6 * DAY, json!({}));
    // Kept: a clone with 28 commits on local branches that no remote holds.
    fx.clone("~/other-lib", 120 * DAY, json!({"unpushed": 28}));
    // Kept: unpushed commits; 1,745 uncommitted changes; worktrees committed today.
    fx.worktree("~/repos/app-stack", 20 * DAY, json!({"unpushed": 17}));
    fx.clone(
        "~/repos/service-poc",
        40 * DAY,
        json!({"uncommitted": 1745}),
    );
    fx.worktree("~/repos/app-feature-x", 2 * HOUR, json!({}));
    // Kept: Whooper was running, so its checkouts were in use.
    fx.data("~/.cache/whooper/checkouts", 3 * DAY);
    fx.process(202, "whooper", "~/plugins/whooper", &[]);
    // Kept: agent history.
    fx.data("~/.claude/projects/-home-repos-app", 2 * HOUR);
    fx.data("~/.codex/sessions/2026/09", 90 * DAY);
    // Kept: an audit folder made the day before, unrecognized.
    fx.data("~/scratch/audit", DAY);
    // Removed: caches.
    for cache in [
        "~/Library/Caches/go-build",
        "~/Library/Caches/gopls",
        "~/Library/Caches/Homebrew",
        "~/Library/Caches/Yarn",
        "~/Library/Caches/pip",
    ] {
        fx.data(cache, 10 * DAY);
    }
    // Removed: migration leftovers and old experiment data, unrecognized.
    fx.data("~/mac-backup", 60 * DAY);
    // Removed: worktrees from months before, clean and pushed.
    fx.worktree("~/repos/app-runtime-id", 120 * DAY, json!({}));
    fx.worktree("~/repos/app-secrets", 40 * DAY, json!({}));
    fx.docker = json!({
        "volumes": [
            {"name": hex('c'), "size": GIB},
            {"name": "devstack_mysql", "size": GIB},
            {"name": "service_mysql-data", "size": 30 * GIB},
        ],
        "containers": [{"name": "service-mysql-1", "running": true, "mounts": ["service_mysql-data"]}]
    });

    let (trubbish, scan) = fx.scan(helper, 168, "");
    replay(
        &trubbish,
        &scan,
        &[
            kept("~/.cache/uv", InUse("holds uv's lock")),
            kept(
                "~/repos/app-trajectories",
                WrittenRecently("written 6 days ago"),
            ),
            kept("~/other-lib", InUse("28 commits on no remote")),
            kept("~/repos/app-stack", InUse("17 commits on no remote")),
            kept("~/repos/service-poc", InUse("1745 uncommitted files")),
            kept("~/repos/app-feature-x", WrittenRecently("written 2 h ago")),
            kept("~/.cache/whooper/checkouts", InUse("Whooper is running")),
            kept(
                "docker:volume:service_mysql-data",
                InUse("service-mysql-1 (running)"),
            ),
            kept(
                "~/.claude/projects/-home-repos-app",
                InUse("written 2 h ago"),
            ),
            kept("~/.codex/sessions/2026/09", CheckFirst("past Codex chats")),
            kept("~/scratch/audit", NotAnItem),
            removed("~/Library/Caches/go-build", CanBeDeleted),
            removed("~/Library/Caches/gopls", CanBeDeleted),
            removed("~/Library/Caches/Homebrew", CanBeDeleted),
            removed("~/Library/Caches/Yarn", CanBeDeleted),
            removed("~/Library/Caches/pip", CanBeDeleted),
            removed("~/mac-backup", NotAnItem),
            removed(
                "~/repos/app-runtime-id",
                CheckFirst("files git doesn't track"),
            ),
            removed("~/repos/app-secrets", CheckFirst("files git doesn't track")),
            removed(format!("docker:volume:{}", hex('c')), CanBeDeleted),
            // Removed by the session, which reset local dev data; Trubbish asks first.
            removed("docker:volume:devstack_mysql", CheckFirst("may hold data")),
        ],
    );
}

/// The third session: "clean all items that aren't actively being used", read as "a running process
/// has files open there or is working inside it, or it holds uncommitted or unpushed work", with
/// `/tmp` worktrees changed in the last 24 hours skipped, while other agents worked on the machine.
#[test]
fn session_three_actively_used() {
    session_three(false);
}

/// The same on Prompting Time's storage helper, which gives the same verdicts and reasons.
#[test]
fn session_three_actively_used_on_the_helper() {
    session_three(true);
}

fn session_three(helper: bool) {
    let mut fx = Fixture::new();
    // Kept: cargo clippy and test ran in this project.
    fx.rust("~/repos/hosted", 2 * HOUR);
    // A release build from weeks before: cargo running in the project holds it too.
    fx.data("~/repos/hosted/target/release", 40 * DAY);
    fx.process(
        301,
        "cargo",
        "~/repos/hosted",
        &["~/repos/hosted/target/debug/.cargo-lock"],
    );
    // Kept: a 21-day-old `uv run` job used uv's cache.
    fx.data("~/.cache/uv", 3 * DAY);
    fx.file("~/.cache/uv/.lock", 0, 21 * DAY);
    fx.process(302, "uv", "~/research", &["~/.cache/uv/.lock"]);
    // Kept: Codex's app-server was running.
    fx.data("~/.codex/sessions/2026/10", 60 * DAY);
    fx.process(303, "codex", "~/repos", &[]);
    // Kept: Whooper was running.
    fx.data("~/.cache/whooper/checkouts", 5 * HOUR);
    fx.process(304, "whooper", "~/.cache/whooper/checkouts/pr-9", &[]);
    // Kept: /tmp worktrees changed in the last 24 hours, and one a process works in.
    fx.worktree("/tmp/wt-recent", 5 * HOUR, json!({}));
    fx.worktree("/tmp/wt-busy", 3 * DAY, json!({}));
    fx.process(305, "bun", "/tmp/wt-busy/frontends/app", &[]);
    // Kept, though the session removed it: another session had put it on its keep list.
    fx.worktree("/tmp/wt-kept", 3 * DAY, json!({}));
    // Kept: worktrees with uncommitted files.
    fx.worktree("~/repos/app-forge-ui", 3 * DAY, json!({"uncommitted": 38}));
    fx.worktree(
        "~/repos/app-forge-stack",
        3 * DAY,
        json!({"uncommitted": 1}),
    );
    // Kept: a /tmp worktree on a detached commit no branch holds.
    fx.worktree(
        "/tmp/wt-detached",
        5 * DAY,
        json!({"unpushed": 2, "unheld": 2}),
    );
    // Kept: a folder whose .git file had gone; unrecognized.
    fx.data("/tmp/wt-lost-git", 5 * DAY);
    // Not from a session, the rule its checks of uncommitted work imply: a cache item, here
    // `node_modules`, holding a git dependency's checkout with uncommitted files is kept, as the
    // checkout would be.
    fx.file("~/repos/web/package.json", 0, 30 * DAY);
    fx.data("~/repos/web/node_modules", 10 * DAY);
    fx.clone(
        "~/repos/web/node_modules/dep",
        10 * DAY,
        json!({"uncommitted": 3}),
    );
    // Kept: an audit folder's results; its clones, clean and pushed, were removed.
    fx.data("~/scratch/audit", 8 * DAY);
    fx.clone("~/scratch/audit/fix/clone-1", 8 * DAY, json!({}));
    // Removed: build caches and idle Rust build output.
    fx.data("~/Library/Caches/go-build", 2 * DAY);
    fx.data("~/Library/Caches/gopls", 2 * DAY);
    fx.rust("~/repos/pt", 2 * DAY);
    fx.rust("~/repos/eevee", 3 * DAY);
    // Removed: a one-off database backup, unrecognized.
    fx.data("~/.local/share/agent/sessions.db.backup-1208", 14 * DAY);
    // Removed: worktrees merged and clean, in the home folder and /tmp.
    fx.worktree("~/repos/app-merged", 3 * DAY, json!({}));
    fx.worktree("/tmp/wt-old", 6 * DAY, json!({}));
    fx.docker = json!({
        "volumes": [
            {"name": hex('d'), "size": GIB},
            {"name": "linux-target-cache", "size": 40 * GIB},
            {"name": "service_mysql-data", "size": 31 * GIB},
        ],
        "containers": [{"name": "service-mysql-1", "running": true, "mounts": ["service_mysql-data"]}],
        "build_cache": {"size": 17 * GIB, "in_use": false, "last_used": fx.now - 3 * DAY}
    });

    let keep = format!("{TEMPORARY}/wt-kept # another session's PR worktree, still under review\n");
    let (trubbish, scan) = fx.scan(helper, 24, &keep);
    replay(
        &trubbish,
        &scan,
        &[
            kept("~/repos/hosted/target", InUse("cargo (process 301)")),
            kept("~/.cache/uv", InUse("holds uv's lock")),
            kept("~/.codex/sessions/2026/10", InUse("Codex is running")),
            kept("~/.cache/whooper/checkouts", InUse("Whooper is running")),
            kept(
                "docker:volume:service_mysql-data",
                InUse("service-mysql-1 (running)"),
            ),
            kept(
                "/tmp/wt-recent",
                WrittenRecently("written 5 h ago; wait until it's 24 h old"),
            ),
            kept("/tmp/wt-busy", InUse("bun (process 305) works in")),
            kept("/tmp/wt-kept", Kept("another session's PR worktree")),
            kept("~/repos/app-forge-ui", InUse("38 uncommitted files")),
            kept("~/repos/app-forge-stack", InUse("1 uncommitted file")),
            kept("~/repos/web/node_modules", InUse("3 uncommitted files")),
            kept("~/repos/web/node_modules/dep", InUse("3 uncommitted files")),
            kept("/tmp/wt-detached", InUse("2 commits no branch holds")),
            kept("/tmp/wt-lost-git", NotAnItem),
            kept("~/scratch/audit", NotAnItem),
            removed(
                "~/scratch/audit/fix/clone-1",
                CheckFirst("files git doesn't track"),
            ),
            removed("~/Library/Caches/go-build", CanBeDeleted),
            removed("~/Library/Caches/gopls", CanBeDeleted),
            removed("~/repos/pt/target", CanBeDeleted),
            removed("~/repos/eevee/target", CanBeDeleted),
            removed("~/.local/share/agent/sessions.db.backup-1208", NotAnItem),
            removed("~/repos/app-merged", CheckFirst("files git doesn't track")),
            removed("/tmp/wt-old", CheckFirst("files git doesn't track")),
            removed(format!("docker:volume:{}", hex('d')), CanBeDeleted),
            // Removed by the session; another session's next Linux build then started over.
            removed(
                "docker:volume:linux-target-cache",
                CheckFirst("may hold data"),
            ),
            removed("docker:build-cache", CanBeDeleted),
        ],
    );
}
