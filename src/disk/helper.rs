//! The `Disk` for Prompting Time's cloud instance, where Trubbish runs as a Linux user of its own
//! that reads only its own folders. Prompting Time's storage helper, part of its server, which runs
//! as root, measures and removes files under `/data` and `/tmp` for a plugin the user allowed
//! `machine_storage`, over the Unix socket `PROMPTING_TIME_STORAGE_HELPER` names, such as
//! `/run/prompting-time/storage-helper.sock`: one JSON line per request and one per reply
//! (Prompting Time's `docs/plugin-contract.md`, "Storage helper").
//!
//! - `walk` asks `sizes` of each root by path and of each folder in it by id, which lists the
//!   entries in it, each with the blocks it and
//!   everything below it use, each hard link once in that listing. The walk asks again for every
//!   folder it meets, so the helper measures a file once per folder above it. The helper gives no
//!   link count, so the walk reports every file as linked and the scan counts each once by device
//!   and inode. The instance's ext4 has no clones, so what deleting a file frees is its blocks. A
//!   folder's own blocks are what its folder's listing gave it less what its own listing gives its
//!   entries. A folder on another mount is listed with no entries, as is one the helper keeps
//!   from plugins, such as Prompting Time's secrets.
//! - `holders` gives the names of running programs from `/proc`, where every user's are readable,
//!   and asks the helper's `holders` of each path the checks ask about: which processes work in it
//!   or hold a file in it.
//! - `remove` checks each item again and removes it with the helper's `remove`, which takes the
//!   item's id and the fingerprint of the request Matt confirmed in Prompting Time; the helper
//!   removes it only if that request's text names the id. A Check first item holding work it
//!   holds for 7 days instead; one a command makes again, Check first only for a recent write, it
//!   deletes (`clean::plan`).
//! - git, Docker, and free space are read as Trubbish's own user, which fails closed: git runs only
//!   in a checkout that user owns, and a Docker that refuses that user is an error, so the checks
//!   count the item as in use and say why.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Ask, Disk, Docker, Entry, EntryKind, Fake, GitState, Holder, Holders, How, Identity,
    RemoveEvent, Space,
};
use crate::clean::{self, Confirmed, Planned};
use crate::page_types::{CleaningState, Held};
use crate::{Result, settings, state, status};

/// How long one request may take: `sizes` of a folder measures everything below it.
const LIMIT: Duration = Duration::from_secs(30 * 60);
/// How deep below its root the walk goes into a folder the helper marks `too_deep`: as deep as the
/// helper measures below an entry.
const DEEPEST: usize = 256;

/// An entry that only marks the folder at `path` as `kind` (`EntryKind`), its other fields 0.
fn marker(path: &Path, kind: EntryKind) -> Entry {
    Entry {
        path: path.to_owned(),
        kind,
        private: 0,
        blocks: 0,
        dev: 0,
        ino: 0,
        nlink: 0,
        mtime: 0,
        clone: None,
    }
}

/// The entries `sizes` listed in the folder at `folder`, each at `folder` and its name. A name
/// that isn't UTF-8 shows with U+FFFD, so two can look alike, or like a name that is UTF-8: each
/// such one takes its name, or with ` (2)`, ` (3)`… added, the first no other entry there has.
fn named(folder: &Path, mut entries: Vec<Listed>) -> Vec<Listed> {
    let name = |entry: &Listed| {
        entry
            .path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    };
    let mut taken: HashSet<String> = entries
        .iter()
        .filter(|entry| !entry.lossy)
        .map(name)
        .collect();
    for entry in &mut entries {
        let shown = name(entry);
        let own = if entry.lossy {
            let own = (1..)
                .map(|n| {
                    if n == 1 {
                        shown.clone()
                    } else {
                        format!("{shown} ({n})")
                    }
                })
                .find(|own| !taken.contains(own))
                .expect("some name is free");
            taken.insert(own.clone());
            own
        } else {
            shown
        };
        entry.path = folder.join(own);
    }
    entries
}

pub struct Helper {
    client: Arc<Client>,
    home: PathBuf,
    local: Local,
    /// The id of each folder `walk` listed, by path, so the checks ask about one without listing
    /// its folder again.
    ids: Arc<Mutex<HashMap<PathBuf, String>>>,
}

/// Where Trubbish reads what its own user may: the machine, or in a debug build's tests the fake
/// disk's fixture.
enum Local {
    Machine,
    Fake(Box<Fake>),
}

impl Helper {
    pub fn new(socket: PathBuf, home: &Path, fake: Option<Fake>) -> Helper {
        Helper {
            client: Arc::new(Client { socket }),
            home: home.to_owned(),
            local: fake.map_or(Local::Machine, |fake| Local::Fake(Box::new(fake))),
            ids: Arc::default(),
        }
    }

    fn record(&self, entry: &Listed) {
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(entry.path.clone(), entry.id.clone());
    }

    /// Checks `planned` again and has the helper remove it; what became of it, and why.
    fn remove_one(
        &self,
        at: usize,
        planned: &Planned,
        fingerprint: &str,
        recent_hours: u32,
        emptied: &[PathBuf],
        progress: &mut dyn FnMut(RemoveEvent),
    ) -> Result<(CleaningState, Option<String>)> {
        let skipped = |why: String| Ok((CleaningState::Skipped, Some(why)));
        let (id, verb) = match &planned.how {
            clean::How::Helper { id } => (id, "remove"),
            clean::How::Hold { id } => (id, "hold"),
            _ => {
                return Err(
                    "Prompting Time's storage helper removes or holds what Trubbish cleans here, \
                     and this item goes another way; nothing was removed"
                        .into(),
                );
            }
        };
        let path = Path::new(&planned.id);
        if let Some(why) = super::protected(path, &self.home, &planned.kind) {
            return skipped(format!("refused: {why}"));
        }
        match self.identify(path) {
            Ok(now)
                if now.helper.as_ref() == Some(id)
                    && Some((now.dev, now.ino)) == planned.identity => {}
            Ok(now) => {
                return skipped(format!(
                    "refused: it isn't the folder you confirmed any more (device {}, inode {} now); nothing was removed",
                    now.dev, now.ino
                ));
            }
            Err(why) => return skipped(format!("refused: {why}; nothing was removed")),
        }
        // The helper checks its device and inode again as it removes it.
        let me = std::process::id();
        if let Some(busy) =
            super::remove::recheck(planned, self, &self.home, recent_hours, me, emptied)?
        {
            return skipped(busy);
        }
        progress(RemoveEvent::Working {
            at,
            step: if verb == "hold" {
                "Prompting Time's storage helper is moving it to its holding folder".into()
            } else {
                "Prompting Time's storage helper is deleting it".into()
            },
            done: None,
            total: None,
        });
        match self
            .client
            .ask(&json!({"verb": verb, "id": id, "expect": fingerprint}))?
        {
            Ok(reply) if verb == "hold" => {
                let held: Held = serde_json::from_value(reply["held"].clone()).map_err(|error| {
                    format!("Prompting Time's storage helper's hold doesn't fit its protocol: {error}")
                })?;
                Ok((
                    CleaningState::Held,
                    Some(format!(
                        "held as {}; deleted {} unless you put it back",
                        held.held_id,
                        status::local_seconds(held.deletes_at / 1000)
                    )),
                ))
            }
            Ok(_) => Ok((CleaningState::Deleted, None)),
            // On another mount than the holding folder's, as /tmp may be: a hold would be a copy.
            Err(refused) if verb == "hold" && refused.code == "other_mount" => Err(format!(
                "it can only be deleted, not held: {} Nothing was removed",
                refused.message
            )),
            Err(refused) if refused.code == "not_confirmed" => Err(format!(
                "Prompting Time's storage helper refused: {} Prompting Time keeps what you \
                 confirmed only until it restarts, and takes it once",
                refused.message
            )),
            Err(refused) if refused.code == "gone" => skipped("it's gone already".into()),
            Err(refused) => match refused.code.as_str() {
                "protected" | "changed" | "link" | "other_mount" | "too_deep" => {
                    skipped(format!("refused: {}", refused.message))
                }
                _ => Err(format!(
                    "Prompting Time's storage helper refused: {}",
                    refused.message
                )),
            },
        }
    }
}

impl Disk for Helper {
    fn walk(&self, root: &Path, visit: &mut dyn FnMut(Entry)) -> Result<()> {
        let not_folder = || format!("{} is not a folder", root.display());
        let (mut own, total, listing) = match self.client.find(root)? {
            Found::Listed(entry) if entry.kind == "folder" => {
                self.record(&entry);
                let listing = self.client.sizes(By::Id(&entry.id))?;
                (entry.entry(EntryKind::Folder), Some(entry.bytes), listing)
            }
            Found::Listed(_) | Found::Gone => return Err(not_folder()),
            // A folder the helper works beneath, which it lists but doesn't list in a folder.
            Found::Root => {
                let metadata = fs::symlink_metadata(root).ok();
                let entry = Entry {
                    path: root.to_owned(),
                    kind: EntryKind::Folder,
                    private: 0,
                    blocks: metadata
                        .as_ref()
                        .map_or(0, |metadata| metadata.blocks() * 512),
                    dev: metadata.as_ref().map_or(0, MetadataExt::dev),
                    ino: metadata.as_ref().map_or(0, MetadataExt::ino),
                    nlink: 1,
                    mtime: metadata.as_ref().map_or(0, MetadataExt::mtime),
                    clone: None,
                };
                (entry, None, self.client.sizes(By::Path(root))?)
            }
        };
        own.private = own.blocks;
        let entries = match listing {
            Ok(entries) if entries.len() == 1 && entries[0].path == root => {
                return Err(not_folder());
            }
            Ok(entries) => named(root, entries),
            Err(refused) => {
                return Err(format!(
                    "can't list {}: {}",
                    root.display(),
                    refused.message
                ));
            }
        };
        let mut open = vec![Open::new(own, total, entries)];
        while let Some(top) = open.last_mut() {
            let Some(listed) = top.pending.pop() else {
                let done = open.pop().expect("the loop holds one");
                visit(done.finish());
                continue;
            };
            top.below += listed.bytes;
            if listed.kind != "folder" {
                visit(listed.entry(match listed.kind.as_str() {
                    "file" => EntryKind::File,
                    "link" => EntryKind::Link,
                    _ => EntryKind::Other,
                }));
                continue;
            }
            self.record(&listed);
            if listed.lossy {
                visit(marker(&listed.path, EntryKind::Unnamed));
            }
            if listed.protected {
                visit(marker(&listed.path, EntryKind::Kept));
            }
            if listed.too_deep {
                visit(marker(&listed.path, EntryKind::TooDeep));
                // A tree made deep on purpose, as anyone can in /tmp, ends the walk here.
                if open.len() >= DEEPEST {
                    visit(listed.entry(EntryKind::Folder));
                    continue;
                }
            }
            // By id, which names the folder exactly, even one whose name isn't UTF-8, and is
            // refused if another folder took its place since it was listed.
            match self.client.sizes(By::Id(&listed.id))? {
                Ok(entries) => {
                    let (bytes, path) = (listed.bytes, listed.path.clone());
                    open.push(Open::new(
                        listed.entry(EntryKind::Folder),
                        Some(bytes),
                        named(&path, entries),
                    ));
                }
                // Gone or replaced since its folder was listed.
                Err(refused) if refused.code == "gone" || refused.code == "changed" => {}
                // Another mount, which a scan never crosses, or a folder Prompting Time keeps:
                // listed with its size and nothing in it.
                Err(refused) if refused.code == "other_mount" || refused.code == "protected" => {
                    visit(listed.entry(EntryKind::Folder));
                }
                Err(_) => {
                    visit(marker(&listed.path, EntryKind::Unreadable));
                    visit(listed.entry(EntryKind::Folder));
                }
            }
        }
        Ok(())
    }

    fn holders(&self) -> Result<Holders> {
        let names = match &self.local {
            Local::Machine => names()?,
            Local::Fake(fake) => fake.holders()?,
        };
        Ok(names.asking(Arc::new(Asker {
            client: Arc::clone(&self.client),
            ids: Arc::clone(&self.ids),
        })))
    }

    fn git(&self, folder: &Path, main: bool) -> Result<GitState> {
        match &self.local {
            Local::Machine => own_git(folder, main),
            Local::Fake(fake) => fake.git(folder, main),
        }
    }

    fn docker(&self) -> Result<Option<Docker>> {
        match &self.local {
            Local::Machine => super::docker::read_as_own_user(&self.home),
            Local::Fake(fake) => fake.docker(),
        }
    }

    /// The volume of the home folder, which Trubbish's own user can read; on the cloud instance
    /// it is under `/data`.
    fn free_space(&self) -> Result<Space> {
        match &self.local {
            Local::Machine => super::direct::free_space(&self.home).map_err(|error| {
                format!(
                    "can't read the free space of {}: {error}",
                    self.home.display()
                )
            }),
            Local::Fake(fake) => fake.free_space(),
        }
    }

    fn remove(&self, confirmed: &Confirmed, progress: &mut dyn FnMut(RemoveEvent)) -> Result<()> {
        let state = state::dir()?;
        let stop = state.join(clean::FOLDER).join(clean::STOP);
        let recent_hours = settings::load(&state).unwrap_or_default().recent_hours;
        // The folders that held items this clean removed, as the remover keeps them.
        let mut emptied: Vec<PathBuf> = Vec::new();
        for (at, planned) in confirmed.request.items.iter().enumerate() {
            super::remove::test_gate(at);
            if stop.exists() {
                break;
            }
            progress(RemoveEvent::Working {
                at,
                step: "Checking it again".into(),
                done: None,
                total: None,
            });
            let (state, says) = self
                .remove_one(
                    at,
                    planned,
                    &confirmed.fingerprint,
                    recent_hours,
                    &emptied,
                    progress,
                )
                .unwrap_or_else(|error| (CleaningState::Failed, Some(error)));
            if matches!(state, CleaningState::Deleted | CleaningState::Held)
                && let Some(folder) = Path::new(&planned.id).parent()
            {
                emptied.push(folder.to_owned());
            }
            progress(RemoveEvent::Done { at, state, says });
        }
        Ok(())
    }

    /// From `sizes` of the path itself: a file, a link, or another such entry lists only itself;
    /// a folder lists what's in it.
    fn kind_at(&self, path: &Path) -> Result<Option<EntryKind>> {
        match self.client.sizes(By::Path(path))? {
            Ok(entries) => Ok(Some(match entries.as_slice() {
                [only] if only.path == path => match only.kind.as_str() {
                    "folder" => EntryKind::Folder,
                    "file" => EntryKind::File,
                    "link" => EntryKind::Link,
                    _ => EntryKind::Other,
                },
                _ => EntryKind::Folder,
            })),
            Err(refused) if refused.code == "gone" => Ok(None),
            Err(refused) if refused.code == "other_mount" => Ok(Some(EntryKind::Folder)),
            Err(refused) => Err(format!(
                "can't read {}: {}",
                path.display(),
                refused.message
            )),
        }
    }

    fn identify(&self, path: &Path) -> Result<Identity> {
        let id = path.display();
        let entry = match self.client.find(path)? {
            Found::Listed(entry) => entry,
            Found::Gone => return Err(format!("can't read {id}: nothing is there any more")),
            Found::Root => {
                return Err(format!(
                    "{id} is a folder Prompting Time's storage helper works beneath, never on"
                ));
            }
        };
        if entry.kind == "link" {
            return Err(format!("{id} is a link now, which Trubbish never follows"));
        }
        if entry.kind != "folder" {
            return Err(format!("{id} isn't a folder"));
        }
        if entry.protected {
            return Err(format!(
                "{id}: Prompting Time keeps it or something in it, such as its database"
            ));
        }
        if entry.too_deep {
            return Err(format!(
                "{id} has folders more than 256 deep, further than Prompting Time's storage helper removes"
            ));
        }
        if entry.other_mount {
            return Err(format!(
                "{id} holds another mount, which Prompting Time's storage helper never crosses"
            ));
        }
        Ok(Identity {
            dev: entry.dev,
            ino: entry.ino,
            helper: Some(entry.id),
        })
    }
}

/// A folder the walk is in: its entry, what its folder's listing gave it, what its listing gave
/// the entries in it so far, and the entries still to visit, last first.
struct Open {
    entry: Entry,
    total: Option<u64>,
    below: u64,
    pending: Vec<Listed>,
}

impl Open {
    fn new(entry: Entry, total: Option<u64>, mut entries: Vec<Listed>) -> Open {
        entries.reverse();
        Open {
            entry,
            total,
            below: 0,
            pending: entries,
        }
    }

    /// The folder's entry, with its own blocks: what its folder's listing gave it less what its
    /// entries hold. A hard link its folder's listing counted in an earlier entry can leave less
    /// than its entries hold, which counts as none.
    fn finish(mut self) -> Entry {
        if let Some(total) = self.total {
            self.entry.blocks = total.saturating_sub(self.below);
            self.entry.private = self.entry.blocks;
        }
        self.entry
    }
}

/// One entry `sizes` lists.
#[derive(Deserialize)]
struct Listed {
    id: String,
    /// With U+FFFD in place of bytes that aren't UTF-8 when `lossy`, then as `named` names it.
    path: PathBuf,
    /// Its path isn't UTF-8, so only its id asks for it again.
    lossy: bool,
    kind: String,
    /// The blocks it and everything below it use, each hard link once.
    bytes: u64,
    mtime: i64,
    dev: u64,
    ino: u64,
    /// Prompting Time keeps it, or something in it.
    protected: bool,
    /// Another mount is in it, or it is one.
    other_mount: bool,
    /// Folders in it go deeper than the helper measures, which it won't remove.
    too_deep: bool,
}

impl Listed {
    /// The entry the walk gives for it, as `kind`, holding `bytes`; every file as hard-linked,
    /// since the helper gives no link count.
    fn entry(&self, kind: EntryKind) -> Entry {
        Entry {
            path: self.path.clone(),
            kind,
            private: self.bytes,
            blocks: self.bytes,
            dev: self.dev,
            ino: self.ino,
            nlink: if kind == EntryKind::File { 2 } else { 1 },
            mtime: self.mtime,
            clone: None,
        }
    }
}

/// Where a path is, by `sizes` of its folder.
enum Found {
    Listed(Listed),
    Gone,
    /// A folder the helper works beneath, whose folder it doesn't list.
    Root,
}

/// The entries Prompting Time's storage helper holds for Trubbish, from its `held`.
pub fn held(socket: &Path) -> Result<Vec<Held>> {
    let client = Client {
        socket: socket.to_owned(),
    };
    match client.ask(&json!({"verb": "held"}))? {
        Ok(mut reply) => serde_json::from_value(reply["entries"].take()).map_err(|error| {
            format!(
                "Prompting Time's storage helper's held entries don't fit its protocol: {error}"
            )
        }),
        Err(refused) => Err(format!(
            "Prompting Time's storage helper can't list what it holds: {}",
            refused.message
        )),
    }
}

/// Has Prompting Time's storage helper move the entry it holds as `held_id` back where it was,
/// with the fingerprint of the request Matt confirmed, which names it: Ok, or the helper's refusal
/// code, such as `occupied` or `gone`, and its words.
pub fn restore(
    socket: &Path,
    held_id: &str,
    fingerprint: &str,
) -> Result<std::result::Result<(), (String, String)>> {
    let client = Client {
        socket: socket.to_owned(),
    };
    Ok(client
        .ask(&json!({"verb": "restore", "held_id": held_id, "expect": fingerprint}))?
        .map(|_| ())
        .map_err(|refused| (refused.code, refused.message)))
}

/// What `sizes` asks about.
enum By<'a> {
    Path(&'a Path),
    /// An entry `sizes` listed.
    Id(&'a str),
}

/// A refusal: the helper's code, such as `protected`, and its words for the user.
struct Refused {
    code: String,
    message: String,
}

/// The helper's socket. Each request opens a connection of its own, so a helper that restarted
/// between two requests answers the next.
struct Client {
    socket: PathBuf,
}

impl Client {
    /// The helper's reply to `request`, or its refusal; an error when it can't be reached or
    /// answers outside its protocol.
    fn ask(&self, request: &Value) -> Result<std::result::Result<Value, Refused>> {
        let unreachable = |error: std::io::Error| {
            format!(
                "can't ask Prompting Time's storage helper at {}: {error}",
                self.socket.display()
            )
        };
        let mut stream = UnixStream::connect(&self.socket).map_err(unreachable)?;
        stream.set_read_timeout(Some(LIMIT)).map_err(unreachable)?;
        let mut line = request.to_string();
        line.push('\n');
        stream.write_all(line.as_bytes()).map_err(unreachable)?;
        let mut reply = String::new();
        if BufReader::new(stream)
            .read_line(&mut reply)
            .map_err(unreachable)?
            == 0
        {
            return Err(format!(
                "Prompting Time's storage helper at {} closed the connection without a reply",
                self.socket.display()
            ));
        }
        let reply: Value = serde_json::from_str(&reply).map_err(|error| {
            format!("Prompting Time's storage helper's reply isn't JSON: {error}")
        })?;
        match reply["ok"].as_bool() {
            Some(true) => Ok(Ok(reply)),
            Some(false) => Ok(Err(Refused {
                code: reply["refused"].as_str().unwrap_or_default().to_owned(),
                message: reply["message"].as_str().unwrap_or_default().to_owned(),
            })),
            None => Err(format!(
                "Prompting Time's storage helper's reply has no ok: {reply}"
            )),
        }
    }

    /// `sizes`: the entries in the folder at a path or listed by an id, or the file itself.
    fn sizes(&self, by: By) -> Result<std::result::Result<Vec<Listed>, Refused>> {
        let request = match by {
            By::Path(path) => {
                let text = path.to_str().ok_or_else(|| {
                    format!(
                        "{} isn't UTF-8, which Prompting Time's storage helper can't be asked about",
                        path.display()
                    )
                })?;
                json!({"verb": "sizes", "path": text})
            }
            By::Id(id) => json!({"verb": "sizes", "id": id}),
        };
        Ok(match self.ask(&request)? {
            Ok(mut reply) => Ok(serde_json::from_value(reply["entries"].take()).map_err(
                |error| {
                    format!(
                        "Prompting Time's storage helper's sizes don't fit its protocol: {error}"
                    )
                },
            )?),
            Err(refused) => Err(refused),
        })
    }

    /// `path` as `sizes` of its folder lists it. An entry whose name isn't UTF-8 is never found
    /// by path: its path shows U+FFFD, which a path that is UTF-8 may hold too.
    fn find(&self, path: &Path) -> Result<Found> {
        let Some(folder) = path.parent() else {
            return Ok(Found::Root);
        };
        match self.sizes(By::Path(folder))? {
            Ok(entries) => Ok(entries
                .into_iter()
                .find(|entry| !entry.lossy && entry.path == path)
                .map_or(Found::Gone, Found::Listed)),
            Err(refused) if refused.code == "gone" => Ok(Found::Gone),
            Err(refused) if refused.code == "outside" => Ok(Found::Root),
            Err(refused) => Err(format!(
                "can't read {}: {}",
                folder.display(),
                refused.message
            )),
        }
    }
}

/// `Holders`' answer for each path: the helper's `holders` of the entry there.
struct Asker {
    client: Arc<Client>,
    ids: Arc<Mutex<HashMap<PathBuf, String>>>,
}

impl Asker {
    /// The id of the entry at `path`: the walk's, or `sizes` of its folder's when `fresh` or the
    /// walk didn't list it, such as a tool's lock file; None when nothing is there.
    fn id(&self, path: &Path, fresh: bool) -> Result<Option<String>> {
        let known = self
            .ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
            .cloned();
        if let Some(id) = known.filter(|_| !fresh) {
            return Ok(Some(id));
        }
        match self.client.find(path)? {
            Found::Listed(entry) => Ok(Some(entry.id)),
            // A folder the helper works beneath is no item, and nothing holds what isn't there.
            Found::Gone | Found::Root => Ok(None),
        }
    }
}

impl Ask for Asker {
    fn holders(&self, path: &Path) -> Result<Vec<Holder>> {
        #[derive(Deserialize)]
        struct Listed {
            pid: u32,
            name: String,
            how: String,
        }
        let mut fresh = false;
        let reply = loop {
            let Some(id) = self.id(path, fresh)? else {
                return Ok(Vec::new());
            };
            match self.client.ask(&json!({"verb": "holders", "id": id}))? {
                Ok(reply) => break reply,
                // Made again since the walk listed it: ask about the one there now.
                Err(refused) if refused.code == "changed" && !fresh => fresh = true,
                // Gone; a folder the helper works beneath, which is no item; or what Prompting
                // Time keeps, which is never offered, and whose holders the helper doesn't say.
                Err(refused)
                    if matches!(refused.code.as_str(), "gone" | "outside" | "protected") =>
                {
                    return Ok(Vec::new());
                }
                Err(refused) => {
                    return Err(format!(
                        "Prompting Time's storage helper can't say what uses {}: {}",
                        path.display(),
                        refused.message
                    ));
                }
            }
        };
        let listed: Vec<Listed> =
            serde_json::from_value(reply["holders"].clone()).map_err(|error| {
                format!("Prompting Time's storage helper's holders don't fit its protocol: {error}")
            })?;
        Ok(listed
            .into_iter()
            .map(|holder| Holder {
                pid: holder.pid,
                name: holder.name,
                // The helper says only that it's in the path, not where.
                how: if holder.how == "cwd" {
                    How::WorksIn(path.to_owned())
                } else {
                    How::Holds(path.to_owned())
                },
            })
            .collect())
    }
}

/// The running programs' names, every user's: a tool's check asks whether one runs.
#[cfg(target_os = "linux")]
fn names() -> Result<Holders> {
    names_in(Path::new("/proc"))
}

/// The names in the process folder `proc`, such as `/proc`, failing rather than leaving out a
/// process whose name it can't read: with `hidepid=2` other users' processes don't show, and with
/// `hidepid=1` they show but their `comm` can't be read, and either way a tool's check would find
/// nothing running. A process that ends meanwhile is left out.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn names_in(proc: &Path) -> Result<Holders> {
    let hidden = || {
        format!(
            "Trubbish's user can't see other users' processes in {}, so it can't tell whether a tool runs",
            proc.display()
        )
    };
    if !proc.join("1").exists() {
        return Err(hidden());
    }
    let entries =
        fs::read_dir(proc).map_err(|error| format!("can't read {}: {error}", proc.display()))?;
    let mut processes = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|pid| pid.parse().ok()) else {
            continue;
        };
        let name = match fs::read_to_string(entry.path().join("comm")) {
            Ok(name) => name,
            Err(error) if ended(&error) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(hidden());
            }
            Err(error) => {
                return Err(format!(
                    "can't read {}: {error}",
                    entry.path().join("comm").display()
                ));
            }
        };
        processes.push(super::Process {
            pid,
            name: name.trim().to_owned(),
            cwd: None,
            files: Vec::new(),
        });
    }
    Ok(Holders::new(processes))
}

/// Whether reading a process's file failed because the process ended: its folder is gone
/// (`ENOENT`), or it exited between opening the file and reading it (`ESRCH`).
fn ended(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// Off Linux, where the helper doesn't run, this user's own processes.
#[cfg(not(target_os = "linux"))]
fn names() -> Result<Holders> {
    Ok(Holders::new(super::processes::list()))
}

/// What git says of a checkout Trubbish's own user owns. Git refuses another user's checkout, or
/// where it can't open a folder warns and counts what it could, so it never runs on one.
fn own_git(folder: &Path, main: bool) -> Result<GitState> {
    // SAFETY: geteuid only reads this process's user ID.
    let me = unsafe { libc::geteuid() };
    for path in [folder.to_owned(), folder.join(".git")] {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("Trubbish's user can't read {}: {error}", path.display()))?;
        if metadata.uid() != me {
            return Err(format!(
                "{} is another user's, which Trubbish's user can't read all of",
                path.display()
            ));
        }
    }
    super::git::state(folder, main)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::*;

    /// A helper that answers `sizes` of each path in `replies`, or of the id an entry there has,
    /// with its entries, or with the refusal `{"refused": code}`, and of any other path as
    /// `outside`.
    fn serve(socket: &Path, replies: HashMap<&'static str, Value>) {
        let paths: HashMap<String, String> = replies
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .map(|entry| {
                let text = |key: &str| entry[key].as_str().unwrap().to_owned();
                (text("id"), text("path"))
            })
            .collect();
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let path = match request["id"].as_str() {
                    Some(id) => paths[id].as_str(),
                    None => request["path"].as_str().unwrap(),
                };
                let reply = match replies.get(path) {
                    Some(Value::Object(refused)) => {
                        json!({"ok": false, "refused": refused["refused"], "message": "no"})
                    }
                    Some(entries) => json!({"ok": true, "entries": entries}),
                    None => json!({"ok": false, "refused": "outside", "message": "outside"}),
                };
                writeln!(stream, "{reply}").unwrap();
            }
        });
    }

    fn listed(path: &str, kind: &str, bytes: u64, ino: u64) -> Value {
        json!({"id": format!("id-{ino}"), "path": path, "kind": kind, "bytes": bytes, "files": 1,
               "mtime": 100 + ino, "dev": 9, "ino": ino, "protected": false, "other_mount": false,
               "lossy": false, "too_deep": false})
    }

    #[test]
    fn the_walk_gives_each_folder_after_what_is_in_it_with_its_own_blocks() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("helper.sock");
        serve(
            &socket,
            HashMap::from([
                (
                    "/data",
                    json!([
                        listed("/data/app", "folder", 4096 + 8192 + 100, 2),
                        listed("/data/secrets", "folder", 4096 + 50, 3),
                        listed("/data/mnt", "folder", 4096, 4),
                        listed("/data/odd", "folder", 4096 + 7, 5),
                        listed("/data/gone", "folder", 4096, 6),
                        listed("/data/link", "link", 0, 7),
                    ]),
                ),
                (
                    "/data/app",
                    json!([
                        listed("/data/app/a.bin", "file", 8192, 8),
                        listed("/data/app/b.bin", "file", 100, 9),
                    ]),
                ),
                ("/data/secrets", json!({"refused": "protected"})),
                ("/data/mnt", json!({"refused": "other_mount"})),
                ("/data/odd", json!({"refused": "failed"})),
                ("/data/gone", json!({"refused": "gone"})),
            ]),
        );
        let helper = Helper::new(socket, Path::new("/data/plugins/trubbish.home"), None);
        let mut seen = Vec::new();
        helper
            .walk(Path::new("/data"), &mut |entry| {
                seen.push((
                    entry.path.display().to_string(),
                    format!("{:?}", entry.kind),
                    entry.blocks,
                    entry.nlink,
                ));
            })
            .unwrap();
        let seen: Vec<(&str, &str, u64, u32)> = seen
            .iter()
            .map(|(path, kind, blocks, nlink)| (path.as_str(), kind.as_str(), *blocks, *nlink))
            .collect();
        assert_eq!(
            seen,
            [
                ("/data/app/a.bin", "File", 8192, 2),
                ("/data/app/b.bin", "File", 100, 2),
                ("/data/app", "Folder", 4096, 1),
                // Prompting Time's, and another mount: their size, and nothing in them.
                ("/data/secrets", "Folder", 4096 + 50, 1),
                ("/data/mnt", "Folder", 4096, 1),
                ("/data/odd", "Unreadable", 0, 0),
                ("/data/odd", "Folder", 4096 + 7, 1),
                ("/data/link", "Link", 0, 1),
                // A folder the helper works beneath: what this user reads of it itself.
                (
                    "/data",
                    "Folder",
                    fs::symlink_metadata("/data").map_or(0, |metadata| metadata.blocks() * 512),
                    1
                ),
            ]
        );
        // The checks then ask about a folder by the id the walk saw.
        assert_eq!(
            helper.ids.lock().unwrap().get(Path::new("/data/app")),
            Some(&"id-2".to_owned())
        );
    }

    #[test]
    fn identify_refuses_a_link_and_what_prompting_time_keeps() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("helper.sock");
        let mut kept = listed("/tmp/kept", "folder", 4096, 3);
        kept["protected"] = true.into();
        serve(
            &socket,
            HashMap::from([(
                "/tmp",
                json!([
                    listed("/tmp/cache", "folder", 4096, 2),
                    kept,
                    listed("/tmp/link", "link", 0, 4)
                ]),
            )]),
        );
        let helper = Helper::new(socket, Path::new("/data/home"), None);
        assert_eq!(
            helper.identify(Path::new("/tmp/cache")).unwrap(),
            Identity {
                dev: 9,
                ino: 2,
                helper: Some("id-2".into())
            }
        );
        let error = helper.identify(Path::new("/tmp/kept")).unwrap_err();
        assert!(error.contains("Prompting Time keeps it"), "{error}");
        let error = helper.identify(Path::new("/tmp/link")).unwrap_err();
        assert!(error.contains("a link now"), "{error}");
        let error = helper.identify(Path::new("/tmp/none")).unwrap_err();
        assert!(error.contains("nothing is there"), "{error}");
    }

    /// A process folder as `/proc` with `hidepid=1` shows another user's: listed, its name
    /// unreadable.
    #[test]
    fn a_process_name_it_cannot_read_fails_the_names() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let proc = folder.path();
        for (pid, name) in [("1", "init"), ("40", "cargo")] {
            fs::create_dir(proc.join(pid)).unwrap();
            fs::write(proc.join(pid).join("comm"), format!("{name}\n")).unwrap();
        }
        // A process that ended between the listing and the read.
        fs::create_dir(proc.join("41")).unwrap();
        let names = names_in(proc).unwrap();
        assert_eq!(names.named("cargo").len(), 1);
        assert_eq!(names.named("init").len(), 1);

        let other = proc.join("50/comm");
        fs::create_dir(proc.join("50")).unwrap();
        fs::write(&other, "uv\n").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_to_string(&other).is_ok() {
            eprintln!("skipped: this user reads any file, as root does");
            return;
        }
        let error = names_in(proc).expect_err("an unreadable name fails");
        assert!(
            error.contains("can't see other users' processes"),
            "{error}"
        );
    }

    /// A process that exits while its `comm` is read gives ESRCH rather than ENOENT; either way it
    /// ended, and is left out rather than failing the names.
    #[test]
    fn a_process_that_ended_mid_read_is_left_out() {
        use std::io::{Error, ErrorKind};
        assert!(ended(&Error::from_raw_os_error(libc::ESRCH)));
        assert!(ended(&Error::from(ErrorKind::NotFound)));
        assert!(!ended(&Error::from(ErrorKind::PermissionDenied)));
        assert!(!ended(&Error::from_raw_os_error(libc::EIO)));
    }

    #[test]
    fn git_runs_only_in_a_checkout_this_user_can_read() {
        let error = own_git(Path::new("/nonexistent/checkout"), false).unwrap_err();
        assert!(
            error.contains("can't read /nonexistent/checkout"),
            "{error}"
        );
    }
}
