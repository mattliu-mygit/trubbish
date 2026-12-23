//! The chat end to end, through the binary: `trubbish run` runs eevee-chat's host, and the agents
//! are eevee's stand-ins (`eevee::fake`) on its `PATH` under each CLI's name, each logging what it
//! saw to `agent-log.jsonl` in the chat's folder. A message `mcp trubbish <tool> <input>` has the
//! stand-in call that tool of `trubbish mcp`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
    let path = stand_ins(&trubbish);
    let running = trubbish.start_with(&[("PATH", Path::new(&path))]);
    trubbish.ok(&["scan-now"]);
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
    // The chat's model and effort reach the CLI.
    assert!(
        (started["argv"].as_array().unwrap()).contains(&json!("--model=opus")),
        "{}",
        started["argv"]
    );
    assert_eq!(started["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "high");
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

/// Puts a stand-in `devin` in `<root>/bin` that answers `--version` as Devin does and lists one
/// family of models, and returns the `PATH` that finds it first.
fn devin_listing(trubbish: &Trubbish) -> String {
    let bin = trubbish.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let listed = json!({"families": [{"slug": "claude-opus-5.5", "family_label": "Claude Opus 5.5",
    "aliases": [], "variants": [
        {"model_uid": "claude-opus-5-5-medium", "label": "Claude Opus 5.5 Medium"},
        {"model_uid": "claude-opus-5-5-medium-fast", "label": "Claude Opus 5.5 Medium Fast"},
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
        let out = trubbish.command(args).env("PATH", &path).output().unwrap();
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
               "label": "Claude Opus 5.5 Medium Fast"})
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
}
