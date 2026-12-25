//! The chat end to end, through the binary: `trubbish run` runs eevee-chat's host, and the agents
//! are eevee's stand-ins (`eevee::fake`) on its `PATH` under each CLI's name, each logging what it
//! saw to `agent-log.jsonl` in the chat's folder. A message `mcp trubbish <tool> <input>` has the
//! stand-in call that tool of `trubbish mcp`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eevee_os::spawn::Spawn;
use serde_json::{Value, json};

use crate::common::*;

/// The `python3` on this process's `PATH`, which runs the stand-ins.
fn python() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|folder| folder.join("python3"))
        .find(|candidate| candidate.is_file())
        .expect("python3 on PATH")
}

/// Writes eevee's stand-ins into `<root>/stand-ins`, installs them in `<root>/bin`, and returns
/// the `PATH` that finds them first.
fn stand_ins(trubbish: &Trubbish) -> PathBuf {
    let bin = trubbish.root.join("bin");
    eevee::fake::stand_ins(&trubbish.root.join("stand-ins"))
        .unwrap()
        .install(&bin, &python())
        .unwrap();
    PathBuf::from(format!("{}:/usr/bin:/bin", bin.display()))
}

/// A Trubbish whose newest scan holds an idle Rust `target/` of 2 GiB, running with the
/// stand-ins, its first scan ended.
fn scanned() -> (Trubbish, Running) {
    let trubbish = Trubbish::new();
    let old = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 5 * 86_400;
    trubbish.disk(
        358 * GIB,
        json!([
            {"path": "~/repos", "kind": "folder"},
            {"path": "~/repos/idle", "kind": "folder"},
            {"path": "~/repos/idle/Cargo.toml", "kind": "file", "private": 1, "blocks": 1, "mtime": old},
            {"path": "~/repos/idle/target", "kind": "folder"},
            {"path": "~/repos/idle/target/build", "kind": "file", "private": 2 * GIB, "blocks": 2 * GIB, "mtime": old},
        ]),
    );
    let running = start_scanned(&trubbish);
    (trubbish, running)
}

/// Starts `trubbish` with the stand-ins, and waits for its first scan to end.
fn start_scanned(trubbish: &Trubbish) -> Running {
    let path = stand_ins(trubbish);
    let running = trubbish.start_with(&[("PATH", Path::new(&path))]);
    trubbish.ok(&["scan-now"]);
    wait_for("the first scan", || !trubbish.scans().is_empty());
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    running
}

/// The chat's items of `kind`.
fn kinds(chat: &Value, kind: &str) -> Vec<Value> {
    (chat["chat"]["items"].as_array().unwrap().iter())
        .filter(|item| item["kind"] == kind)
        .cloned()
        .collect()
}

/// The chat once its `n`th turn has ended and it is idle.
fn ended(trubbish: &Trubbish, n: usize) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let chat = trubbish.json(&["chat-read"]);
        if chat["chat"]["status"] == "idle" && kinds(&chat, "ended").len() == n {
            return chat;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for turn {n}'s end: {chat:#}\nrun: {}",
            trubbish.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What the stand-in logged in the chat's folder.
fn agent_log(trubbish: &Trubbish, chat: &str) -> Vec<Value> {
    let path = trubbish
        .root
        .join("cache/trubbish/chats")
        .join(chat)
        .join("agent-log.jsonl");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn the_agent_calls_explain_without_asking() {
    let (trubbish, _running) = scanned();
    assert_eq!(trubbish.json(&["chat-read"])["chat"], Value::Null);
    let target = trubbish.path("~/repos/idle/target");
    let message = format!("mcp trubbish explain {}", json!({"item": target}));
    let sent = trubbish.json(&[
        "chat-send",
        "--new",
        "--ai",
        "claude",
        "--model",
        "opus",
        "--effort",
        "high",
        &message,
    ]);
    assert_eq!(
        (&sent["ai"], &sent["model"], &sent["effort"]),
        (&json!("claude"), &json!("opus"), &json!("high"))
    );
    let id = sent["chat_id"].as_str().unwrap().to_owned();
    let done = ended(&trubbish, 1);
    assert_eq!(done["chat"]["items"][0]["text"], message);
    // Claude Code's stand-in asks before a tool no rule allows; this one ran without asking.
    assert_eq!(kinds(&done, "approval"), Vec::<Value>::new(), "{done:#}");
    let called = (agent_log(&trubbish, &id).into_iter())
        .find(|entry| entry["event"] == "mcp")
        .unwrap_or_else(|| panic!("no tool call: {done:#}"));
    assert_eq!(
        called["tools"],
        json!([
            "scan_now",
            "scan_progress",
            "free_space",
            "list_items",
            "item_tree",
            "holders",
            "recheck",
            "age_breakdown",
            "explain",
            "filter_view",
            "history",
            "keep",
            "clean",
            "clean_progress",
            "memory_list",
            "memory_stop",
            "propose"
        ])
    );
    let text = called["called"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("Verdict: Can be deleted"), "{text}");
    assert!(
        kinds(&done, "assistant").iter().any(|said| said["text"]
            .as_str()
            .unwrap()
            .contains("Verdict: Can be deleted")),
        "{done:#}"
    );
    // The page's chat is that one, and the agent's environment marks it, so a confirmed answer
    // its shell ran would be refused.
    let started = (agent_log(&trubbish, &id).into_iter())
        .find(|entry| entry["event"] == "started")
        .unwrap();
    assert_eq!(started["env"]["EEVEE_CHAT_AGENT"], id.as_str());
    // The chat's model and effort reach the CLI.
    assert!(
        (started["argv"].as_array().unwrap()).contains(&json!("--model=opus")),
        "{}",
        started["argv"]
    );
    assert_eq!(started["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "high");
}

/// `chat-answer` answers the approval the agent waits on once Matt confirms it: `--print` shows
/// the answer and answers nothing, the agent running the confirmed answer from its shell is
/// refused, and `--expect` answers it.
#[test]
fn an_answer_is_confirmed_and_refused_to_the_agent() {
    let (trubbish, _running) = scanned();
    trubbish.ok(&["save-settings", r#"{"chat_level": "ask"}"#]);
    let sent = trubbish.json(&["chat-send", "--new", "--ai", "claude", "approve"]);
    let id = sent["chat_id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    let approval = loop {
        let chat = trubbish.json(&["chat-read"]);
        if let Some(approval) = kinds(&chat, "approval").pop() {
            break approval;
        }
        assert!(Instant::now() < deadline, "no approval: {chat:#}");
        std::thread::sleep(Duration::from_millis(50));
    };
    let request = approval["id"].as_str().unwrap();
    let answer = ["chat-answer", "--request", request, "--option", "allow"];
    let printed = trubbish.ok(&[&answer[..], &["--print"]].concat());
    let fingerprint = printed
        .lines()
        .last()
        .unwrap()
        .strip_prefix("fingerprint: ")
        .unwrap();
    let confirmed = [&answer[..], &["--expect", fingerprint]].concat();
    let refused = trubbish
        .command(&confirmed)
        .env("EEVEE_CHAT_AGENT", &id)
        .output_locked()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("an agent started this"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let chat = trubbish.json(&["chat-read"]);
    assert_eq!(kinds(&chat, "approval")[0]["status"], "waiting", "{chat:#}");
    assert_eq!(trubbish.ok(&confirmed), "Answered the agent.\n");
    let done = ended(&trubbish, 1);
    assert_eq!(kinds(&done, "approval")[0]["answer"], "allow", "{done:#}");
}

#[test]
fn propose_shows_a_card_and_filter_view_switches_the_pages_view() {
    let (trubbish, _running) = scanned();
    let target = trubbish.path("~/repos/idle/target");
    let proposal = json!({
        "title": "Free 2 GiB",
        "body": "repos/idle/target is Rust build output nothing uses.",
        "target": format!("select:{}", json!([target])),
    });
    let first = trubbish.json(&[
        "chat-send",
        "--new",
        "--ai",
        "claude",
        &format!("mcp trubbish propose {proposal}"),
    ]);
    let done = ended(&trubbish, 1);
    let cards = kinds(&done, "proposal");
    assert_eq!(cards.len(), 1, "{done:#}");
    assert_eq!(cards[0]["title"], "Free 2 GiB");
    assert_eq!(cards[0]["target"], proposal["target"]);

    let id = first["chat_id"].as_str().unwrap();
    trubbish.json(&[
        "chat-send",
        r#"mcp trubbish list_items {"view": "can_be_deleted"}"#,
    ]);
    ended(&trubbish, 2);
    let listed = (agent_log(&trubbish, id).into_iter())
        .filter(|entry| entry["event"] == "mcp")
        .nth(1)
        .unwrap();
    let text = listed["called"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let listed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(listed["items"][0]["id"], target.as_str(), "{listed:#}");
    assert_eq!(listed["items"][0]["verdict"], "Can be deleted");
    assert_eq!(listed["can_be_deleted"], "2.0 GiB");

    assert_eq!(trubbish.json(&["view"])["agent_view"], Value::Null);
    let message = r#"mcp trubbish filter_view {"view": "check_first"}"#;
    trubbish.json(&["chat-send", message]);
    ended(&trubbish, 3);
    assert_eq!(
        trubbish.json(&["view"])["agent_view"]["view"],
        "check_first"
    );
    // A new chat starts fresh and becomes the page's.
    let new = trubbish.json(&["chat-send", "--new", "Hello"]);
    assert_ne!(new["chat_id"], first["chat_id"]);
    assert_eq!(new["chat"]["items"][0]["text"], "Hello", "{new:#}");
    assert_eq!(trubbish.json(&["chat-read"])["chat_id"], new["chat_id"]);
}

/// A home folder holding, each a real folder and on the fake disk, an idle Rust `target/` of 2 GiB,
/// a `target/` cargo builds in now, a
/// worktree nothing uses, which is Check first, and `~/.ssh`; and an unused Docker volume.
fn agent_machine(trubbish: &Trubbish, processes: Value) {
    let old = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 5 * 86_400;
    let home = &trubbish.home;
    for project in ["idle", "busy"] {
        std::fs::create_dir_all(home.join(format!("repos/{project}/target/debug"))).unwrap();
        std::fs::write(
            home.join(format!("repos/{project}/Cargo.toml")),
            "[package]\n",
        )
        .unwrap();
        std::fs::write(home.join(format!("repos/{project}/target/debug/app")), "x").unwrap();
    }
    std::fs::create_dir_all(home.join("repos/wt")).unwrap();
    std::fs::write(
        home.join("repos/wt/.git"),
        "gitdir: ../main/.git/worktrees/wt\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "key").unwrap();
    let file = |path: &str, bytes: u64| json!({"path": path, "kind": "file", "private": bytes, "blocks": bytes, "mtime": old});
    let folder = |path: &str| json!({"path": path, "kind": "folder"});
    trubbish.machine(
        358 * GIB,
        json!([
            folder("~/repos"),
            folder("~/repos/idle"),
            file("~/repos/idle/Cargo.toml", 1),
            folder("~/repos/idle/target"),
            file("~/repos/idle/target/build", 2 * GIB),
            folder("~/repos/busy"),
            file("~/repos/busy/Cargo.toml", 1),
            folder("~/repos/busy/target"),
            file("~/repos/busy/target/build", 3 * GIB),
            folder("~/repos/wt"),
            file("~/repos/wt/.git", 1),
            file("~/repos/wt/data.bin", 500 * MIB),
            folder("~/.ssh"),
            file("~/.ssh/id_ed25519", GIB),
        ]),
        json!({
            "processes": processes,
            "git": {"~/repos/wt": {}},
            "docker": {"volumes": [{"name": "app_db", "size": 4 * GIB}], "containers": []}
        }),
    );
}

/// cargo building in `~/repos/busy`.
fn cargo_in_busy() -> Value {
    json!([{"pid": 41, "name": "cargo", "cwd": "~/repos/busy",
            "files": ["~/repos/busy/target/debug/.cargo-lock"]}])
}

/// Has the chat's agent call its `clean` tool on `ids`, and returns what the tool answered.
fn agent_cleans(trubbish: &Trubbish, ids: &[&str]) -> Value {
    let message = format!("mcp trubbish clean {}", json!({"items": ids}));
    let sent = trubbish.json(&["chat-send", "--new", "--ai", "claude", &message]);
    let done = ended(trubbish, 1);
    // Claude Code's stand-in asks before a tool no rule allows; the agent cleans without asking.
    assert_eq!(kinds(&done, "approval"), Vec::<Value>::new(), "{done:#}");
    let called = (agent_log(trubbish, sent["chat_id"].as_str().unwrap()).into_iter())
        .find(|entry| entry["event"] == "mcp")
        .unwrap_or_else(|| panic!("no tool call: {done:#}"));
    let text = called["called"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{called:#}"));
    serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"))
}

/// What a clean's progress says became of each item.
fn states(cleaning: &Value) -> Vec<(String, String)> {
    (cleaning["items"].as_array().unwrap().iter())
        .map(|item| {
            let (id, state) = (item["id"].as_str(), item["state"].as_str());
            (id.unwrap().to_owned(), state.unwrap().to_owned())
        })
        .collect()
}

/// The agent cleans a Can be deleted `target/` itself, through the sandboxed remover, and skips,
/// saying why, a Check first worktree, a `target/` in use, a protected folder, a Docker item, and an
/// ID the newest scan doesn't hold; the page's progress says the agent cleaned it.
#[test]
fn the_agent_cleans_can_be_deleted_build_output_itself_and_nothing_else() {
    let trubbish = Trubbish::new();
    agent_machine(&trubbish, cargo_in_busy());
    let _running = start_scanned(&trubbish);
    let (idle, busy, wt, ssh) = (
        trubbish.path("~/repos/idle/target"),
        trubbish.path("~/repos/busy/target"),
        trubbish.path("~/repos/wt"),
        trubbish.path("~/.ssh"),
    );
    let new = trubbish.path("~/repos/new/target");
    std::fs::create_dir_all(&new).unwrap();
    let ids = [&idle, &wt, &busy, &ssh, "docker:volume:app_db", &new];
    let ids: Vec<&str> = ids.iter().map(|id| id.as_ref()).collect();
    let answer = agent_cleans(&trubbish, &ids);
    assert_eq!(
        answer["removed"],
        json!([{"id": idle, "frees": "2.0 GiB"}]),
        "{answer:#}"
    );
    assert_eq!(answer["frees"], "2.0 GiB");
    let why = |id: &str| -> String {
        (answer["skipped"].as_array().unwrap().iter())
            .find(|skipped| skipped["id"] == id)
            .unwrap_or_else(|| panic!("{id} not skipped: {answer:#}"))["why"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(why(&wt).contains("Check first"), "{}", why(&wt));
    assert!(
        why(&busy).contains("in use: cargo (process 41)"),
        "{}",
        why(&busy)
    );
    assert!(
        why(&ssh).contains("isn't an item in Trubbish's newest scan"),
        "{}",
        why(&ssh)
    );
    assert!(why("docker:volume:app_db").contains("Docker's"));
    assert!(why(&new).contains("isn't an item in Trubbish's newest scan"));
    assert!(!Path::new(&idle).exists());
    for kept in [
        "repos/idle/Cargo.toml",
        "repos/busy/target/debug/app",
        "repos/wt/.git",
        ".ssh/id_ed25519",
        "repos/new/target",
    ] {
        assert!(trubbish.home.join(kept).exists(), "{kept} went");
    }
    let cleaning = &trubbish.json(&["clean-progress"])["cleaning"];
    assert_eq!(cleaning["by_agent"], true, "{cleaning:#}");
    assert!(cleaning["finished_at"].is_string());
    assert_eq!(
        states(cleaning),
        [
            (idle.clone(), "deleted".into()),
            (wt.clone(), "skipped".into()),
            (busy.clone(), "skipped".into()),
            (ssh.clone(), "skipped".into()),
            ("docker:volume:app_db".into(), "skipped".into()),
            (new.clone(), "skipped".into()),
        ]
    );
    wait_for("the clean's summary in the log", || {
        trubbish.log().contains("the agent cleaned 1 of 6 items")
    });
    // clean_progress says the same once the clean has ended.
    trubbish.json(&["chat-send", "mcp trubbish clean_progress {}"]);
    let chat = trubbish.json(&["chat-read"])["chat_id"]
        .as_str()
        .unwrap()
        .to_owned();
    ended(&trubbish, 2);
    let called = (agent_log(&trubbish, &chat).into_iter())
        .filter(|entry| entry["event"] == "mcp")
        .nth(1)
        .unwrap();
    let text = called["called"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let progress: Value = serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"));
    assert_eq!(progress["removed"], answer["removed"]);
    // What went has left the newest scan, as after a clean Matt confirms.
    let left = trubbish.json(&["view"]);
    assert!(
        !(left["scan"]["items"].as_array().unwrap().iter()).any(|item| item["id"] == idle.as_str())
    );
}

/// A `target/` cargo starts building in after the scan rated it Can be deleted is skipped: the
/// remover checks it again just before it goes.
#[test]
fn the_agent_s_clean_skips_an_item_in_use_since_the_scan() {
    let trubbish = Trubbish::new();
    agent_machine(&trubbish, json!([]));
    let _running = start_scanned(&trubbish);
    let busy = trubbish.path("~/repos/busy/target");
    let scan = trubbish.json(&["view"])["scan"].clone();
    assert_eq!(
        Trubbish::item(&scan, &busy)["verdict"],
        json!({"is": "can_be_deleted"})
    );
    agent_machine(&trubbish, cargo_in_busy());
    let answer = agent_cleans(&trubbish, &[&busy]);
    assert_eq!(answer["removed"], json!([]), "{answer:#}");
    let why = answer["skipped"][0]["why"].as_str().unwrap();
    assert!(why.contains("cargo (process 41)"), "{why}");
    assert!(trubbish.home.join("repos/busy/target/debug/app").exists());
    let cleaning = &trubbish.json(&["clean-progress"])["cleaning"];
    assert_eq!(cleaning["by_agent"], true);
    assert_eq!(states(cleaning), [(busy.clone(), "skipped".into())]);
}

/// What the chat's agent's `n`th tool call answered, as JSON.
fn answered(trubbish: &Trubbish, chat: &str, n: usize) -> Value {
    let called = (agent_log(trubbish, chat).into_iter())
        .filter(|entry| entry["event"] == "mcp")
        .nth(n)
        .unwrap_or_else(|| panic!("no tool call {n}"));
    let text = called["called"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{called:#}"));
    serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"))
}

/// Has the chat's agent call `tool` with `input` as the chat's next message, and returns what the
/// tool answered.
fn agent_calls(trubbish: &Trubbish, chat: &str, turn: usize, tool: &str, input: Value) -> Value {
    trubbish.json(&["chat-send", &format!("mcp trubbish {tool} {input}")]);
    let done = ended(trubbish, turn + 1);
    assert_eq!(kinds(&done, "approval"), Vec::<Value>::new(), "{done:#}");
    answered(trubbish, chat, turn)
}

/// The cleanup's reads and acts, as a chat of tool calls: the agent finds the scan fresh, reads
/// the free space, opens a Rust `target/` Check first as a whole because `debug/` was written an
/// hour ago, and cleans the 60-day-old `release/` inside it by its path, with `release/deps` too, of
/// which only the outer goes. Its answer gives free space before and after.
#[test]
fn the_agent_reads_free_space_and_an_items_folders_and_cleans_an_old_folder_in_it() {
    let trubbish = Trubbish::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let old = now - 60 * 86_400;
    let app = trubbish.home.join("app");
    std::fs::create_dir_all(app.join("target/debug")).unwrap();
    std::fs::create_dir_all(app.join("target/release/deps")).unwrap();
    std::fs::write(app.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(app.join("target/debug/app"), "x").unwrap();
    std::fs::write(app.join("target/release/deps/libapp.rlib"), "x").unwrap();
    let file = |path: &str, bytes: u64, mtime: i64| json!({"path": path, "kind": "file", "private": bytes, "blocks": bytes, "mtime": mtime});
    let folder = |path: &str| json!({"path": path, "kind": "folder"});
    trubbish.disk(
        54 * GIB,
        json!([
            folder("~/app"),
            file("~/app/Cargo.toml", 1, old),
            folder("~/app/target"),
            folder("~/app/target/debug"),
            file("~/app/target/debug/app", 2 * GIB, now - 3600),
            folder("~/app/target/release"),
            folder("~/app/target/release/deps"),
            file("~/app/target/release/deps/libapp.rlib", 3 * GIB, old),
        ]),
    );
    let _running = start_scanned(&trubbish);
    let (target, debug, release) = (
        trubbish.path("~/app/target"),
        trubbish.path("~/app/target/debug"),
        trubbish.path("~/app/target/release"),
    );
    let deps = format!("{release}/deps");

    let sent = trubbish.json(&[
        "chat-send",
        "--new",
        "--ai",
        "claude",
        "mcp trubbish scan_progress {}",
    ]);
    let chat = sent["chat_id"].as_str().unwrap().to_owned();
    ended(&trubbish, 1);
    let scan = answered(&trubbish, &chat, 0);
    assert_eq!(scan["scanning"], false, "{scan:#}");
    assert!(scan["hours_ago"].as_f64().unwrap() < 1.0, "{scan:#}");

    let free = agent_calls(&trubbish, &chat, 1, "free_space", json!({}));
    assert_eq!(free["free"], "54 GiB", "{free:#}");
    assert_eq!(free["free_bytes"], 54 * GIB);

    let listed = agent_calls(&trubbish, &chat, 2, "list_items", json!({}));
    let item = (listed["items"].as_array().unwrap().iter())
        .find(|item| item["id"] == target.as_str())
        .unwrap_or_else(|| panic!("{listed:#}"));
    assert!(
        item["verdict"].as_str().unwrap().starts_with(
            "Check first · written recently: written 1 h ago — something may still be building here"
        ),
        "{item:#}"
    );
    assert_eq!(item["may"], "propose");
    assert!(listed["scanned_hours_ago"].as_f64().unwrap() < 1.0);

    let tree = agent_calls(&trubbish, &chat, 3, "item_tree", json!({"item": target}));
    assert_eq!(tree["item"], target.as_str(), "{tree:#}");
    assert_eq!(tree["whole_only"], Value::Null);
    let at = |path: &str| -> Value {
        (tree["inside"].as_array().unwrap().iter())
            .find(|node| node["path"] == path)
            .cloned()
            .unwrap_or_else(|| panic!("{path} not listed: {tree:#}"))
    };
    let (in_debug, in_release, in_deps) = (at(&debug), at(&release), at(&deps));
    assert!(
        in_debug["verdict"]
            .as_str()
            .unwrap()
            .starts_with("Check first · written recently: written 1 h ago"),
        "{in_debug:#}"
    );
    assert_eq!(in_debug["may"], "propose");
    assert_eq!(
        (
            &in_release["verdict"],
            &in_release["may"],
            &in_release["frees"],
            &in_release["depth"]
        ),
        (
            &json!("Can be deleted"),
            &json!("clean"),
            &json!("3.0 GiB"),
            &json!(1)
        ),
        "{in_release:#}"
    );
    assert_eq!(
        (&in_deps["may"], &in_deps["depth"]),
        (&json!("clean"), &json!(2))
    );
    let file = at(&format!("{deps}/libapp.rlib"));
    assert_eq!((&file["kind"], file.get("may")), (&json!("file"), None));
    // Depth 1 lists only the item's own folders.
    let shallow = agent_calls(
        &trubbish,
        &chat,
        4,
        "item_tree",
        json!({"item": target, "depth": 1}),
    );
    assert_eq!(
        shallow["inside"].as_array().unwrap().len(),
        2,
        "{shallow:#}"
    );
    assert!(shallow["not_listed"].as_u64().unwrap() >= 2);

    let cleaned = agent_calls(
        &trubbish,
        &chat,
        5,
        "clean",
        json!({"items": [deps, release, debug]}),
    );
    assert_eq!(
        cleaned["removed"],
        json!([{"id": release, "frees": "3.0 GiB"}]),
        "{cleaned:#}"
    );
    let skipped = cleaned["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{cleaned:#}");
    assert_eq!(skipped[0]["id"], debug.as_str());
    assert!(
        skipped[0]["why"]
            .as_str()
            .unwrap()
            .contains("is Check first, written recently: written 1 h ago — something may still be building here; cleaning means the next build starts from scratch. Only a clean the user confirms takes it whole"),
        "{cleaned:#}"
    );
    // The fake disk's free space stays, so before and after are the same.
    assert_eq!(
        (&cleaned["free_space_before"], &cleaned["free_space_after"]),
        (&json!("54 GiB"), &json!("54 GiB"))
    );
    assert!(!Path::new(&release).exists());
    assert!(trubbish.home.join("app/target/debug/app").exists());
    assert!(trubbish.home.join("app/Cargo.toml").exists());
    let cleaning = &trubbish.json(&["clean-progress"])["cleaning"];
    assert_eq!(cleaning["by_agent"], true);
    assert_eq!(
        states(cleaning),
        [
            (release.clone(), "deleted".into()),
            (debug.clone(), "skipped".into())
        ]
    );
    // The skipped folder is sized as the scan's tree has it.
    assert_eq!(cleaning["items"][1]["private"], 2 * GIB);
}

/// Puts a stand-in `devin` in `<root>/bin` that answers `--version` as Devin does and lists one
/// family of models, and returns the `PATH` that finds it first.
fn devin_listing(trubbish: &Trubbish) -> String {
    let bin = trubbish.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let listed = json!({"families": [{"slug": "claude-opus-5.5", "family_label": "Claude Opus 5.5",
    "aliases": [], "variants": [
        {"model_uid": "claude-opus-5-5-medium", "label": "Claude Opus 5.5 Medium"},
        {"model_uid": "claude-opus-5-5-medium-fast", "label": "Claude Opus 5.5 Medium Fast",
         "max_context_tokens": 1_000_000},
    ]}]});
    std::fs::write(trubbish.root.join("models.json"), listed.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo '{}'; exit 0; }}\n\
         [ \"$*\" = 'models list --format json' ] || exit 2\n\
         cat '{}'\n",
        eevee::fake::version_line(eevee::registry::Cli::Devin),
        trubbish.root.join("models.json").display()
    );
    let path = bin.join("devin");
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:/usr/bin:/bin", bin.display())
}

#[test]
fn the_models_come_from_the_cli_and_a_choice_is_the_chats_and_the_next_chats() {
    let trubbish = Trubbish::new();
    let path = devin_listing(&trubbish);
    let json = |args: &[&str]| -> Value {
        let out = trubbish
            .command(args)
            .env("PATH", &path)
            .output_locked()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    // A fresh install starts a chat with Devin at its default model.
    assert_eq!(json(&["chat-read"])["next"], json!({"ai": "devin"}));

    let listed = json(&["chat-choices", "devin"]);
    assert_eq!(listed["ai"], "devin");
    assert_eq!(listed["stale"], false);
    let options = &listed["families"][0]["options"];
    assert_eq!(
        options[1],
        json!({"model": "claude-opus-5-5-medium-fast", "effort": "medium", "fast": true,
               "label": "Claude Opus 5.5 Medium Fast", "window": 1_000_000})
    );
    // Kept in Trubbish's cache, and read again with --refresh.
    assert!(
        trubbish
            .root
            .join("cache/trubbish/choices/devin.json")
            .is_file()
    );
    assert_eq!(
        json(&["chat-choices", "--refresh", "devin"])["families"],
        listed["families"]
    );
    // Claude Code lists no models; eevee's own list needs no CLI.
    assert!(
        !json(&["chat-choices", "claude"])["families"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        trubbish
            .refused(&["chat-choices", "gemini"])
            .contains("gemini")
    );

    // Before any chat, a choice is the next chat's; a model the list doesn't have is refused.
    let fast = json!({"ai": "devin", "model": "claude-opus-5-5-medium-fast"});
    assert_eq!(json(&["chat-choose", &fast.to_string()])["next"], fast);
    let unlisted = json!({"ai": "devin", "model": "gpt-0"}).to_string();
    assert!(
        trubbish
            .refused(&["chat-choose", &unlisted])
            .contains("gpt-0")
    );

    // A new chat runs it, and a choice for the chat changes its model from the next message.
    let sent = json(&["chat-send", "--new", "Hello"]);
    let id = sent["chat_id"].as_str().unwrap().to_owned();
    assert_eq!(
        (&sent["ai"], &sent["model"]),
        (&json!("devin"), &fast["model"])
    );
    let medium = json!({"ai": "devin", "model": "claude-opus-5-5-medium"}).to_string();
    let chosen = json(&["chat-choose", "--item", &id, &medium]);
    assert_eq!(chosen["model"], "claude-opus-5-5-medium");
    assert_eq!(chosen["next"]["model"], "claude-opus-5-5-medium");
    // A context budget is the chat's and the next chat's; one the AI doesn't take is refused.
    let budget =
        json!({"ai": "devin", "model": "claude-opus-5-5-medium", "context_budget": 300_000});
    let chosen = json(&["chat-choose", "--item", &id, &budget.to_string()]);
    assert_eq!(chosen["context_budget"], 300_000);
    assert_eq!(chosen["next"], budget);
    let tiny = json!({"ai": "devin", "context_budget": 1_000}).to_string();
    for args in [
        vec!["chat-choose", "--item", &id, &tiny],
        vec!["chat-choose", &tiny],
    ] {
        assert!(
            trubbish.refused(&args).contains("context_budget"),
            "{args:?}"
        );
    }
    // Another AI is a new chat's.
    let claude = json!({"ai": "claude", "model": "opus"}).to_string();
    assert!(
        trubbish
            .refused(&["chat-choose", "--item", &id, &claude])
            .contains("new chat")
    );

    // --new --ai starts a chat with that AI, model, and effort, which the next chat starts with.
    let codex = json(&[
        "chat-send",
        "--new",
        "--ai",
        "codex",
        "--effort",
        "high",
        "Hi",
    ]);
    assert_eq!(
        (&codex["ai"], &codex["effort"]),
        (&json!("codex"), &json!("high"))
    );
    assert_ne!(codex["chat_id"], json!(id));
    assert_eq!(codex["next"], json!({"ai": "codex", "effort": "high"}));
    assert!(
        trubbish
            .refused(&["chat-send", "--ai", "claude", "Hi"])
            .contains("--new")
    );
    let devin_effort = [
        "chat-send",
        "--new",
        "--ai",
        "devin",
        "--effort",
        "high",
        "Hi",
    ];
    assert!(trubbish.refused(&devin_effort).contains("effort"));
    let codex_budget = [
        "chat-send",
        "--new",
        "--ai",
        "codex",
        "--context-budget",
        "250000",
        "Hi",
    ];
    assert!(trubbish.refused(&codex_budget).contains("context_budget"));
}

/// The composer's chip switches `chat_level` through `chat-level`, which Prompting Time confirms:
/// `--print` changes nothing, `--expect` saves it keeping settings.toml's comments, and a
/// process the chat's agent started is refused, so the agent can't loosen how it runs.
#[test]
fn chat_level_is_confirmed_and_refused_to_the_agent() {
    let trubbish = Trubbish::new();
    let settings = trubbish.state.join("settings.toml");
    std::fs::create_dir_all(&trubbish.state).unwrap();
    std::fs::write(&settings, "# mine\nchat_level = \"auto\" # kept\n").unwrap();
    assert_eq!(trubbish.json(&["chat-read"])["level"], "auto");

    let fingerprint = |out: &str| {
        out.lines()
            .last()
            .unwrap()
            .strip_prefix("fingerprint: ")
            .unwrap()
            .to_owned()
    };
    let printed = trubbish.ok(&["chat-level", "ask", "--print"]);
    let shown = std::fs::read_to_string(printed.lines().next().unwrap()).unwrap();
    assert!(
        shown.starts_with("Make Trubbish's chat agent ask"),
        "{shown}"
    );
    assert_eq!(trubbish.json(&["chat-read"])["level"], "auto");
    trubbish.ok(&["chat-level", "ask", "--expect", &fingerprint(&printed)]);
    assert_eq!(trubbish.json(&["chat-read"])["level"], "ask");
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(
        text.starts_with("# mine\n") && text.contains("chat_level = \"ask\" # kept"),
        "{text}"
    );

    // Going to auto: the request says what auto lets the agent do; the agent can't confirm it.
    let printed = trubbish.ok(&["chat-level", "auto", "--print"]);
    let shown = std::fs::read_to_string(printed.lines().next().unwrap()).unwrap();
    assert!(shown.contains("without asking"), "{shown}");
    let refused = trubbish
        .command(&["chat-level", "auto", "--expect", &fingerprint(&printed)])
        .env("EEVEE_CHAT_AGENT", "0123456789abcdef0123456789abcdef")
        .output_locked()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("agent started this"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    // Nor can it save chat_level through save-settings.
    let saved = trubbish
        .command(&["save-settings", r#"{"chat_level": "auto"}"#])
        .env("EEVEE_CHAT_AGENT", "0123456789abcdef0123456789abcdef")
        .output_locked()
        .unwrap();
    assert!(!saved.status.success());
    assert_eq!(trubbish.json(&["chat-read"])["level"], "ask");
    // A fingerprint of another request is a change, which Prompting Time asks about again.
    let changed = trubbish.run(&["chat-level", "auto", "--expect", &"0".repeat(64)]);
    assert_eq!(changed.status.code(), Some(13));
    trubbish.ok(&["chat-level", "auto", "--expect", &fingerprint(&printed)]);
    assert_eq!(trubbish.json(&["chat-read"])["level"], "auto");
}

/// A level changed mid-chat applies from the chat's next message, on the chip's Auto
/// (`chat-level`, confirmed) and its Ask (`save-settings`) alike: the session, which stays open
/// between messages, opens again at the new level, resuming the conversation; a new chat starts at
/// `chat_level`.
#[test]
fn a_level_changed_mid_chat_runs_from_the_chats_next_message() {
    let (trubbish, _running) = scanned();
    std::fs::write(
        trubbish.state.join("settings.toml"),
        "chat_level = \"ask\"\n",
    )
    .unwrap();
    let sent = trubbish.json(&["chat-send", "--new", "--ai", "claude", "Hi"]);
    assert_eq!(sent["level"], "ask");
    let id = sent["chat_id"].as_str().unwrap().to_owned();
    ended(&trubbish, 1);

    let printed = trubbish.ok(&["chat-level", "auto", "--print"]);
    let shown = std::fs::read_to_string(printed.lines().next().unwrap()).unwrap();
    assert!(
        shown.contains("it applies from the chat's next message"),
        "{shown}"
    );
    let fingerprint = printed.lines().last().unwrap();
    let fingerprint = fingerprint.strip_prefix("fingerprint: ").unwrap();
    trubbish.ok(&["chat-level", "auto", "--expect", fingerprint]);
    assert_eq!(trubbish.json(&["chat-read"])["level"], "auto");
    trubbish.ok(&["chat-send", "Again"]);
    ended(&trubbish, 2);

    trubbish.ok(&["save-settings", r#"{"chat_level": "ask"}"#]);
    assert_eq!(trubbish.json(&["chat-read"])["level"], "ask");
    trubbish.ok(&["chat-send", "Once more"]);
    ended(&trubbish, 3);

    let argvs: Vec<Vec<String>> = (agent_log(&trubbish, &id).into_iter())
        .filter(|entry| entry["event"] == "started")
        .map(|entry| serde_json::from_value(entry["argv"].clone()).unwrap())
        .collect();
    let mode = |argv: &Vec<String>| {
        let at = argv.iter().position(|arg| arg == "--permission-mode");
        at.map(|at| argv[at + 1].clone())
    };
    let modes: Vec<_> = argvs.iter().map(mode).collect();
    assert_eq!(
        modes,
        [
            Some("default".into()),
            Some("auto".into()),
            Some("default".into())
        ],
        "{argvs:?}"
    );
    for argv in &argvs[1..] {
        assert!(
            argv.iter().any(|arg| arg.starts_with("--resume")),
            "{argv:?}"
        );
    }
}

/// The agent cleans only the old files of a folder a recent write holds back: `item_tree` and
/// `list_items` give what that frees and keeps, and the `clean` tool takes it as `{"id": …, "how":
/// "old_files"}`, deleting the 60-day-old file and keeping the one written an hour ago.
#[test]
fn the_agent_cleans_the_old_files_of_a_folder_a_recent_write_holds_back() {
    let trubbish = Trubbish::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let old = now - 60 * 86_400;
    let app = trubbish.home.join("app");
    let deps = app.join("target/debug/deps");
    std::fs::create_dir_all(deps.join("sub")).unwrap();
    std::fs::write(app.join("Cargo.toml"), "[package]\n").unwrap();
    for (name, mtime) in [("sub/old.rlib", old), ("new.rlib", now - 3600)] {
        let path = deps.join(name);
        std::fs::write(&path, "x").unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64);
        (std::fs::File::options().write(true).open(&path))
            .unwrap()
            .set_modified(at)
            .unwrap();
    }
    let file = |path: &str, bytes: u64, mtime: i64| json!({"path": path, "kind": "file", "private": bytes, "blocks": bytes, "mtime": mtime});
    let folder = |path: &str| json!({"path": path, "kind": "folder"});
    trubbish.disk(
        54 * GIB,
        json!([
            folder("~/app"),
            file("~/app/Cargo.toml", 1, old),
            folder("~/app/target"),
            folder("~/app/target/debug"),
            folder("~/app/target/debug/deps"),
            folder("~/app/target/debug/deps/sub"),
            file("~/app/target/debug/deps/sub/old.rlib", 3 * GIB, old),
            file("~/app/target/debug/deps/new.rlib", GIB, now - 3600),
        ]),
    );
    let _running = start_scanned(&trubbish);
    let target = trubbish.path("~/app/target");
    let in_deps = trubbish.path("~/app/target/debug/deps");
    let offer = json!({"frees": "3.0 GiB", "frees_bytes": 3 * GIB, "files": 1,
                       "keeps": "1.0 GiB", "written_within_hours": 24, "may": "clean"});

    let sent = trubbish.json(&[
        "chat-send",
        "--new",
        "--ai",
        "claude",
        "mcp trubbish list_items {}",
    ]);
    let chat = sent["chat_id"].as_str().unwrap().to_owned();
    ended(&trubbish, 1);
    let listed = answered(&trubbish, &chat, 0);
    let item = (listed["items"].as_array().unwrap().iter())
        .find(|item| item["id"] == target.as_str())
        .unwrap_or_else(|| panic!("{listed:#}"));
    assert_eq!(item["may"], "propose", "{item:#}");
    assert_eq!(item["old_files"], offer, "{item:#}");

    let tree = agent_calls(&trubbish, &chat, 1, "item_tree", json!({"item": target}));
    assert_eq!(tree["old_files"], offer, "{tree:#}");
    let node = (tree["inside"].as_array().unwrap().iter())
        .find(|node| node["path"] == in_deps.as_str())
        .unwrap_or_else(|| panic!("{tree:#}"));
    assert_eq!(node["may"], "propose", "{node:#}");
    assert_eq!(node["old_files"], offer, "{node:#}");

    let cleaned = agent_calls(
        &trubbish,
        &chat,
        2,
        "clean",
        json!({"items": [{"id": in_deps, "how": "old_files"}]}),
    );
    let id = format!("old-files:{in_deps}");
    assert_eq!(
        cleaned["removed"],
        json!([{"id": id, "frees": "3.0 GiB"}]),
        "{cleaned:#}"
    );
    assert!(!deps.join("sub").exists());
    assert!(deps.join("new.rlib").exists());
    assert_eq!(
        trubbish.json(&["clean-progress"])["cleaning"]["by_agent"],
        true
    );
}

/// `chat-list` pages the chats, newest activity first, each titled by its first message;
/// `chat-open` makes another chat the current one, which `chat-send` then goes to, keeping that
/// chat's own AI; `chat-read --item` reads one without opening it; an unknown ID is refused.
#[test]
fn past_chats_are_listed_newest_first_and_one_opened_takes_the_next_message() {
    let trubbish = Trubbish::new();
    let empty = trubbish.json(&["chat-list"]);
    assert_eq!(empty, json!({"chats": [], "next": null}));

    let first = trubbish.json(&[
        "chat-send",
        "--new",
        "--ai",
        "claude",
        "Why is the disk full?\nThanks",
    ]);
    let first = first["chat_id"].as_str().unwrap().to_owned();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let second = trubbish.json(&["chat-send", "--new", "--ai", "codex", "Clean my caches"]);
    let second = second["chat_id"].as_str().unwrap().to_owned();

    let listed = trubbish.json(&["chat-list"]);
    let ids = |list: &Value| -> Vec<String> {
        (list["chats"].as_array().unwrap().iter())
            .map(|chat| chat["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        ids(&listed),
        [second.as_str(), first.as_str()],
        "{listed:#}"
    );
    assert_eq!(listed["chats"][1]["title"], "Why is the disk full?");
    assert_eq!(listed["chats"][1]["ai"], "claude");
    assert_eq!(listed["chats"][0]["ai"], "codex");
    assert_eq!(listed["next"], Value::Null);

    // A page of one, then the next from its cursor; a query keeps the titles holding it.
    let page = trubbish.json(&["chat-list", "--limit", "1"]);
    assert_eq!(ids(&page), [second.as_str()]);
    let cursor = page["next"].as_str().unwrap();
    assert_eq!(
        ids(&trubbish.json(&["chat-list", "--before", cursor])),
        [first.as_str()]
    );
    assert_eq!(
        ids(&trubbish.json(&["chat-list", "--query", "DISK"])),
        [first.as_str()]
    );

    // Reading the first by its ID leaves the second current.
    assert_eq!(
        trubbish.json(&["chat-read", "--item", &first])["chat_id"],
        first.as_str()
    );
    assert_eq!(trubbish.json(&["chat-read"])["chat_id"], second.as_str());

    // Opening the first makes it current with its own AI, and the next message goes to it.
    let opened = trubbish.json(&["chat-open", &first]);
    assert_eq!(
        (&opened["chat_id"], &opened["ai"]),
        (&json!(first), &json!("claude"))
    );
    assert_eq!(opened["next"]["ai"], "codex");
    let sent = trubbish.json(&["chat-send", "And now?"]);
    assert_eq!(sent["chat_id"], first.as_str());
    let queued = |chat: &Value| chat["chat"]["queue"].to_string().contains("And now?");
    assert!(queued(&sent), "{sent:#}");
    let read = trubbish.json(&["chat-read", "--item", &second]);
    assert!(!queued(&read), "{read:#}");

    // An ID no chat has, or one that isn't an ID, is refused, and the current chat stays.
    let unknown = "0".repeat(32);
    assert!(
        trubbish
            .refused(&["chat-open", &unknown])
            .contains("no chat")
    );
    assert!(trubbish.refused(&["chat-open", "nope"]).contains("nope"));
    assert_eq!(trubbish.json(&["chat-read"])["chat_id"], first.as_str());
}

/// A long chat is read a window at a time: `chat-read --limit` gives the newest items, `--before`
/// the ones before a seq, each with its first seq, whether older or newer ones remain, and the
/// total; without them, every item. Every other chat action prints the newest 80.
#[test]
fn a_long_chat_is_read_a_window_at_a_time() {
    let trubbish = Trubbish::new();
    let sent = trubbish.json(&["chat-send", "--new", "--ai", "claude", "first"]);
    let id = sent["chat_id"].as_str().unwrap().to_owned();
    // 100 messages, as eevee-chat's file store keeps them, one line each, seq 0 to 99.
    let lines: String = (0..100)
        .map(|seq| format!("{}\n", json!({"kind": "user", "id": format!("u{seq}"), "text": format!("message {seq}"), "at": seq})))
        .collect();
    std::fs::write(
        trubbish.state.join(format!("chats/{id}/items.jsonl")),
        lines,
    )
    .unwrap();
    let texts = |chat: &Value| -> Vec<String> {
        (chat["chat"]["items"].as_array().unwrap().iter())
            .map(|item| item["text"].as_str().unwrap().to_owned())
            .collect()
    };
    let window = |chat: &Value| {
        let chat = &chat["chat"];
        (
            chat["first_seq"].clone(),
            chat["has_older"].clone(),
            chat["has_newer"].clone(),
            chat["total"].clone(),
        )
    };

    let newest = trubbish.json(&["chat-read", "--limit", "3"]);
    assert_eq!(texts(&newest), ["message 97", "message 98", "message 99"]);
    assert_eq!(
        window(&newest),
        (json!(97), json!(true), json!(false), json!(100))
    );
    let older = trubbish.json(&["chat-read", "--item", &id, "--before", "97", "--limit", "2"]);
    assert_eq!(texts(&older), ["message 95", "message 96"]);
    assert_eq!(
        window(&older),
        (json!(95), json!(true), json!(true), json!(100))
    );
    let after = trubbish.json(&["chat-read", "--after", "97"]);
    assert_eq!(texts(&after), ["message 98", "message 99"]);

    let whole = trubbish.json(&["chat-read"]);
    assert_eq!(texts(&whole).len(), 100);
    assert_eq!(
        window(&whole),
        (json!(0), json!(false), json!(false), json!(100))
    );

    // Stopping adds its own item to the chat; the answer still holds only the newest 80.
    let stopped = trubbish.json(&["chat-stop"]);
    let items = stopped["chat"]["items"].as_array().unwrap().len() as u64;
    let (first, has_older, has_newer, total) = window(&stopped);
    assert_eq!(items, 80);
    assert_eq!(first.as_u64().unwrap() + items, total.as_u64().unwrap());
    assert_eq!((has_older, has_newer), (json!(true), json!(false)));

    assert!(
        !trubbish
            .run(&["chat-read", "--before", "5", "--after", "1"])
            .status
            .success()
    );
    assert!(
        trubbish
            .refused(&["chat-read", "--limit", "0"])
            .contains("at least 1")
    );
}
