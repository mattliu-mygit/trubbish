//! The chat end to end, through the binary: `trubbish run` runs eevee-chat's host, and the agents
//! are eevee's stand-ins on its `PATH`, copied from rust-eevee's `crates/eevee/tests/fixtures` at
//! the rev Trubbish pins into `tests/fixtures/eevee` (`claude-session` as `claude`, `acp-agent`
//! as `devin`, `codex-app-server` as `codex`), each logging what it saw to `agent-log.jsonl` in
//! the chat's folder. A message `mcp trubbish <tool> <input>` has the stand-in call that tool of
//! `trubbish mcp`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::*;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/eevee");

/// The `python3` on this process's `PATH`, which runs the stand-ins.
fn python() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|folder| folder.join("python3"))
        .find(|candidate| candidate.is_file())
        .expect("python3 on PATH")
}

/// Writes the stand-ins into `<root>/bin` and returns the `PATH` that finds them first.
fn stand_ins(trubbish: &Trubbish) -> PathBuf {
    let bin = trubbish.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, fixture, version) in [
        ("claude", "claude-session", "2.1.314 (Claude Code)"),
        ("devin", "acp-agent", "devin 3000.11.234 (0a1b2c3)"),
        ("codex", "codex-app-server", "codex-cli 0.162.1"),
    ] {
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && echo '{version}' && exit 0\n\
             exec '{}' '{FIXTURES}/{fixture}' \"$@\"\n",
            python().display()
        );
        let path = bin.join(name);
        std::fs::write(&path, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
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
    let path = stand_ins(&trubbish);
    let running = trubbish.start_with(&[("PATH", Path::new(&path))]);
    wait_for("the first scan", || !trubbish.scans().is_empty());
    wait_for("the scan to end", || {
        !trubbish.state.join("scanning").exists()
    });
    (trubbish, running)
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
fn the_agent_calls_explain_without_asking_and_no_tool_deletes() {
    let (trubbish, _running) = scanned();
    assert_eq!(trubbish.json(&["chat-read"])["chat"], Value::Null);
    let target = trubbish.path("~/repos/idle/target");
    let message = format!("mcp trubbish explain {}", json!({"item": target}));
    let sent = trubbish.json(&["chat-send", &message]);
    assert_eq!(sent["ai"], "Claude Code");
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
            "list_items",
            "explain",
            "filter_view",
            "history",
            "keep",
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
    let refused = trubbish
        .command(&[
            "chat-answer",
            "--request",
            "r",
            "--option",
            "allow",
            "--expect",
            "0",
        ])
        .env("EEVEE_CHAT_AGENT", &id)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("agent started this"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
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
    let first = trubbish.json(&["chat-send", &format!("mcp trubbish propose {proposal}")]);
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
