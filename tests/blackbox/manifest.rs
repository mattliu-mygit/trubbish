//! `prompting-time-plugin.json`: it fits Prompting Time's manifest schema, each action has a time
//! limit, and each command it names runs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::Value;

use crate::common::*;

const MANIFEST: &str = include_str!("../../prompting-time-plugin.json");

fn manifest() -> Value {
    serde_json::from_str(MANIFEST).unwrap()
}

fn actions() -> Vec<Value> {
    manifest()["actions"].as_array().unwrap().clone()
}

#[test]
fn the_manifest_fits_prompting_times_schema() {
    let errors = schema_errors(prompting_time_plugin::schemas::MANIFEST, &manifest());
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn each_action_declares_a_time_limit_and_only_clean_memory_stop_put_back_chat_level_and_chat_answer_ask_to_confirm()
 {
    for action in actions() {
        assert!(
            action["timeout_seconds"].is_u64(),
            "{} declares timeout_seconds",
            action["name"]
        );
        // Clean is the one action that deletes, memory-stop the one that signals a process,
        // put-back moves a held item back over the path it was at, chat-level can let the agent
        // run commands without asking, and chat-answer lets the agent run what it asked to, so
        // they are the ones Prompting Time confirms.
        assert_eq!(
            action["confirm"],
            [
                "clean",
                "memory-stop",
                "put-back",
                "chat-level",
                "chat-answer"
            ]
            .contains(&action["name"].as_str().unwrap()),
            "{}",
            action["name"]
        );
    }
}

#[test]
fn the_start_command_and_each_action_run_bin_trubbish_with_a_subcommand_it_has() {
    let manifest = manifest();
    assert_eq!(
        manifest["start"],
        serde_json::json!(["bin/trubbish", "run"])
    );
    let trubbish = Trubbish::new();
    let commands = std::iter::once(manifest["start"].clone()).chain(
        actions()
            .into_iter()
            .map(|action| action["command"].clone()),
    );
    for command in commands {
        let words: Vec<&str> = command
            .as_array()
            .unwrap()
            .iter()
            .map(|word| word.as_str().unwrap())
            .collect();
        assert_eq!(words[0], "bin/trubbish", "{command}");
        let mut args = words[1..].to_vec();
        args.push("--help");
        trubbish.ok(&args);
    }
}

#[test]
fn the_files_the_manifest_names_are_there() {
    let manifest = manifest();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let start = fs::metadata(folder.join("bin/trubbish")).unwrap();
    assert!(
        start.permissions().mode() & 0o111 != 0,
        "bin/trubbish is executable"
    );
    // The page is built into page/dist, which git ignores, as libexec/trubbish is: `npm ci && npm
    // run build` in page/ makes it from page/index.html.
    assert_eq!(manifest["page"]["entry"], "page/dist/index.html");
    assert!(folder.join("page/index.html").is_file());
    assert!(folder.join("page/package.json").is_file());
    let settings = fs::read_to_string(folder.join(manifest["settings"].as_str().unwrap())).unwrap();
    assert!(
        serde_json::from_str::<Value>(&settings)
            .unwrap()
            .is_object()
    );
}

/// The status groups: `low-disk`, and `memory`, which holds the memory pressure warning or the
/// busy CPU one, whichever `status` shows.
#[test]
fn the_status_groups_are_low_disk_and_memory_and_cpu() {
    let groups: Vec<(String, String)> = (manifest()["status"]["groups"].as_array().unwrap())
        .iter()
        .map(|group| {
            (
                group["id"].as_str().unwrap().to_string(),
                group["title"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("low-disk".to_string(), "Disk almost full".to_string()),
            ("memory".to_string(), "Memory and CPU".to_string()),
        ]
    );
}
