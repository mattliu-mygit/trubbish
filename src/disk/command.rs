//! Runs another program, such as `git` or `docker`, for what it prints, and stops it after a time
//! limit so a stuck one can't hold up a scan or a clean. eevee-os's runner does it
//! (`eevee_os::process::run_with`): the program starts under the spawn lock in a process group of
//! its own, which is stopped with what it started once it exits or runs past its limit. Its output
//! comes through pipes (`Capture::Pipes`), not the runner's default temporary files, because the
//! remover runs these programs too, inside a sandbox that may write only in the confirmed items,
//! so it can't make a temporary file; and the runner returns once the program exits, without
//! waiting for the pipes' end, so something it left running that holds them can't hold up Trubbish.

use std::process::Command;
use std::time::Duration;

use eevee_os::process::{self, Capture, Limits, RunError};

use crate::Result;

/// How much of each output Trubbish keeps: all of it, as it always has. What these programs print
/// has no bound by design, such as `git ls-files` naming every untracked or ignored file of a
/// checkout, which the remover archives before it removes a worktree, so a cut list would leave
/// files out of the archive; and `docker system df -v`, which grows with every image and volume.
/// The time limit bounds how long a program may go on printing.
const MOST: usize = usize::MAX;

/// What `command` prints on stdout when it exits 0, as text. Fails with its stderr when it exits
/// otherwise, and stops it, with what it started, after `limit`.
pub fn stdout(command: Command, limit: Duration) -> Result<String> {
    stdout_bytes(command, limit).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// `stdout`, as the bytes printed, for names that may not be UTF-8.
pub fn stdout_bytes(mut command: Command, limit: Duration) -> Result<Vec<u8>> {
    let program = command.get_program().to_string_lossy().into_owned();
    let limits = Limits {
        limit: Some(limit),
        stop: None,
    };
    let ran =
        process::run_with(&mut command, None, MOST, limits, Capture::Pipes).map_err(|error| {
            match error {
                RunError::TimedOut => format!("{program} ran longer than {} s", limit.as_secs()),
                RunError::Spawn(error) => format!("can't run {program}: {error}"),
                RunError::Output(error) => format!("can't read {program}'s output: {error}"),
                RunError::Stopped => format!("{program} was stopped"),
            }
        })?;
    if ran.status.success() {
        Ok(ran.stdout)
    } else {
        let err = String::from_utf8_lossy(&ran.stderr);
        Err(format!("{program} failed ({}): {}", ran.status, err.trim()))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use super::*;

    #[test]
    fn it_returns_stdout_and_refuses_a_failure_or_a_program_past_its_limit() {
        let mut echo = Command::new("/bin/sh");
        echo.args(["-c", "echo hi; echo there >&2"]);
        assert_eq!(stdout(echo, Duration::from_secs(5)).unwrap(), "hi\n");

        let mut fail = Command::new("/bin/sh");
        fail.args(["-c", "echo no >&2; exit 3"]);
        let error = stdout(fail, Duration::from_secs(5)).unwrap_err();
        assert!(error.contains("no"), "{error}");

        let mut slow = Command::new("/bin/sleep");
        slow.arg("5");
        let started = Instant::now();
        let error = stdout(slow, Duration::from_millis(100)).unwrap_err();
        assert!(error.contains("longer than"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// What a program left running that holds its stdout never holds up Trubbish, and what is in
    /// the program's tree when it stops goes with it: its own group once it exits, and at its limit
    /// a group it started too, found in the process table while the program still runs. A
    /// grandchild in a group of its own when the program exits has left the tree by then, so it
    /// outlives the program, as eevee-os's runner says; Trubbish doesn't wait for it.
    #[test]
    fn a_grandchild_holding_stdout_doesnt_hold_it_up() {
        let folder = tempfile::tempdir().unwrap();
        for (left, case) in left_running(folder.path()) {
            match case {
                Left::InGroup | Left::AtLimit => assert!(gone(left), "{case:?}: {left} still runs"),
                Left::AfterExit => {
                    unsafe { libc::kill(left, libc::SIGKILL) };
                }
            }
        }
    }

    /// Where the grandchild [`left_running`] returns was when the program stopped.
    #[derive(Debug)]
    enum Left {
        /// In the program's own group, as the program exited.
        InGroup,
        /// In a group of its own, as the program exited.
        AfterExit,
        /// In a group of its own, as the program ran past its limit.
        AtLimit,
    }

    /// Each way a program can leave a grandchild holding its stdout, run here, asserting that each
    /// returns promptly with the right answer; returns each grandchild's pid and case.
    fn left_running(folder: &Path) -> Vec<(i32, Left)> {
        let sh = |script: String| {
            let mut sh = Command::new("/bin/sh");
            sh.args(["-c", &script]);
            sh
        };
        let pid = |name: &str| -> i32 {
            std::fs::read_to_string(folder.join(name))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        };
        // A grandchild in a group of its own, holding stdout for 30 s.
        let own_group = |file: &str| {
            format!(
                "perl -e 'setpgrp(0, 0); sleep 30' & echo $! > {}",
                folder.join(file).display()
            )
        };
        let mut left = Vec::new();

        // In the program's group, the program exits.
        let started = Instant::now();
        let script = format!(
            "sleep 30 & echo $! > {}; echo out",
            folder.join("a").display()
        );
        assert_eq!(
            stdout(sh(script), Duration::from_secs(30)).unwrap(),
            "out\n"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        left.push((pid("a"), Left::InGroup));

        // In a group of its own, the program exits.
        let started = Instant::now();
        let script = format!("{}; echo out", own_group("b"));
        assert_eq!(
            stdout(sh(script), Duration::from_secs(30)).unwrap(),
            "out\n"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        left.push((pid("b"), Left::AfterExit));

        // In a group of its own, the program runs past its limit.
        let started = Instant::now();
        let script = format!("{}; echo out; wait", own_group("c"));
        let error = stdout(sh(script), Duration::from_millis(300)).unwrap_err();
        assert!(error.contains("longer than"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        left.push((pid("c"), Left::AtLimit));
        left
    }

    /// Whether `pid` ends, or is a zombie, within 5 s.
    fn gone(pid: i32) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if unsafe { libc::kill(pid, 0) } != 0 || zombie(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[cfg(target_os = "linux")]
    fn zombie(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rfind(')')
                .is_some_and(|end| stat[end + 1..].trim_start().starts_with('Z'))
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn zombie(_pid: i32) -> bool {
        false
    }

    /// In the remover's Seatbelt sandbox, which may write only in the confirmed item, the runner
    /// works with no temporary file (`$TMPDIR` doesn't exist) and returns promptly whatever the
    /// program left running. macOS refuses a sandboxed process the setuid `/bin/ps` the runner
    /// reads the process table with, so there it stops only the program's own group: a grandchild
    /// in a group of its own outlives the program even at its limit, though it can't hold Trubbish
    /// up. Run in a child test process inside the sandbox, with the item's folder in
    /// `TRUBBISH_SANDBOXED_TEST`.
    #[cfg(target_os = "macos")]
    #[test]
    fn in_the_removers_sandbox_it_returns_promptly() {
        use eevee_os::spawn::Spawn;

        use crate::clean::{How, Planned, Request};

        const NAME: &str = "disk::command::tests::in_the_removers_sandbox_it_returns_promptly";
        const CHILD: &str = "TRUBBISH_SANDBOXED_TEST";
        if let Some(item) = std::env::var_os(CHILD) {
            for (left, case) in left_running(Path::new(&item)) {
                match case {
                    Left::InGroup => assert!(gone(left), "{case:?}: {left} still runs"),
                    // At the limit too: the sandbox hides the group it started.
                    Left::AfterExit | Left::AtLimit => {
                        unsafe { libc::kill(left, libc::SIGKILL) };
                    }
                }
            }
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(folder.path()).unwrap();
        let item = root.join("app/node_modules");
        std::fs::create_dir_all(&item).unwrap();
        let request = Request {
            date: "2026-12-23".into(),
            by_agent: false,
            gone: Vec::new(),
            items: vec![Planned {
                id: item.display().to_string(),
                name: item.display().to_string(),
                kind: "node-modules".into(),
                label: "JavaScript packages".into(),
                verdict: "Can be deleted".into(),
                private: 1,
                how: How::Rm,
                identity: Some((1, 2)),
                part_of: None,
                cost: None,
            }],
        };
        let profile = crate::disk::sandbox::profile(&request, &root.join("home")).unwrap();
        let ran = Command::new("/usr/bin/sandbox-exec")
            .arg("-p")
            .arg(&profile)
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads", "1"])
            .env(CHILD, &item)
            .env("TMPDIR", root.join("not-writable"))
            .output_locked()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        );
        assert!(ran.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
    }
}
