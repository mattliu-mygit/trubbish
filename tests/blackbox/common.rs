//! A throwaway Trubbish: a temporary folder for `XDG_STATE_HOME` and `HOME`, so no test reads or
//! writes the real state folder, and a fake disk (`TRUBBISH_TEST_DISK`, which a debug build
//! reads), so no test walks a real folder. The fake disk's home is `<root>/home` and its temporary
//! folder the real one's path, `/private/tmp` on macOS, which only the fixture holds.
//!
//! `<root>` is in cargo's `target/tmp`, never the system's temporary folder: on Linux that is
//! `/tmp`, and a home inside it is one the scan leaves out (`scan::roots`), so the fake disk's home
//! would never be scanned.

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use eevee_os::spawn::Spawn;
use prompting_time_plugin::confirm::TEST_CONFIRM_VAR;
use serde_json::{Value, json};

use crate::fake_helper::FakeHelper;

pub const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;

#[cfg(target_os = "macos")]
pub const TEMPORARY: &str = "/private/tmp";
#[cfg(not(target_os = "macos"))]
pub const TEMPORARY: &str = "/tmp";

pub struct Trubbish {
    /// Kept so the folder is deleted when the test drops the Trubbish.
    _folder: tempfile::TempDir,
    pub root: PathBuf,
    /// `<root>/trubbish`, the state folder.
    pub state: PathBuf,
    /// `<root>/home`, the home folder, which exists only in the fake disk.
    pub home: PathBuf,
    /// Prompting Time's storage helper, which `on_helper` gives Trubbish.
    pub helper: Option<FakeHelper>,
}

impl Trubbish {
    /// A Trubbish whose disk holds only the home folder and the temporary folder, empty, with
    /// 400 GiB free of 1000.
    pub fn new() -> Trubbish {
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        assert!(
            !root.starts_with(TEMPORARY) && !root.starts_with("/tmp"),
            "the fake home {} is in the temporary folder, which a scan leaves out",
            root.display()
        );
        let trubbish = Trubbish {
            _folder: folder,
            state: root.join("trubbish"),
            home: root.join("home"),
            root,
            helper: None,
        };
        trubbish.disk(400 * GIB, json!([]));
        trubbish.processes(json!({}));
        trubbish
    }

    /// Makes the machine's memory and processes, as `TRUBBISH_TEST_PROCESSES` gives them to a
    /// debug build (`memory/machine.rs`), `reading`, whose paths start with `~/` for the home
    /// folder.
    pub fn processes(&self, reading: Value) {
        let home = self.home.display().to_string();
        let text = reading.to_string().replace("\"~/", &format!("\"{home}/"));
        fs::write(self.root.join("processes.json"), text).unwrap();
    }

    /// A Trubbish on Prompting Time's storage helper, a stand-in that answers from the fake disk
    /// beneath the home and temporary folders, rather than `/data` and `/tmp`; the fake disk still
    /// says what Trubbish's own user reads (git, Docker, the programs running, free space).
    pub fn on_helper() -> Trubbish {
        let mut trubbish = Trubbish::new();
        trubbish.helper = Some(FakeHelper::start(
            trubbish.root.join("helper.sock"),
            trubbish.root.join("disk.json"),
            vec![trubbish.home.clone(), PathBuf::from(TEMPORARY)],
            trubbish.root.join("held"),
        ));
        trubbish
    }

    /// Notes, as Prompting Time does once Matt confirms its dialog, that he confirmed `text`.
    pub fn prompting_time_confirms(&self, text: &str, fingerprint: &str) {
        if let Some(helper) = &self.helper {
            helper.confirm(fingerprint, text);
        }
    }

    /// Makes the fake disk `free` bytes free of 1000 GiB, holding the home folder, the temporary
    /// folder, and `entries` (as `Fake` reads them), whose paths start with `~/` for the home folder.
    pub fn disk(&self, free: u64, entries: Value) {
        self.machine(free, entries, json!({}));
    }

    /// `disk`, plus what the in-use checks read, as `Fake` reads them: `processes`, `git`, and
    /// `docker` in `machine`, whose paths start with `~/` for the home folder too.
    pub fn machine(&self, free: u64, entries: Value, machine: Value) {
        let home = self.home.display().to_string();
        let mut all = vec![
            json!({"path": home, "kind": "folder"}),
            json!({"path": TEMPORARY, "kind": "folder"}),
        ];
        for mut entry in entries.as_array().unwrap().iter().cloned() {
            let path = entry["path"].as_str().unwrap();
            if let Some(rest) = path.strip_prefix("~/") {
                entry["path"] = format!("{home}/{rest}").into();
            }
            all.push(entry);
        }
        let mut disk = json!({"space": {"total": 1000 * GIB, "free": free}, "entries": all});
        for (key, value) in machine.as_object().unwrap() {
            disk[key] = value.clone();
        }
        let text = disk.to_string().replace("\"~/", &format!("\"{home}/"));
        fs::write(self.root.join("disk.json"), text).unwrap();
    }

    /// `path` with a leading `~/` in the home folder.
    pub fn path(&self, path: &str) -> String {
        match path.strip_prefix("~/") {
            Some(rest) => format!("{}/{rest}", self.home.display()),
            None => path.to_owned(),
        }
    }

    /// Writes `text` as the shared keep file other agents append to.
    pub fn shared_keep(&self, text: &str) {
        let file = self.root.join("config/trubbish/keep");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// Starts `trubbish run`, asks it to scan (it doesn't as it starts), waits for the scan to
    /// end, its history line written, stops it, and returns `view`'s scan.
    pub fn scan_once(&self) -> Value {
        let running = self.start();
        self.ok(&["scan-now"]);
        wait_for("the first scan", || !self.scans().is_empty());
        // `scanning` goes once the scan file and its history line are written.
        wait_for("the scan to end", || !self.state.join("scanning").exists());
        drop(running);
        self.json(&["view"])["scan"].clone()
    }

    /// The scan's item `id` (`~/` for the home folder), failing the test when it has none.
    pub fn item(scan: &Value, id: &str) -> Value {
        scan["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == id)
            .unwrap_or_else(|| panic!("no item {id} in {:#}", scan["items"]))
            .clone()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_trubbish"));
        command
            .args(args)
            .env("XDG_STATE_HOME", &self.root)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("TRUBBISH_TEST_DISK", self.root.join("disk.json"))
            .env("TRUBBISH_TEST_PROCESSES", self.root.join("processes.json"))
            .env_remove("EEVEE_CHAT_AGENT")
            // Lets a confirmed action's `--expect` run with the test as its parent, where Prompting
            // Time would be; a test of the refusal from a shell removes it.
            .env(TEST_CONFIRM_VAR, "1")
            // A clean's tools are found on PATH, in the home folder, and here, never the machine's.
            .env("TRUBBISH_TEST_PROGRAMS", self.root.join("programs"))
            .env_remove("PROMPTING_TIME_PROGRESS")
            // The Linux Trash is then in the home folder (`disk::trash_folder`).
            .env_remove("XDG_DATA_HOME")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null());
        match &self.helper {
            Some(helper) => {
                let roots =
                    std::env::join_paths([self.home.as_path(), TEMPORARY.as_ref()]).unwrap();
                command
                    .env("PROMPTING_TIME_STORAGE_HELPER", &helper.socket)
                    .env("TRUBBISH_TEST_HELPER_ROOTS", roots);
            }
            None => {
                command.env_remove("PROMPTING_TIME_STORAGE_HELPER");
            }
        }
        command
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output_locked().unwrap()
    }

    /// Runs `args` and returns stdout, failing the test unless it exits 0.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Runs `args` and returns stderr, failing the test unless it fails.
    pub fn refused(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} ran");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    pub fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }

    /// `status`, failing the test unless it fits Prompting Time's status format 2.
    pub fn checked_status(&self) -> Value {
        let status = self.json(&["status"]);
        let errors = schema_errors(prompting_time_plugin::schemas::STATUS_V2, &status);
        assert!(errors.is_empty(), "{status}: {errors:#?}");
        status
    }

    /// Starts `trubbish run`, its output in `<root>/run.log`, and waits until it holds the run lock.
    pub fn start(&self) -> Running {
        self.start_with(&[])
    }

    /// `start`, with these variables set too.
    pub fn start_with(&self, env: &[(&str, &std::path::Path)]) -> Running {
        let log = fs::File::create(self.root.join("run.log")).unwrap();
        let child = self
            .command(&["run"])
            .envs(env.iter().copied())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn_locked()
            .unwrap();
        let pid = child.id();
        let running = Running { child };
        wait_for("trubbish run to take the run lock", || {
            self.lock_pid() == Some(pid)
        });
        running
    }

    pub fn lock_pid(&self) -> Option<u32> {
        fs::read_to_string(self.state.join("run.lock/pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.root.join("run.log")).unwrap_or_default()
    }

    /// The scan files, oldest first.
    pub fn scans(&self) -> Vec<PathBuf> {
        let mut scans: Vec<PathBuf> = fs::read_dir(self.state.join("scans"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .collect();
        scans.sort();
        scans
    }
}

pub struct Running {
    pub child: Child,
}

impl Running {
    pub fn signal(&self, signal: i32) {
        // SAFETY: kill sends a signal to the child this test started.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    /// Waits up to `limit` for the process to end, and returns how long it took.
    pub fn wait_ended(&mut self, limit: Duration) -> Duration {
        let started = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(
                started.elapsed() < limit,
                "trubbish run still runs after {limit:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        started.elapsed()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Waits up to 10 seconds for `done`, failing the test with `what` after that.
pub fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn schema_errors(schema: &str, instance: &Value) -> Vec<String> {
    let schema: Value = serde_json::from_str(schema).unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .iter_errors(instance)
        .map(|error| format!("{error} at {}", error.instance_path()))
        .collect()
}
