//! A stand-in for Prompting Time's storage helper (its `docs/plugin-contract.md`, "Storage
//! helper"): it answers `sizes`, `holders`, and `remove` over a Unix socket from the fake disk's
//! fixture, as the helper does from the machine. A path that exists on the real disk, such as a
//! folder a cleaning test made, takes its device, inode, and whether it is a link from there, and
//! `remove` deletes it, only for a request the test confirmed as Prompting Time's dialog does. Its
//! ids aren't the real helper's, so a test fails if Trubbish reads anything from an id.
//!
//! A fixture entry may add `"protected": true`, for what Prompting Time keeps, or `"mount": true`,
//! for a folder another volume is mounted on.

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

pub struct FakeHelper {
    pub socket: PathBuf,
    /// The requests Prompting Time showed and Matt confirmed: fingerprint and text.
    confirmed: Arc<Mutex<Vec<(String, String)>>>,
}

struct Serving {
    fixture: PathBuf,
    roots: Vec<PathBuf>,
    confirmed: Arc<Mutex<Vec<(String, String)>>>,
}

/// One fixture entry as the helper sees it.
struct Found {
    path: PathBuf,
    kind: String,
    blocks: u64,
    mtime: i64,
    dev: u64,
    ino: u64,
    protected: bool,
    mount: bool,
}

impl FakeHelper {
    /// Listens on `socket`, answering from the fake disk at `fixture`, read again for each
    /// request, beneath `roots`.
    pub fn start(socket: PathBuf, fixture: PathBuf, roots: Vec<PathBuf>) -> FakeHelper {
        let listener = UnixListener::bind(&socket).unwrap();
        let confirmed = Arc::new(Mutex::new(Vec::new()));
        let serving = Arc::new(Serving {
            fixture,
            roots,
            confirmed: Arc::clone(&confirmed),
        });
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let serving = Arc::clone(&serving);
                thread::spawn(move || serving.serve(stream));
            }
        });
        FakeHelper { socket, confirmed }
    }

    /// Notes that Matt confirmed `text`, whose fingerprint is `fingerprint`, as Prompting Time
    /// does once its dialog is confirmed.
    pub fn confirm(&self, fingerprint: &str, text: &str) {
        self.confirmed
            .lock()
            .unwrap()
            .push((fingerprint.to_owned(), text.to_owned()));
    }
}

fn refused(code: &str, message: &str) -> Value {
    json!({"ok": false, "refused": code, "message": message})
}

fn hex(path: &Path) -> String {
    path.as_os_str()
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn unhex(text: &str) -> Option<PathBuf> {
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect();
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes?)))
}

impl Serving {
    fn serve(&self, stream: UnixStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            let reply = self.answer(&request);
            if writeln!(stream, "{reply}").is_err() {
                return;
            }
        }
    }

    fn entries(&self) -> (Vec<Found>, Vec<Value>) {
        let fixture: Value =
            serde_json::from_str(&fs::read_to_string(&self.fixture).unwrap()).unwrap();
        let found = fixture["entries"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let path = PathBuf::from(entry["path"].as_str().unwrap());
                let mut found = Found {
                    kind: entry["kind"].as_str().unwrap().to_owned(),
                    blocks: entry["blocks"].as_u64().unwrap_or(0),
                    mtime: entry["mtime"].as_i64().unwrap_or(0),
                    dev: entry["dev"].as_u64().unwrap_or(1),
                    ino: entry["ino"].as_u64().unwrap_or(1_000_000 + index as u64),
                    protected: entry["protected"].as_bool().unwrap_or(false),
                    mount: entry["mount"].as_bool().unwrap_or(false),
                    path,
                };
                if let Ok(real) = fs::symlink_metadata(&found.path) {
                    found.dev = real.dev();
                    found.ino = real.ino();
                    if real.file_type().is_symlink() {
                        found.kind = "link".into();
                    }
                }
                found
            })
            .collect();
        let processes = fixture["processes"].as_array().cloned().unwrap_or_default();
        (found, processes)
    }

    fn answer(&self, request: &Value) -> Value {
        let (entries, processes) = self.entries();
        let by_path = |path: &Path| entries.iter().find(|entry| entry.path == path);
        let id_of =
            |entry: &Found| format!("t{:x}-{:x}-{}", entry.dev, entry.ino, hex(&entry.path));
        // The entry an id names, if it's still the one listed.
        let by_id = |id: &str| -> Result<&Found, Value> {
            let path = id
                .rsplit('-')
                .next()
                .and_then(unhex)
                .ok_or_else(|| refused("bad_request", "That isn't an id the helper listed."))?;
            let entry =
                by_path(&path).ok_or_else(|| refused("gone", "Nothing is there any more."))?;
            if id_of(entry) != id {
                return Err(refused("changed", "It changed since it was listed."));
            }
            Ok(entry)
        };
        let beneath = |entry: &Found| -> Vec<&Found> {
            entries
                .iter()
                .filter(|inner| inner.path != entry.path && inner.path.starts_with(&entry.path))
                .collect()
        };
        let listed = |entry: &Found, seen: &mut HashSet<(u64, u64)>| {
            let mut whole = vec![entry];
            if entry.kind == "folder" && !entry.mount {
                whole.extend(beneath(entry));
            }
            let (mut bytes, mut files) = (0, 0);
            for one in &whole {
                if seen.insert((one.dev, one.ino)) {
                    bytes += one.blocks;
                    files += 1;
                }
            }
            json!({
                "id": id_of(entry), "path": entry.path, "kind": if entry.kind == "unreadable" { "folder" } else { &entry.kind },
                "bytes": bytes, "files": files, "mtime": entry.mtime, "dev": entry.dev, "ino": entry.ino,
                "protected": whole.iter().any(|one| one.protected), "other_mount": whole.iter().any(|one| one.mount),
            })
        };
        match request["verb"].as_str().unwrap() {
            "sizes" => {
                let path = PathBuf::from(request["path"].as_str().unwrap());
                if !self.roots.iter().any(|root| path.starts_with(root)) {
                    return refused("outside", "The helper works only beneath its roots.");
                }
                let Some(entry) = by_path(&path) else {
                    return refused("gone", "Nothing is there any more.");
                };
                if entry.protected {
                    return refused("protected", "Prompting Time keeps this.");
                }
                let mut seen = HashSet::new();
                let listing: Vec<Value> = match entry.kind.as_str() {
                    "folder" if entry.mount => {
                        return refused("other_mount", "It is on another mount.");
                    }
                    "folder" => entries
                        .iter()
                        .filter(|inner| inner.path.parent() == Some(&path))
                        .map(|inner| listed(inner, &mut seen))
                        .collect(),
                    "unreadable" => return refused("failed", "Permission denied"),
                    _ => vec![listed(entry, &mut seen)],
                };
                json!({"ok": true, "path": path, "entries": listing})
            }
            "holders" => {
                let entry = match by_id(request["id"].as_str().unwrap()) {
                    Ok(entry) => entry,
                    Err(refusal) => return refusal,
                };
                let inside = |value: &Value| {
                    value
                        .as_str()
                        .is_some_and(|path| Path::new(path).starts_with(&entry.path))
                };
                let holders: Vec<Value> = processes
                    .iter()
                    .filter_map(|process| {
                        let how = if inside(&process["cwd"]) {
                            "cwd"
                        } else if process["files"]
                            .as_array()
                            .is_some_and(|files| files.iter().any(inside))
                        {
                            "file"
                        } else {
                            return None;
                        };
                        Some(json!({"pid": process["pid"], "uid": 0, "name": process["name"], "how": how}))
                    })
                    .collect();
                json!({"ok": true, "holders": holders})
            }
            "remove" => {
                let id = request["id"].as_str().unwrap();
                let expect = request["expect"].as_str().unwrap();
                let confirmed = self
                    .confirmed
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(fingerprint, text)| fingerprint == expect && text.contains(id));
                if !confirmed {
                    return refused("not_confirmed", "The user didn't confirm removing it.");
                }
                let entry = match by_id(id) {
                    Ok(entry) => entry,
                    Err(refusal) => return refusal,
                };
                if entry.protected || beneath(entry).iter().any(|inner| inner.protected) {
                    return refused("protected", "Prompting Time keeps this.");
                }
                let removed = listed(entry, &mut HashSet::new());
                match fs::symlink_metadata(&entry.path) {
                    Ok(real) if real.is_dir() => fs::remove_dir_all(&entry.path).unwrap(),
                    Ok(_) => fs::remove_file(&entry.path).unwrap(),
                    Err(_) => {}
                }
                json!({"ok": true, "removed": {"bytes": removed["bytes"], "files": removed["files"]}})
            }
            _ => refused(
                "bad_request",
                "The request doesn't fit the helper's protocol.",
            ),
        }
    }
}
