//! Runs another program, such as `git` or `docker`, for what it prints, and stops it after a time
//! limit so a stuck one can't hold up a scan. It starts under eevee-os's spawn lock, but reads the
//! program's output through pipes rather than eevee-os's runner (`eevee_os::process::run`), which
//! keeps it in temporary files: the remover runs these programs too, inside a sandbox that may
//! write only in the confirmed items, so it can't make a temporary file.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use eevee_os::spawn::Spawn;

use crate::Result;

/// What `command` prints on stdout when it exits 0, as text. Fails with its stderr when it exits
/// otherwise, and kills it after `limit`.
pub fn stdout(command: Command, limit: Duration) -> Result<String> {
    stdout_bytes(command, limit).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// `stdout`, as the bytes printed, for names that may not be UTF-8.
pub fn stdout_bytes(mut command: Command, limit: Duration) -> Result<Vec<u8>> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_locked()
        .map_err(|error| format!("can't run {program}: {error}"))?;
    // Read both while it runs, so neither pipe fills and blocks it.
    let mut out = child.stdout.take().expect("piped above");
    let mut err = child.stderr.take().expect("piped above");
    let reading = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = out.read_to_end(&mut text);
        text
    });
    let reading_err = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = err.read_to_end(&mut text);
        text
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} ran longer than {} s", limit.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(format!("can't wait for {program}: {error}")),
        }
    };
    let out = reading.join().unwrap_or_default();
    let err = reading_err.join().unwrap_or_default();
    if status.success() {
        Ok(out)
    } else {
        let err = String::from_utf8_lossy(&err);
        Err(format!("{program} failed ({status}): {}", err.trim()))
    }
}

#[cfg(test)]
mod tests {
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
}
