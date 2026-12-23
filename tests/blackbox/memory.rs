//! Memory: `trubbish run` samples a fixture's processes (`TRUBBISH_TEST_PROCESSES`), `memory`
//! prints them by group, `memory-stop` stops what Matt confirmed, and the agent's `memory_stop`
//! stops only leftovers.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

use serde_json::{Value, json};

use crate::common::*;

/// A process of the user's in the fixture.
fn proc(pid: u32, ppid: u32, args: &[&str], cwd: &str, footprint: u64) -> Value {
    json!({"pid": pid, "ppid": ppid, "start": 1_798_040_000, "name": args[0].rsplit('/').next(),
           "exe": args[0], "args": args, "cwd": cwd, "footprint": footprint})
}

fn reading(processes: Vec<Value>) -> Value {
    json!({"pressure": "warning", "total": 48 * GIB, "used": 40 * GIB, "compressed": 3 * GIB,
           "swap_used": 9 * GIB, "swap_total": 10 * GIB, "processes": processes,
           "bundle_ids": {"/Applications/Example Browser.app": "com.example.browser"}})
}

const BROWSER: &str = "/Applications/Example Browser.app/Contents/MacOS/Example Browser";
const HELPER: &str =
    "/Applications/Example Browser.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper";

/// Starts `trubbish run` and waits for its first memory reading.
fn sampled(trubbish: &Trubbish) -> Running {
    let running = trubbish.start();
    wait_for("the first memory reading", || {
        trubbish.state.join("memory/now.json").exists()
    });
    running
}

fn group<'a>(memory: &'a Value, label: &str) -> &'a Value {
    memory["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["label"] == label)
        .unwrap_or_else(|| panic!("no {label} in {memory:#}"))
}

#[test]
fn memory_prints_each_group_with_its_verdict_and_the_day_so_far() {
    let trubbish = Trubbish::new();
    trubbish.processes(reading(vec![
        proc(9_000_010, 1, &[BROWSER], "/", 2 * GIB),
        proc(9_000_011, 9_000_010, &[HELPER, "--type=renderer"], "/", GIB),
        proc(
            9_000_050,
            1,
            &["~/.cargo/bin/cargo", "test"],
            "~/repos/app",
            5 * GIB,
        ),
        proc(
            9_000_051,
            9_000_050,
            &["~/repos/app/target/debug/deps/app-1a2b"],
            "~/repos/app",
            GIB,
        ),
        json!({"pid": 9_000_005, "ppid": 1, "mine": false, "name": "kernel_task"}),
    ]));
    let _running = sampled(&trubbish);
    let memory = trubbish.json(&["memory"]);
    assert_eq!(memory["format"], 1);
    assert_eq!(memory["pressure"], "warning");
    assert_eq!(memory["swap_used"], 9 * GIB);
    assert_eq!(memory["stopping"], Value::Null);
    assert!(!memory["history"].as_array().unwrap().is_empty());
    assert_eq!(
        memory["history"][0]["top"]["label"],
        "cargo test in ~/repos/app"
    );

    let build = group(&memory, "cargo test");
    assert_eq!(build["id"], "build:9000050:1798040000");
    assert_eq!(build["kind"], "build");
    assert_eq!(build["where"], "~/repos/app");
    assert_eq!(build["footprint"], 6 * GIB);
    assert_eq!(build["processes"].as_array().unwrap().len(), 2);
    assert_eq!(build["how"], "stop");
    // Its terminal is gone, but it hasn't been idle 10 minutes yet.
    assert_eq!(build["verdict"]["is"], "check_first");
    assert!(
        build["verdict"]["reasons"][0]
            .as_str()
            .unwrap()
            .ends_with("its terminal is gone"),
        "{build}"
    );

    let browser = group(&memory, "Example Browser");
    assert_eq!(browser["kind"], "app");
    assert_eq!(browser["footprint"], 3 * GIB);
    assert_eq!(browser["how"], "quit");
    assert_eq!(browser["verdict"]["is"], "check_first");
    let system = group(&memory, "macOS and other users");
    assert_eq!(system["id"], "system");
    assert_eq!(system["verdict"]["is"], "never");

    // Warning only just began: no warning in Needs you yet.
    let status = trubbish.checked_status();
    assert!(
        !status["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["group"] == "memory"),
        "{status}"
    );
}

/// Starts a `sleep` that outlives the shell that started it, so launchd or init reaps it once it
/// is signalled, and returns its process ID.
fn left_behind_sleep() -> u32 {
    let out = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 600 >/dev/null 2>&1 & echo $!"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn runs(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[test]
fn memory_stop_stops_what_matt_confirmed_refuses_the_agent_and_skips_a_reused_process_id() {
    let trubbish = Trubbish::new();
    let (first, second) = (left_behind_sleep(), left_behind_sleep());
    let sleeping = |second_start: i64| {
        let mut second = proc(second, 1, &["/bin/sleep", "600"], "~/repos/lib", GIB);
        second["start"] = second_start.into();
        reading(vec![
            proc(first, 1, &["/bin/sleep", "600"], "~/repos/app", 2 * GIB),
            second,
        ])
    };
    trubbish.processes(sleeping(1_798_040_000));
    let _running = sampled(&trubbish);
    let ids = [
        format!("other:{first}:1798040000"),
        format!("other:{second}:1798040000"),
    ];

    let printed = trubbish.ok(&["memory-stop", &ids[0], &ids[1], "--print"]);
    let mut lines = printed.lines();
    let text = fs::read_to_string(lines.next().unwrap()).unwrap();
    let fingerprint = lines.next().unwrap().strip_prefix("fingerprint: ").unwrap();
    assert!(
        text.starts_with("Stop 2 groups, 3.0 GiB of memory by Trubbish's reading at "),
        "{text}"
    );
    assert!(
        text.contains("- Stop sleep in ~/repos/app (2.0 GiB): Check first, idle "),
        "{text}"
    );
    assert!(
        text.contains(&format!("  ID {}: process {first}, started ", ids[0])),
        "{text}"
    );
    assert!(text.contains("then SIGKILL after 10 s"), "{text}");

    // The chat's agent can't confirm it.
    let refused = trubbish
        .command(&["memory-stop", &ids[0], &ids[1], "--expect", fingerprint])
        .env("EEVEE_CHAT_AGENT", "0123456789abcdef0123456789abcdef")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("agent"));
    assert!(runs(first) && runs(second));

    // The second's process ID now names a process started later: never signalled.
    trubbish.processes(sleeping(1_798_049_999));
    let out = trubbish.ok(&["memory-stop", &ids[0], &ids[1], "--expect", fingerprint]);
    assert!(out.starts_with("Stopped 1 of 2, freeing 2.0 GiB."), "{out}");
    wait_for("the first sleep to end", || !runs(first));
    assert!(runs(second), "the reused process ID was signalled");
    // SAFETY: the test's own sleep.
    unsafe { libc::kill(second as i32, libc::SIGKILL) };

    let stopping = &trubbish.json(&["memory"])["stopping"];
    assert_eq!(stopping["by_agent"], false);
    assert_eq!(stopping["freed"], 2 * GIB);
    assert_eq!(stopping["items"][0]["state"], "stopped");
    assert_eq!(stopping["items"][1]["state"], "skipped");
    assert_eq!(
        stopping["items"][1]["says"],
        "it ended, or its process ID is now another program's"
    );
    // The same fingerprint again: the request was used.
    let again = trubbish.run(&["memory-stop", &ids[0], &ids[1], "--expect", fingerprint]);
    assert_eq!(again.status.code(), Some(13));
}

#[test]
fn the_agents_memory_stop_refuses_what_is_check_first_and_says_to_propose_it() {
    let trubbish = Trubbish::new();
    trubbish.processes(reading(vec![
        proc(9_000_010, 1, &[BROWSER], "/", 2 * GIB),
        proc(
            9_000_050,
            9_000_010,
            &["~/.cargo/bin/cargo", "build"],
            "~/repos/app",
            GIB,
        ),
    ]));
    let _running = sampled(&trubbish);
    let mut mcp = std::process::Command::new(env!("CARGO_BIN_EXE_trubbish"))
        .args(["mcp", "--state-home"])
        .arg(&trubbish.root)
        .arg("--home")
        .arg(&trubbish.home)
        .arg("--config-home")
        .arg(trubbish.root.join("config"))
        .arg("--env")
        .arg(format!(
            "TRUBBISH_TEST_PROCESSES={}",
            trubbish.root.join("processes.json").display()
        ))
        .env("EEVEE_CHAT_ID", "0123456789abcdef0123456789abcdef")
        .env_remove("TRUBBISH_TEST_PROCESSES")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = mcp.stdin.take().unwrap();
    let mut output = BufReader::new(mcp.stdout.take().unwrap());
    let mut call = |id: u32, name: &str, arguments: Value| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                             "params": {"name": name, "arguments": arguments}});
        writeln!(input, "{request}").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"))
    };

    let listed = call(1, "memory_list", json!({}));
    assert_eq!(listed["pressure"], "warning");
    let browser = listed["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["group"] == "Example Browser")
        .unwrap()
        .clone();
    assert_eq!(browser["may"], "propose");

    let stopped = call(2, "memory_stop", json!({"groups": [browser["id"]]}));
    assert_eq!(stopped["stopped"], Value::Null, "{stopped}");
    let why = stopped["skipped"][0]["why"].as_str().unwrap();
    assert!(why.starts_with("Check first: an app"), "{why}");
    assert!(why.contains("memory:["), "{why}");
    drop(input);
    mcp.wait().unwrap();
    // Nothing was stopped, so no stop shows.
    assert_eq!(trubbish.json(&["memory"])["stopping"], Value::Null);
}
