//! A stand-in for Prompting Time's storage helper (its `docs/plugin-contract.md`, "Storage
//! helper"): it answers `sizes`, `holders`, `remove`, `hold`, `held`, and `restore` over a Unix
//! socket from the fake disk's fixture, as the helper does from the machine. A path that exists on
//! the real disk, such as a folder a cleaning test made, takes its device, inode, and whether it is
//! a link from there; `remove` deletes it, `hold` moves it into a holding folder of the test's, and
//! `restore` moves it back, each only for a request the test confirmed as Prompting Time's dialog
//! does, which names the id whole, and once per id. Its ids aren't the real helper's, so a test
//! fails if Trubbish reads anything from an id.
//!
//! A fixture entry may add `"protected": true`, for what Prompting Time keeps; `"mount": true`, for
//! a folder another volume is mounted on; `"own_mount": true`, for an entry on a volume of its own
//! that Trubbish can't tell apart by device, which `hold` refuses; `"other_volume": true`, for a
//! real path on another volume than the first root's, by device; `"too_deep": true`, for a folder with folders deeper than
//! the helper measures in it; or `"shows": "<name>"`, for one whose name isn't UTF-8, the name the
//! helper shows for it, with U+FFFD, so several entries may show alike. Such an entry, and everything
//! in it, is listed `lossy` under the path it shows, and only its id asks for it.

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

/// The holding folder's 7 days, in milliseconds.
const HOLD_FOR: i64 = 7 * 24 * 60 * 60 * 1000;

pub struct FakeHelper {
    pub socket: PathBuf,
    /// The requests Prompting Time showed and Matt confirmed: fingerprint and text.
    confirmed: Arc<Mutex<Vec<(String, String)>>>,
}

struct Serving {
    fixture: PathBuf,
    roots: Vec<PathBuf>,
    confirmed: Arc<Mutex<Vec<(String, String)>>>,
    /// Each confirmed request's ids used already, by fingerprint and id.
    spent: Mutex<HashSet<(String, String)>>,
    /// Where `hold` moves an entry that is on the real disk.
    holding: PathBuf,
    held: Mutex<Vec<HeldEntry>>,
}

struct HeldEntry {
    held_id: String,
    /// Where it was, and where it is now if it was on the real disk.
    path: PathBuf,
    shown: PathBuf,
    lossy: bool,
    at: Option<PathBuf>,
    bytes: u64,
    files: u64,
    held_at: i64,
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
    own_mount: bool,
    too_deep: bool,
    /// The path the helper shows: `path`, with each name that isn't UTF-8 as it `shows`.
    shown: PathBuf,
    /// It, or a folder holding it, has a name that isn't UTF-8.
    lossy: bool,
}

impl FakeHelper {
    /// Listens on `socket`, answering from the fake disk at `fixture`, read again for each
    /// request, beneath `roots`, holding entries in `holding`.
    pub fn start(
        socket: PathBuf,
        fixture: PathBuf,
        roots: Vec<PathBuf>,
        holding: PathBuf,
    ) -> FakeHelper {
        let listener = UnixListener::bind(&socket).unwrap();
        let confirmed = Arc::new(Mutex::new(Vec::new()));
        let serving = Arc::new(Serving {
            fixture,
            roots,
            confirmed: Arc::clone(&confirmed),
            spent: Mutex::new(HashSet::new()),
            holding,
            held: Mutex::new(Vec::new()),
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

/// Whether `text` names `id` whole, not inside a longer id, number, or word, as the helper reads
/// a confirmed request.
fn names_id(text: &str, id: &str) -> bool {
    let word = |byte: u8| byte.is_ascii_alphanumeric();
    !id.is_empty()
        && text.match_indices(id).any(|(at, _)| {
            let bytes = text.as_bytes();
            let before = at.checked_sub(1).map(|before| bytes[before]);
            let after = bytes.get(at + id.len()).copied();
            let after_next = bytes.get(at + id.len() + 1).copied();
            !before.is_some_and(|byte| word(byte) || byte == b'.' || byte == b'+')
                && !after.is_some_and(word)
                && !(after == Some(b'.') && after_next.is_some_and(word))
        })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

impl Serving {
    /// Refuses unless Matt confirmed `expect`, whose text names `id` whole, and that id of it
    /// wasn't used yet; then uses it up.
    fn confirm(&self, expect: &str, id: &str) -> Result<(), Value> {
        let confirmed = self
            .confirmed
            .lock()
            .unwrap()
            .iter()
            .any(|(fingerprint, text)| fingerprint == expect && names_id(text, id));
        if !confirmed {
            return Err(refused(
                "not_confirmed",
                "The user didn't confirm it: remove, hold, and restore take the fingerprint of a \
                 request the user confirmed in Prompting Time, which names its id.",
            ));
        }
        if !self
            .spent
            .lock()
            .unwrap()
            .insert((expect.to_owned(), id.to_owned()))
        {
            return Err(refused(
                "not_confirmed",
                "That confirmation was used for this id already: each confirmed id is used once, \
                 so list it again and ask the user again.",
            ));
        }
        Ok(())
    }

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
                    own_mount: entry["own_mount"].as_bool().unwrap_or(false),
                    too_deep: entry["too_deep"].as_bool().unwrap_or(false),
                    shown: path.clone(),
                    lossy: entry["shows"].is_string(),
                    path,
                };
                if let Ok(real) = fs::symlink_metadata(&found.path) {
                    found.dev = real.dev() + u64::from(entry["other_volume"] == true);
                    found.ino = real.ino();
                    if real.file_type().is_symlink() {
                        found.kind = "link".into();
                    }
                }
                found
            })
            .collect();
        // Each entry as the helper shows it, folders before what's in them.
        let mut found: Vec<Found> = found;
        let shows: Vec<Option<String>> = fixture["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["shows"].as_str().map(str::to_owned))
            .collect();
        let mut order: Vec<usize> = (0..found.len()).collect();
        order.sort_by_key(|&at| found[at].path.components().count());
        let mut holders: std::collections::HashMap<PathBuf, (PathBuf, bool)> =
            std::collections::HashMap::new();
        for at in order {
            let parent = found[at].path.parent().map(Path::to_owned);
            let holder = parent.and_then(|parent| holders.get(&parent).cloned());
            if let (Some((shown, lossy)), Some(name)) = (holder, found[at].path.file_name()) {
                let name = shows[at]
                    .clone()
                    .unwrap_or_else(|| name.to_string_lossy().into());
                found[at].shown = shown.join(name);
                found[at].lossy |= lossy;
            }
            holders.insert(
                found[at].path.clone(),
                (found[at].shown.clone(), found[at].lossy),
            );
        }
        let processes = fixture["processes"].as_array().cloned().unwrap_or_default();
        (found, processes)
    }

    fn answer(&self, request: &Value) -> Value {
        let (entries, processes) = self.entries();
        // A path that shows U+FFFD in place of bytes isn't the path that holds them.
        let by_path = |path: &Path| {
            entries
                .iter()
                .find(|entry| !entry.lossy && entry.path == path)
        };
        let id_of =
            |entry: &Found| format!("t{:x}-{:x}-{}", entry.dev, entry.ino, hex(&entry.path));
        // The entry an id names, if it's still the one listed.
        let by_id = |id: &str| -> Result<&Found, Value> {
            if let Some(entry) = entries.iter().find(|entry| id_of(entry) == id) {
                return Ok(entry);
            }
            let path = id
                .rsplit('-')
                .next()
                .and_then(unhex)
                .ok_or_else(|| refused("bad_request", "That isn't an id the helper listed."))?;
            Err(if entries.iter().any(|entry| entry.path == path) {
                refused("changed", "It changed since it was listed.")
            } else {
                refused("gone", "Nothing is there any more.")
            })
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
                "id": id_of(entry), "path": entry.shown, "lossy": entry.lossy,
                "too_deep": whole.iter().any(|one| one.too_deep),
                "kind": if entry.kind == "unreadable" { "folder" } else { &entry.kind },
                "bytes": bytes, "files": files, "mtime": entry.mtime, "dev": entry.dev, "ino": entry.ino,
                "protected": whole.iter().any(|one| one.protected), "other_mount": whole.iter().any(|one| one.mount),
            })
        };
        match request["verb"].as_str().unwrap() {
            "sizes" => {
                let entry = if let Some(id) = request["id"].as_str() {
                    match by_id(id) {
                        Ok(entry) => entry,
                        Err(refusal) => return refusal,
                    }
                } else {
                    let path = PathBuf::from(request["path"].as_str().unwrap());
                    if !self.roots.iter().any(|root| path.starts_with(root)) {
                        return refused("outside", "The helper works only beneath its roots.");
                    }
                    match by_path(&path) {
                        Some(entry) => entry,
                        None => return refused("gone", "Nothing is there any more."),
                    }
                };
                let path = entry.path.clone();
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
                json!({"ok": true, "path": entry.shown, "entries": listing})
            }
            "holders" => {
                let entry = match by_id(request["id"].as_str().unwrap()) {
                    Ok(entry) => entry,
                    Err(refusal) => return refusal,
                };
                if self.roots.contains(&entry.path) {
                    return refused("outside", "The helper never says what holds its roots.");
                }
                if entry.protected {
                    return refused("protected", "Prompting Time keeps this.");
                }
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
            verb @ ("remove" | "hold") => {
                let id = request["id"].as_str().unwrap();
                if let Err(refusal) = self.confirm(request["expect"].as_str().unwrap(), id) {
                    return refusal;
                }
                let entry = match by_id(id) {
                    Ok(entry) => entry,
                    Err(refusal) => return refusal,
                };
                if entry.protected || beneath(entry).iter().any(|inner| inner.protected) {
                    return refused("protected", "Prompting Time keeps this.");
                }
                if entry.too_deep || beneath(entry).iter().any(|inner| inner.too_deep) {
                    return refused("too_deep", "Folders inside it go more than 256 deep.");
                }
                let removed = listed(entry, &mut HashSet::new());
                if verb == "hold" {
                    if entry.mount
                        || entry.own_mount
                        || beneath(entry).iter().any(|inner| inner.mount)
                    {
                        return refused(
                            "other_mount",
                            "It is on another mount than /data, so it can only be removed.",
                        );
                    }
                    let mut held = self.held.lock().unwrap();
                    let n = held.len() + 1;
                    let held_at = now_ms();
                    let at = fs::symlink_metadata(&entry.path).ok().map(|_| {
                        let at = self.holding.join(n.to_string());
                        fs::create_dir_all(&at).unwrap();
                        let at = at.join(entry.path.file_name().unwrap());
                        fs::rename(&entry.path, &at).unwrap();
                        at
                    });
                    let one = HeldEntry {
                        held_id: format!("held-{held_at}-{n}"),
                        path: entry.path.clone(),
                        shown: entry.shown.clone(),
                        lossy: entry.lossy,
                        at,
                        bytes: removed["bytes"].as_u64().unwrap(),
                        files: removed["files"].as_u64().unwrap(),
                        held_at,
                    };
                    let reply = json!({"ok": true, "held": one.json()});
                    held.push(one);
                    return reply;
                }
                match fs::symlink_metadata(&entry.path) {
                    Ok(real) if real.is_dir() => fs::remove_dir_all(&entry.path).unwrap(),
                    Ok(_) => fs::remove_file(&entry.path).unwrap(),
                    Err(_) => {}
                }
                json!({"ok": true, "removed": {"bytes": removed["bytes"], "files": removed["files"]}})
            }
            "held" => {
                let held = self.held.lock().unwrap();
                json!({"ok": true, "entries": held.iter().map(HeldEntry::json).collect::<Vec<_>>()})
            }
            "restore" => {
                let held_id = request["held_id"].as_str().unwrap();
                if let Err(refusal) = self.confirm(request["expect"].as_str().unwrap(), held_id) {
                    return refusal;
                }
                let mut held = self.held.lock().unwrap();
                let Some(found) = held.iter().position(|one| one.held_id == held_id) else {
                    return refused("gone", "Nothing of this plugin's is held under that id.");
                };
                let one = &held[found];
                if fs::symlink_metadata(&one.path).is_ok() {
                    return refused("occupied", "Something is where it was now.");
                }
                if !one.path.parent().is_some_and(Path::is_dir) {
                    return refused(
                        "gone",
                        "The folder it was in is gone, so there's nowhere to put it back.",
                    );
                }
                if let Some(at) = &one.at {
                    fs::rename(at, &one.path).unwrap();
                }
                let one = held.remove(found);
                json!({"ok": true, "restored": {"held_id": one.held_id, "path": one.shown, "bytes": one.bytes, "files": one.files}})
            }
            _ => refused(
                "bad_request",
                "The request doesn't fit the helper's protocol.",
            ),
        }
    }
}

impl HeldEntry {
    fn json(&self) -> Value {
        json!({
            "held_id": self.held_id, "path": self.shown, "lossy": self.lossy, "bytes": self.bytes,
            "files": self.files, "held_at": self.held_at, "deletes_at": self.held_at + HOLD_FOR,
        })
    }
}
