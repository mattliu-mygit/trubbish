//! Cleaning: `clean <item>… (--print | --expect <fingerprint>)`, the one action that deletes
//! anything outside Trubbish's state folder, and only after Prompting Time's confirmation.
//!
//! `--print` builds the request from the newest scan: each item, what deleting it frees, how it
//! goes (its tool's command, deleted, moved to the Trash, or for a worktree what is saved first),
//! and the folder's device and inode now. Prompting Time shows that text, and once Matt confirms
//! runs `--expect` with its fingerprint, which builds the request again and goes on only if it is
//! the same text, else exits 13 so Prompting Time asks again. Only that path makes a `Confirmed`:
//! it saves the request with its fingerprint as `clean/confirmed.json`, and the running Trubbish
//! takes it (`run.rs`), so the clean goes on after the action returns.
//!
//! `trubbish run` works through it in `work`: `Disk::remove` starts `trubbish remove` in a sandbox
//! made for this request (`disk/remove.rs`, `disk/sandbox.rs`), which reads the request again,
//! checks its fingerprint itself, checks each item again just before it goes, and reports each
//! step. `work` writes them to `clean/progress.json` for the page (`clean-progress`), with the
//! volume's free space before and after. `clean-stop` asks it to stop once the item it's on is
//! done; `clean-dismiss` clears the summary of a finished one.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use prompting_time_plugin::confirm::{self, Mode, Outcome, Refusal};
use prompting_time_plugin::{progress, run_lock};
use serde::{Deserialize, Serialize};

use crate::disk::{self, Disk, RemoveEvent};
use crate::kinds::{self, Remove};
use crate::page_types::{
    CleanProgressResponse, Cleaning, CleaningItem, CleaningState, Item, OldFiles, Scan, Verdict,
};
use crate::scan_progress::size;
use crate::{Result, run, scan, state};

/// The folder in the state folder that holds a clean's files.
pub const FOLDER: &str = "clean";
/// The request `clean --expect` confirmed, until `trubbish run` takes it.
const CONFIRMED: &str = "confirmed.json";
/// The request `trubbish run` works through now; `trubbish remove` reads it.
pub const RUNNING: &str = "running.json";
/// The clean's progress and, once it ends, its summary, until dismissed.
const PROGRESS: &str = "progress.json";
/// Written by `clean-stop`: the remover stops before the next item.
pub const STOP: &str = "stop";
/// Where `--print` saves the text Prompting Time shows.
const SHOWN: &str = "requests/clean.txt";
/// How long `clean --expect` waits for `trubbish run` to take the request.
const TAKE_WAIT: Duration = Duration::from_secs(10);
/// The start of an ID that names only the old files of an item or a folder in one, such as
/// `old-files:/home/me/app/target`: `clean` takes it, a selection holds it, and the clean's
/// progress names it so.
pub const OLD_FILES: &str = "old-files:";
/// How often `work` rewrites the progress file while an item reports bytes, so the page's reads
/// stay few.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// What a clean does, item by item, in the order the items go: inner items first, so a
/// worktree's `target/` is cleaned by its own command before the worktree goes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// The day it was made, such as `2026-12-23`, which names a worktree's archive folder.
    pub date: String,
    pub items: Vec<Planned>,
    /// The chat's agent asked for it with its `clean` tool (`agent_clean.rs`), so each item must
    /// be one the agent may clean (`agent_clean::may`), which `Confirmed::reread` checks again,
    /// in the remover too.
    #[serde(default)]
    pub by_agent: bool,
    /// What was chosen but is no longer there, such as something cleaned elsewhere since the
    /// scan: left out, and named in the request.
    #[serde(default)]
    pub gone: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Planned {
    /// Its path, or its Docker ID.
    pub id: String,
    pub name: String,
    /// The kind's ID, whose checks the remover runs again.
    pub kind: String,
    pub label: String,
    /// `Can be deleted` or `Check first`, from the scan.
    pub verdict: String,
    /// What deleting it frees, by the scan.
    pub private: u64,
    pub how: How,
    /// The folder's device and inode when the request was made, which it must still have when it
    /// goes; None for Docker's items, which have no folder here.
    pub identity: Option<(u64, u64)>,
    /// For a folder in an item that goes on its own (`Item::parts`), the item's ID: it is deleted
    /// file by file, never by the kind's command, which would take the whole item, and checked
    /// again with the item's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_of: Option<String>,
    /// What cleaning it now costs, for one a command makes again that is Check first only for a
    /// recent write (`checks::judge`), such as `written 1 h ago — something may still be building
    /// here; cleaning means the next build starts from scratch`; None otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
}

impl Planned {
    /// Its ID as `clean` takes it and the clean's progress names it: `old-files:<path>` when only
    /// its old files go (`OLD_FILES`), else its ID.
    pub fn clean_id(&self) -> String {
        match self.how {
            How::OldFiles { .. } => format!("{OLD_FILES}{}", self.id),
            _ => self.id.clone(),
        }
    }
}

/// How one item goes (`kinds::Remove`, with the paths filled in).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum How {
    /// `argv` in `cwd`, with `env` set to the item's path.
    Command {
        argv: Vec<String>,
        cwd: PathBuf,
        env: String,
    },
    /// Deleted by the remover itself, file by file.
    Rm,
    /// Only its files not written in the last `hours`, counted back from when the remover reaches
    /// it, deleted by the remover file by file, then the folders that leaves empty: for a kind whose
    /// old files may go alone (`kinds::Kind::old_files`), as `cargo sweep --time` cleans a
    /// `target/`. `keeps` is what the scan found written since.
    OldFiles { hours: u32, keeps: u64 },
    /// Moved into the Trash folder.
    Trash { trash: PathBuf },
    /// What can't be made again saved into `archive`, then `git worktree remove`.
    Worktree {
        /// The worktree's folder in its main checkout's `.git`, `<.git>/worktrees/<name>`, which
        /// `git worktree remove` deletes too.
        admin: PathBuf,
        archive: PathBuf,
        /// It has a `.agents/artifacts` folder to save.
        artifacts: bool,
        /// Files `git status` lists, saved as a patch and a tarball of the untracked ones.
        uncommitted: u32,
        /// Commits no branch holds, saved as a git bundle.
        unheld: u32,
        /// The files git ignores, less what a tool makes again (`disk::git::ignored`), saved as a tarball:
        /// how many, and the first few.
        ignored: u32,
        ignored_examples: Vec<String>,
    },
    /// A Docker command, such as `docker volume rm app_db`.
    Docker { argv: Vec<String> },
    /// Deleted by Prompting Time's storage helper (`disk::Helper`), which takes the id it listed
    /// the folder by and removes it only for a request Matt confirmed that names that id.
    Helper { id: String },
    /// Moved by Prompting Time's storage helper into its holding folder, `/data/held`, which
    /// deletes it 7 days later unless Matt puts it back (`held.rs`): a Check first item on the
    /// cloud instance, where there is no Trash.
    Hold { id: String },
}

impl How {
    pub fn to_trash(&self) -> bool {
        matches!(self, How::Trash { .. })
    }

    pub fn to_hold(&self) -> bool {
        matches!(self, How::Hold { .. })
    }
}

/// A request Matt confirmed, or one of the agent's that holds only what it may clean itself
/// (`agent_clean::may`). Only `clean --expect` saves one Matt confirmed (`clean`), and only
/// `agent_clean.rs` one of the agent's (`save_for_agent`); `reread` reads one back from the file
/// that saved it, refusing it unless its text still has the fingerprint saved with it.
/// `Disk::remove` takes nothing else.
pub struct Confirmed {
    pub request: Request,
    /// The file it's saved in, which `trubbish remove` reads for itself.
    pub file: PathBuf,
    /// The fingerprint Matt confirmed, which Prompting Time's storage helper's `remove` takes.
    pub fingerprint: String,
}

/// A confirmed request as `clean/confirmed.json` and `clean/running.json` hold it.
#[derive(Serialize, Deserialize)]
struct Saved {
    fingerprint: String,
    request: Request,
}

impl Confirmed {
    /// The confirmed request saved at `file`, if its text, rendered again, has the fingerprint
    /// saved with it, which is the one Matt confirmed, and each item is what the kinds table says
    /// and goes as its kind says (`check`): the fingerprint is the text's own hash, so the file
    /// alone can't be trusted to choose a command or a folder the sandbox lets the remover write.
    pub fn reread(file: &Path, home: &Path, disk: &dyn Disk) -> Result<Confirmed> {
        let text = fs::read_to_string(file).map_err(|error| {
            format!(
                "can't read the confirmed request {}: {error}",
                file.display()
            )
        })?;
        let saved: Saved = serde_json::from_str(&text)
            .map_err(|error| format!("{} isn't a confirmed request: {error}", file.display()))?;
        if confirm::fingerprint(&render(&saved.request)) != saved.fingerprint {
            return Err(format!(
                "{} isn't the request you confirmed: its fingerprint doesn't match, so nothing is cleaned",
                file.display()
            ));
        }
        for planned in &saved.request.items {
            check(planned, &saved.request.date, home, disk)
                .and_then(|()| {
                    if saved.request.by_agent {
                        crate::agent_clean::may(planned)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|why| {
                    format!(
                        "{} isn't a request Trubbish makes, so nothing is cleaned: {why}",
                        file.display()
                    )
                })?;
        }
        Ok(Confirmed {
            request: saved.request,
            file: file.to_owned(),
            fingerprint: saved.fingerprint,
        })
    }
}

pub enum Error {
    Refused(String),
    /// The request changed after Matt confirmed it; exit with `confirm::CHANGED_EXIT`.
    Changed,
}

impl From<String> for Error {
    fn from(reason: String) -> Self {
        Error::Refused(reason)
    }
}

/// `clean <item>… --print | --expect <fingerprint>`.
pub fn clean(ids: &[String], mode: &Mode) -> std::result::Result<(), Error> {
    if matches!(mode, Mode::Expect(_)) && eevee_chat::started_by_agent() {
        return Err(Error::Refused(
            "a chat's agent started this clean; only you can confirm a clean, on Trubbish's page"
                .into(),
        ));
    }
    let state = state::dir()?;
    let home = run::home()?;
    if run_lock::holder(&state, state::NAME).is_none() {
        return Err(Error::Refused(
            "Trubbish isn't running, so nothing would clean; start it in Prompting Time".into(),
        ));
    }
    let folder = state.join(FOLDER);
    if folder.join(CONFIRMED).exists() || folder.join(RUNNING).exists() {
        return Err(Error::Refused(
            "a clean is under way; wait for it to end or stop it".into(),
        ));
    }
    let disk = disk::choose(&home)?;
    let request = plan(&state, &home, disk.as_ref(), ids)?;
    let text = render(&request);
    let shown = state.join(SHOWN);
    if let Some(parent) = shown.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("can't make {}: {error}", parent.display()))?;
    }
    match confirm::confirm(&shown, &text, mode, &mut io::stdout()) {
        Ok(Outcome::Printed) => Ok(()),
        Ok(Outcome::Confirmed) => {
            let Mode::Expect(fingerprint) = mode else {
                unreachable!("only --expect confirms")
            };
            hand_over(&state, &request, fingerprint)?;
            Ok(())
        }
        Err(Refusal::Changed) => Err(Error::Changed),
        Err(Refusal::TooLarge { bytes }) => Err(Error::Refused(format!(
            "the request is {bytes} bytes, more than the 1 MiB Prompting Time shows; select fewer items"
        ))),
        Err(Refusal::Io(error)) => Err(Error::Refused(format!(
            "can't save {}: {error}",
            shown.display()
        ))),
    }
}

/// The name or ID a Docker item's ID holds, such as `app_db` in `docker:volume:app_db` or
/// `sha256:0c49…` in `docker:image:sha256:0c49…`.
pub fn docker_name(id: &str) -> &str {
    id.strip_prefix("docker:volume:")
        .or_else(|| id.strip_prefix("docker:image:"))
        .unwrap_or(id)
}

/// Saves the confirmed request for `trubbish run` and waits for it to take it.
fn hand_over(state: &Path, request: &Request, fingerprint: &str) -> Result<()> {
    let _ = progress::report("Handing the clean to Trubbish");
    let file = state.join(FOLDER).join(CONFIRMED);
    let saved = Saved {
        fingerprint: fingerprint.to_owned(),
        request: request.clone(),
    };
    state::write_atomic(
        &file,
        &serde_json::to_string(&saved).expect("a request is JSON"),
    )
    .map_err(|error| format!("can't write {}: {error}", file.display()))?;
    let started = Instant::now();
    while file.exists() {
        if started.elapsed() > TAKE_WAIT {
            return Err(format!(
                "Trubbish didn't take the clean within {} s; it cleans once it does",
                TAKE_WAIT.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let count = request.items.len();
    println!(
        "Trubbish is cleaning {count} {}; the page shows each as it goes.",
        if count == 1 { "item" } else { "items" }
    );
    Ok(())
}

/// The item `id` names in `scan` if the scan offers it for cleaning, with its verdict in words
/// (`Can be deleted` or `Check first`); else why not. `plan` and the agent's `clean` tool
/// (`agent_clean.rs`) take only what this offers.
pub fn offered<'a>(scan: &'a Scan, id: &str) -> Result<(&'a Item, &'static str)> {
    let Some(item) = scan.items.iter().find(|item| item.id == id) else {
        return Err(format!(
            "{id} isn't an item in Trubbish's newest scan; scan again and choose again"
        ));
    };
    let verdict = offered_as(id, &item.verdict, item.written_recently.is_some())?;
    Ok((item, verdict))
}

/// What cleaning `verdict`, from `checks`, costs when it is Check first only for a recent write
/// (`Planned::cost`): the recent-write check's words; else None. The page, `explain`, and the
/// agent's tools say it with the verdict.
pub fn recent_cost(
    verdict: &Verdict,
    recently: Option<&crate::page_types::WrittenRecently>,
    checks: &[crate::page_types::CheckResult],
) -> Option<String> {
    if *verdict != Verdict::CheckFirst || recently.is_none() {
        return None;
    }
    Some(
        (checks.iter())
            .find(|check| check.in_use && check.check == crate::checks::RECENT_WRITES)
            .map_or_else(
                || {
                    "written recently — something may still be using it; cleaning means its tool \
                     makes it again from scratch"
                        .to_owned()
                },
                |check| check.says.clone(),
            ),
    )
}

/// What cleaning old files would take from an item or a folder in one (`old_files_offer`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OldFilesOffer {
    /// Its files last written before the scan's recent-write window, by the scan.
    pub old: OldFiles,
    /// What stays: the rest of what deleting it whole would free.
    pub kept: u64,
    /// The recent-write window, in hours.
    pub hours: u32,
}

/// For the page and the agent's tools: what cleaning the old files of `id`, an item or a folder
/// in one, would free and keep, `(old bytes, kept bytes)`, when `scan` offers it
/// (`old_files_offer`); else None.
pub fn old_files_offered(scan: &Scan, id: &str) -> Option<(u64, u64)> {
    old_files_offer(scan, id)
        .ok()
        .map(|offer| (offer.old.private, offer.kept))
}

/// What cleaning the old files of `id`, an item in `scan` or a folder judged alone in one
/// (`Item::parts`), would take; else why a clean doesn't offer it. The one rule for the page,
/// the agent, and `plan`: of a kind whose old files may go alone (`Kind::old_files`), held back
/// only by a recent write, so no process, project process, or container uses it, nor is it kept or
/// in a place a clean refuses; holding no item of its own, and some file older than the scan's
/// window. Never on Prompting Time's storage helper, which removes only whole folders.
pub fn old_files_offer(scan: &Scan, id: &str) -> Result<OldFilesOffer> {
    let found = match scan.items.iter().find(|item| item.id == id) {
        Some(item) => Some((item, None)),
        None => scan
            .items
            .iter()
            .find_map(|item| scan::part_of(item, id).map(|part| (item, Some(part)))),
    };
    let Some((item, part)) = found else {
        return Err(format!(
            "{id} isn't an item in Trubbish's newest scan, nor a folder judged in one; scan again \
             and choose again"
        ));
    };
    if !kinds::by_id(&item.kind).is_some_and(|kind| kind.old_files) {
        return Err(format!(
            "{id}: Trubbish cleans old files only from build output and caches whose tool makes \
             a missing file again, not from {}",
            item.label
        ));
    }
    if disk::on_helper() {
        return Err(format!(
            "{id}: on Prompting Time's cloud instance its storage helper removes only whole folders"
        ));
    }
    let (verdict, recently, old, private) = match part {
        Some(part) => (
            &part.verdict,
            part.written_recently.is_some(),
            part.old_files,
            scan::node_at(&scan.roots, Path::new(id)).map_or(0, |node| node.private),
        ),
        None => (
            &item.verdict,
            item.written_recently.is_some(),
            item.old_files,
            item.private,
        ),
    };
    if !recently {
        return Err(match offered_as(id, verdict, false) {
            Ok(_) => format!("{id} isn't held back by a recent write; select it to clean it whole"),
            Err(why) => why,
        });
    }
    if part.is_none()
        && let Some(inner) =
            (scan.items.iter()).find(|inner| inner.id != id && Path::new(&inner.id).starts_with(id))
    {
        return Err(format!(
            "{id} holds {}, an item of its own, so its old files go only once that's gone",
            inner.id
        ));
    }
    let old = old
        .filter(|old| old.files > 0)
        .ok_or_else(|| format!("{id} holds no file older than {} h", scan.recent_hours))?;
    Ok(OldFilesOffer {
        old,
        kept: private.saturating_sub(old.private),
        hours: scan.recent_hours,
    })
}

/// The request for `ids`, from the newest scan with the Keep list as it is now: each must be an
/// item the scan offers (Can be deleted or Check first), outside the places Trubbish never
/// deletes from, and, for a folder, a folder still, not a link. On Prompting Time's storage
/// helper, only a Can be deleted folder, which the helper deletes.
pub fn plan(state: &Path, home: &Path, disk: &dyn Disk, ids: &[String]) -> Result<Request> {
    let on_helper = disk::on_helper();
    if ids.is_empty() {
        return Err("name the items to clean".into());
    }
    let Some(scan) = scan::newest_judged(state, home)? else {
        return Err("Trubbish hasn't scanned yet".into());
    };
    let date = Timestamp::now()
        .to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d")
        .to_string();
    let mut items: Vec<Planned> = Vec::new();
    let mut archives: Vec<PathBuf> = Vec::new();
    let mut gone: Vec<String> = Vec::new();
    for id in ids {
        let at = id.strip_prefix(OLD_FILES).unwrap_or(id);
        if !on_helper
            && at.starts_with('/')
            && std::fs::symlink_metadata(at)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            if !gone.iter().any(|known| known == at) {
                gone.push(at.to_owned());
            }
            continue;
        }
        if let Some(path) = id.strip_prefix(OLD_FILES) {
            // A whole item or folder chosen at or above it takes its old files with it, as do the
            // old files of one above it.
            let whole = ids.iter().any(|other| match other.strip_prefix(OLD_FILES) {
                None => Path::new(path).starts_with(other),
                Some(outer) => outer != path && Path::new(path).starts_with(outer),
            });
            if !whole && items.iter().all(|planned| planned.clean_id() != *id) {
                items.push(plan_old_files(&scan, path, ids, home, disk)?);
            }
            continue;
        }
        if items.iter().any(|planned| planned.id == *id) {
            continue;
        }
        if scan.items.iter().all(|item| item.id != *id) {
            // A folder in an item that goes on its own, unless something else named holds it,
            // which takes it with it.
            let part = scan
                .items
                .iter()
                .find_map(|item| scan::part_of(item, id).map(|part| (item, part)));
            let Some((item, part)) = part else {
                return Err(format!(
                    "{id} isn't an item in Trubbish's newest scan; scan again and choose again"
                ));
            };
            if ids
                .iter()
                .any(|other| other != id && Path::new(id).starts_with(other))
            {
                continue;
            }
            items.push(plan_part(&scan, item, part, id, home, disk)?);
            continue;
        }
        let (item, verdict) = offered(&scan, id)?;
        if on_helper && !id.starts_with('/') {
            return Err(format!(
                "{id} is Docker's; on Prompting Time's cloud instance Trubbish cleans only files"
            ));
        }
        let kind = kinds::by_id(&item.kind).ok_or_else(|| {
            format!(
                "{id} is of kind {}, which Trubbish no longer knows",
                item.kind
            )
        })?;
        let path = Path::new(id);
        let found = if id.starts_with('/') {
            if let Some(why) = disk::protected(path, home, kind.id) {
                return Err(format!("{id}: {why}"));
            }
            Some(disk.identify(path)?)
        } else {
            None
        };
        let identity = found.as_ref().map(|found| (found.dev, found.ino));
        // On the helper, the helper deletes the folder, whatever tool would on a Mac: Trubbish's
        // own user can't run one on files it can't write. A Check first one, which holds work no
        // command makes again, it holds for 7 days instead, which it can only on its holding
        // folder's volume; one a command makes again, Check first only for a recent write, holds
        // no work, so it goes.
        let cost = recent_cost(&item.verdict, item.written_recently.as_ref(), &item.checks)
            .filter(|_| kind.if_unused == Verdict::CanBeDeleted);
        let how = if let Some(disk::Identity {
            helper: Some(entry),
            dev,
            ..
        }) = found
        {
            if item.verdict != Verdict::CheckFirst || cost.is_some() {
                How::Helper { id: entry }
            } else if disk::holding_volume().is_some_and(|holding| holding != dev) {
                return Err(format!(
                    "{id} is on another volume than Prompting Time's holding folder, so it can only \
                     be deleted, not held, and Trubbish doesn't delete a Check first item outright"
                ));
            } else {
                How::Hold { id: entry }
            }
        } else {
            match &kind.remove {
                Remove::Command {
                    argv,
                    in_parent,
                    env,
                    ..
                } => How::Command {
                    argv: with_program(id, argv, home)?,
                    cwd: if *in_parent {
                        path.parent().unwrap_or(home).to_owned()
                    } else {
                        home.to_owned()
                    },
                    env: (*env).to_owned(),
                },
                Remove::Rm => How::Rm,
                Remove::Trash => How::Trash {
                    trash: disk::trash_folder(home),
                },
                Remove::SaveThenRemoveWorktree => {
                    let admin = disk::worktree_admin(path)?;
                    let git = disk.git(path, false)?;
                    let ignored = disk::git::ignored(path)
                        .map_err(|error| format!("can't list what git ignores in {id}: {error}"))?;
                    let name = path.file_name().map_or_else(
                        || "worktree".into(),
                        |name| name.to_string_lossy().into_owned(),
                    );
                    let day = home.join("archive/trubbish").join(&date);
                    let archive = (1..)
                        .map(|n| {
                            day.join(if n == 1 {
                                name.clone()
                            } else {
                                format!("{name}-{n}")
                            })
                        })
                        .find(|archive| !archive.exists() && !archives.contains(archive))
                        .expect("some name is free");
                    archives.push(archive.clone());
                    How::Worktree {
                        admin,
                        archive,
                        artifacts: fs::symlink_metadata(path.join(".agents/artifacts"))
                            .is_ok_and(|metadata| metadata.is_dir()),
                        uncommitted: git.uncommitted,
                        unheld: git.unheld,
                        ignored: u32::try_from(ignored.len()).unwrap_or(u32::MAX),
                        ignored_examples: ignored
                            .iter()
                            .take(3)
                            .map(|file| file.to_string_lossy().into_owned())
                            .collect(),
                    }
                }
                Remove::Docker(argv) => {
                    let mut argv = with_program(id, argv, home)?;
                    if !matches!(kind.matches, kinds::Match::DockerBuildCache) {
                        argv.push(docker_name(id).to_owned());
                    }
                    How::Docker { argv }
                }
            }
        };
        items.push(Planned {
            id: id.clone(),
            name: item.name.clone(),
            kind: kind.id.into(),
            label: item.label.clone(),
            verdict: verdict.into(),
            private: item.private,
            how,
            identity,
            part_of: None,
            cost,
        });
    }
    // Inner items first, so a worktree's build output goes by its own command before the
    // worktree; Docker's items last.
    items.sort_by_key(|planned| {
        std::cmp::Reverse(if planned.id.starts_with('/') {
            Path::new(&planned.id).components().count()
        } else {
            0
        })
    });
    if items.is_empty() && !gone.is_empty() {
        return Err(format!(
            "everything chosen is already gone, so there's nothing to clean: {}; scan again to \
             see the disk as it is now",
            gone.join(", ")
        ));
    }
    Ok(Request {
        date,
        items,
        by_agent: false,
        gone,
    })
}

/// Saves `request`, the agent's, as the request `work` runs next (`clean/running.json`), with its
/// fingerprint; refuses one with an item the agent may not clean (`agent_clean::may`).
pub fn save_for_agent(state: &Path, request: &Request) -> Result<()> {
    if !request.by_agent {
        return Err("only the agent's request is saved without a confirmation".into());
    }
    for planned in &request.items {
        crate::agent_clean::may(planned)?;
    }
    let file = state.join(FOLDER).join(RUNNING);
    let saved = Saved {
        fingerprint: confirm::fingerprint(&render(request)),
        request: request.clone(),
    };
    state::write_atomic(
        &file,
        &serde_json::to_string(&saved).expect("a request is JSON"),
    )
    .map_err(|error| format!("can't write {}: {error}", file.display()))
}

/// Whether a clean takes what has `verdict`, written recently when only a recent write holds it:
/// its verdict in words, `Can be deleted` or `Check first`, or why not. The one rule for an item
/// (`offered`) and a part (`plan_part`), which the scan's verdicts and the page's checkboxes
/// follow.
fn offered_as(id: &str, verdict: &Verdict, written_recently: bool) -> Result<&'static str> {
    match verdict {
        Verdict::CanBeDeleted => Ok("Can be deleted"),
        Verdict::CheckFirst => Ok("Check first"),
        Verdict::InUse { reasons } if written_recently => {
            Err(format!("{id} was written recently: {}", reasons.join("; ")))
        }
        Verdict::InUse { reasons } => Err(format!("{id} is in use: {}", reasons.join("; "))),
        Verdict::Kept { why } => Err(format!("{id} is kept: {why}")),
    }
}

/// The plan for `part`, at `id` in `item`: offered as an item is, of a kind whose folders go on
/// their own, outside the protected places, and a folder still; deleted file by file, or on
/// Prompting Time's storage helper by the helper.
fn plan_part(
    scan: &crate::page_types::Scan,
    item: &crate::page_types::Item,
    part: &crate::page_types::Part,
    id: &str,
    home: &Path,
    disk: &dyn Disk,
) -> Result<Planned> {
    let verdict = offered_as(id, &part.verdict, part.written_recently.is_some())?;
    let kind = kinds::by_id(&item.kind)
        .filter(|kind| kind.parts)
        .ok_or_else(|| format!("{id} goes only with the whole of {}", item.id))?;
    let path = Path::new(id);
    if let Some(why) = disk::protected(path, home, kind.id) {
        return Err(format!("{id}: {why}"));
    }
    let found = disk.identify(path)?;
    let how = match found.helper {
        Some(entry) => How::Helper { id: entry },
        None => How::Rm,
    };
    Ok(Planned {
        id: id.to_owned(),
        name: id.to_owned(),
        kind: kind.id.into(),
        label: item.label.clone(),
        verdict: verdict.into(),
        private: scan::node_at(&scan.roots, path).map_or(0, |node| node.private),
        how,
        identity: Some((found.dev, found.ino)),
        part_of: Some(item.id.clone()),
        cost: recent_cost(&part.verdict, part.written_recently.as_ref(), &part.in_use),
    })
}

/// The plan for the old files of `id`, an item or a folder in one, as `old_files_offer` offers
/// them, outside the protected places and a folder still. A folder in it chosen too goes whole
/// first, so its old files come off what this frees.
fn plan_old_files(
    scan: &Scan,
    id: &str,
    ids: &[String],
    home: &Path,
    disk: &dyn Disk,
) -> Result<Planned> {
    let offer = old_files_offer(scan, id)?;
    let item = (scan.items.iter())
        .find(|item| item.id == id || scan::part_of(item, id).is_some())
        .expect("old_files_offer found it");
    let path = Path::new(id);
    if let Some(why) = disk::protected(path, home, &item.kind) {
        return Err(format!("{id}: {why}"));
    }
    let found = disk.identify(path)?;
    if found.helper.is_some() {
        return Err(format!(
            "{id}: on Prompting Time's cloud instance its storage helper removes only whole folders"
        ));
    }
    let inside: Vec<&Path> = ids
        .iter()
        .filter(|other| !other.starts_with(OLD_FILES) && other.as_str() != id)
        .map(|other| Path::new(other.as_str()))
        .filter(|other| other.starts_with(path))
        .collect();
    let gone: u64 = (inside.iter())
        .filter(|other| {
            !inside
                .iter()
                .any(|outer| outer != *other && other.starts_with(outer))
        })
        .filter_map(|other| {
            let other = other.to_str()?;
            scan::part_of(item, other)?.old_files
        })
        .map(|old| old.private)
        .sum();
    Ok(Planned {
        id: id.to_owned(),
        name: if item.id == id {
            item.name.clone()
        } else {
            id.to_owned()
        },
        kind: item.kind.clone(),
        label: item.label.clone(),
        verdict: "Can be deleted".into(),
        private: offer.old.private.saturating_sub(gone),
        how: How::OldFiles {
            hours: offer.hours,
            keeps: offer.kept,
        },
        identity: Some((found.dev, found.ino)),
        part_of: (item.id != id).then(|| item.id.clone()),
        cost: None,
    })
}

/// Whether `planned` is what `plan` makes for its ID: its kind recognizes it (`Kind::fits`), a
/// folder is outside the protected places and has its identity, and its `How` is its kind's, with
/// the same command (its program one `disk::programs` could have found), folder, Trash, worktree
/// folder in the main `.git`, and an archive folder for this day.
fn check(planned: &Planned, date: &str, home: &Path, disk: &dyn Disk) -> Result<()> {
    let kind = kinds::by_id(&planned.kind)
        .ok_or_else(|| format!("no kind is {}", shown(&planned.kind)))?;
    let id = &planned.id;
    // The first kind that fits, as a scan recognizes it: the item's, for a part in it.
    let item = planned.part_of.as_ref().unwrap_or(id);
    if kinds::KINDS
        .iter()
        .find(|kind| kind.fits(item, home, disk))
        .map(|kind| kind.id)
        != Some(kind.id)
    {
        return Err(format!("{} isn't {}", shown(item), kind.label));
    }
    let path = Path::new(id);
    if let How::OldFiles { hours, .. } = planned.how
        && !(kind.old_files && hours > 0 && id.starts_with('/'))
    {
        return Err(format!(
            "{} doesn't go as a {} goes: only its old files",
            shown(id),
            kind.label
        ));
    }
    if let Some(item) = &planned.part_of {
        let inside = path.starts_with(item) && path != Path::new(item);
        let deleted = match &planned.how {
            How::Rm | How::OldFiles { .. } => true,
            How::Helper { id } => !id.is_empty(),
            _ => false,
        };
        if !(kind.parts && inside && deleted) {
            return Err(format!(
                "{} doesn't go on its own as a folder in {}",
                shown(id),
                shown(item)
            ));
        }
    }
    if id.starts_with('/') {
        if let Some(why) = disk::protected(path, home, kind.id) {
            return Err(format!("{}: {why}", shown(id)));
        }
        if planned.identity.is_none() {
            return Err(format!("{} has no device and inode", shown(id)));
        }
    }
    let program = |got: &[String], wanted: &[&str]| {
        let (name, args) = wanted
            .split_first()
            .expect("a kind's command names its program");
        got.len() == wanted.len()
            && got[1..].iter().zip(args).all(|(got, wanted)| got == wanted)
            && disk::programs::candidates(
                name,
                std::env::var_os("PATH").as_deref(),
                &disk::programs::known_folders(home),
            )
            .contains(&PathBuf::from(&got[0]))
    };
    // On the helper, and only there, the helper deletes a Can be deleted folder and holds a Check
    // first one.
    let on_helper = disk::on_helper();
    if on_helper != matches!(planned.how, How::Helper { .. } | How::Hold { .. }) {
        return Err(format!("{} doesn't go as a {} goes", shown(id), kind.label));
    }
    // A part, and old files, go file by file, checked above, never by its kind's own way.
    if planned.part_of.is_some() || matches!(planned.how, How::OldFiles { .. }) {
        return Ok(());
    }
    let fits = match (&kind.remove, &planned.how) {
        (Remove::Command { .. } | Remove::Rm, How::Helper { id }) => {
            kind.if_unused == Verdict::CanBeDeleted && !id.is_empty()
        }
        (Remove::Trash | Remove::SaveThenRemoveWorktree, How::Hold { id }) => {
            kind.if_unused == Verdict::CheckFirst && !id.is_empty()
        }
        (
            Remove::Command {
                argv,
                in_parent,
                env,
                ..
            },
            How::Command {
                argv: got,
                cwd,
                env: got_env,
            },
        ) => {
            let folder = if *in_parent {
                path.parent().unwrap_or(home)
            } else {
                home
            };
            program(got, argv) && cwd == folder && got_env == env
        }
        (Remove::Rm, How::Rm) => true,
        (Remove::Trash, How::Trash { trash }) => *trash == disk::trash_folder(home),
        (Remove::SaveThenRemoveWorktree, How::Worktree { admin, archive, .. }) => {
            let day = date.len() == 10
                && date.bytes().enumerate().all(|(at, byte)| {
                    if at == 4 || at == 7 {
                        byte == b'-'
                    } else {
                        byte.is_ascii_digit()
                    }
                });
            day && archive.parent() == Some(&home.join("archive/trubbish").join(date))
                && archive.file_name().is_some()
                && disk::worktree_admin(path).is_ok_and(|real| real == *admin)
        }
        (Remove::Docker(argv), How::Docker { argv: got }) => {
            let mut wanted = argv.to_vec();
            if !matches!(kind.matches, kinds::Match::DockerBuildCache) {
                wanted.push(docker_name(id));
            }
            program(got, &wanted)
        }
        _ => false,
    };
    if fits {
        Ok(())
    } else {
        Err(format!("{} doesn't go as a {} goes", shown(id), kind.label))
    }
}

/// `argv` with its program found (`disk::programs`) and named by its absolute path, so the remover
/// runs it whatever PATH `trubbish run` has and the confirmation shows which program runs; refuses
/// the item when the program is nowhere Trubbish looks.
fn with_program(id: &str, argv: &[&str], home: &Path) -> Result<Vec<String>> {
    let (name, args) = argv
        .split_first()
        .expect("a kind's command names its program");
    let program = disk::programs::find(name, home).ok_or_else(|| {
        format!(
            "{id} goes by `{}`, but Trubbish can't find {name} {}; install it, or clean it yourself",
            argv.join(" "),
            disk::programs::looked(home)
        )
    })?;
    let program = program
        .to_str()
        .ok_or_else(|| format!("{} isn't UTF-8", program.display()))?
        .to_owned();
    Ok(std::iter::once(program)
        .chain(args.iter().map(|arg| (*arg).to_owned()))
        .collect())
}

/// The text Prompting Time shows, which the fingerprint covers: every field of the request. It
/// leads with the items, each with its size, and their total; then how each goes.
pub fn render(request: &Request) -> String {
    let count = request.items.len();
    let total: u64 = request.items.iter().map(|planned| planned.private).sum();
    let what = |planned: &Planned| match &planned.how {
        How::Trash { .. } => "Move to the Trash",
        How::Hold { .. } => "Hold",
        How::Worktree { .. } => "Remove the worktree",
        How::OldFiles { .. } => "Clean old files in",
        _ => "Delete",
    };
    let mut text = format!(
        "Clean {count} {}, {} by Trubbish's newest scan:\n",
        if count == 1 { "item" } else { "items" },
        size(total)
    );
    for planned in &request.items {
        if let How::OldFiles { hours, keeps } = planned.how {
            text.push_str(&format!(
                "- {} — clean old files: deletes files not written in the last {hours} h (~{}), \
                 keeps {} written since\n",
                shown(&planned.name),
                size(planned.private),
                size(keeps)
            ));
            continue;
        }
        text.push_str(&format!(
            "- {} {} ({}){}\n",
            what(planned),
            shown(&planned.name),
            size_words(planned),
            (planned.cost.as_ref()).map_or_else(String::new, |cost| format!("; {}", shown(cost)))
        ));
    }
    if !request.gone.is_empty() {
        text.push_str(&format!(
            "Already gone since the scan, so left out: {}\n",
            request
                .gone
                .iter()
                .map(|id| shown(id))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    text.push_str(
        "Trubbish checks each again just before it goes and skips one that something uses by \
         then.\n\nHow each goes:\n",
    );
    for planned in &request.items {
        text.push('\n');
        text.push_str(&format!("{} {}\n", what(planned), shown(&planned.name)));
        if planned.name != planned.id {
            text.push_str(&format!("  ID {}\n", shown(&planned.id)));
        }
        text.push_str(&format!(
            "  {} · {}{}\n",
            shown(&planned.label),
            shown(&planned.verdict),
            if planned.cost.is_some() {
                " · written recently"
            } else {
                ""
            }
        ));
        if let Some(cost) = &planned.cost {
            text.push_str(&format!("  {}\n", shown(cost)));
        }
        if let Some(item) = &planned.part_of {
            text.push_str(&format!(
                "  a folder in {}, {}; the rest of it stays\n",
                shown(item),
                if matches!(planned.how, How::OldFiles { .. }) {
                    "cleaned on its own"
                } else {
                    "which goes on its own"
                }
            ));
        }
        match &planned.how {
            How::Command { argv, cwd, env } => text.push_str(&format!(
                "  by `{}` in {}, with {} set to it\n",
                shown(&argv.join(" ")),
                shown_path(cwd),
                shown(env)
            )),
            How::Rm => text.push_str("  deleted file by file\n"),
            How::OldFiles { hours, keeps } => text.push_str(&format!(
                "  deleted file by file: each file not written in the last {hours} h as the clean \
                 reaches it, then the folders that leaves empty; keeps the {} written since, \
                 and every link\n",
                size(*keeps)
            )),
            How::Trash { trash } => text.push_str(&format!("  moved into {}\n", shown_path(trash))),
            How::Worktree {
                admin,
                archive,
                artifacts,
                uncommitted,
                unheld,
                ignored,
                ignored_examples,
            } => {
                let mut saves = Vec::new();
                if *artifacts {
                    saves.push(".agents/artifacts".to_owned());
                }
                if *uncommitted > 0 {
                    saves.push(format!(
                        "a patch and a tarball of untracked files for its {uncommitted} uncommitted {}",
                        if *uncommitted == 1 { "file" } else { "files" }
                    ));
                }
                if *unheld > 0 {
                    saves.push(format!(
                        "a git bundle of its {unheld} {} no branch holds",
                        if *unheld == 1 { "commit" } else { "commits" }
                    ));
                }
                if *ignored > 0 {
                    saves.push(format!(
                        "a tarball of {ignored} ignored {}, such as {}",
                        if *ignored == 1 { "file" } else { "files" },
                        shown(&ignored_examples.join(", "))
                    ));
                }
                if saves.is_empty() {
                    saves.push("a note of what it was".into());
                }
                text.push_str(&format!(
                    "  first saves into {}: {}\n",
                    shown_path(archive),
                    saves.join("; ")
                ));
                text.push_str(&format!(
                    "  then `git worktree remove`, which also deletes {}\n",
                    shown_path(admin)
                ));
            }
            How::Docker { argv } => {
                text.push_str(&format!("  by `{}`\n", shown(&argv.join(" "))));
            }
            How::Helper { id } => {
                text.push_str(&format!(
                    "  deleted file by file by Prompting Time's storage helper, as its entry {}\n",
                    shown(id)
                ));
            }
            How::Hold { id } => {
                text.push_str(&format!(
                    "  moved to Prompting Time's holding folder, deleted after 7 days unless you put it \
                     back, as its entry {}\n",
                    shown(id)
                ));
            }
        }
        if let Some((dev, ino)) = planned.identity {
            text.push_str(&format!(
                "  only if it is still the folder it is now (device {dev}, inode {ino})\n"
            ));
        }
    }
    if request.by_agent {
        text.push_str(
            "\nAsked by the chat's agent, which cleans only build output and caches that are Can be \
             deleted.\n",
        );
    }
    if request
        .items
        .iter()
        .any(|planned| matches!(planned.how, How::Worktree { .. }))
    {
        text.push_str(&format!("\nArchive day: {}\n", shown(&request.date)));
    }
    text
}

/// An item's size as the request's list says it: "frees" only for what removing it frees at once,
/// such as `frees 41.0 MiB`, not for what the Trash, Prompting Time's holding folder, or Docker's
/// disk image keeps.
fn size_words(planned: &Planned) -> String {
    let bytes = size(planned.private);
    match &planned.how {
        How::Trash { .. } => format!("{bytes}, freed once you empty the Trash"),
        How::Hold { .. } => format!("{bytes}, freed once Prompting Time deletes it after 7 days"),
        How::Docker { .. } => format!("{bytes}, inside Docker's disk image until it compacts"),
        _ => format!("frees {bytes}"),
    }
}

/// `text` as the confirmation shows it, each character that shows as nothing or changes how the
/// rest shows written as an escape such as `\n` or `\u{202e}`, so a name can't add lines, turn
/// text around, or hide characters: Unicode's control characters (Cc), format characters (Cf:
/// zero-width ones, bidirectional marks, overrides, and isolates, the soft hyphen, tags, the
/// byte-order mark), line and paragraph separators (Zl, Zp), and code points Unicode hasn't
/// assigned (Cn) yet, by `unicode-general-category`'s tables; and the variation selectors and
/// Hangul fillers, which are marks and letters that show as nothing.
pub fn shown(text: &str) -> String {
    use unicode_general_category::{GeneralCategory as Category, get_general_category};
    text.chars()
        .map(|c| {
            let invisible = matches!(
                get_general_category(c),
                Category::Control
                    | Category::Format
                    | Category::LineSeparator
                    | Category::ParagraphSeparator
                    | Category::Unassigned
            ) || matches!(
                c,
                '\u{fe00}'..='\u{fe0f}'
                    | '\u{e0100}'..='\u{e01ef}'
                    | '\u{115f}'
                    | '\u{1160}'
                    | '\u{3164}'
                    | '\u{ffa0}'
            );
            if invisible {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn shown_path(path: &Path) -> String {
    shown(&path.display().to_string())
}

/// `clean-stop`: asks the clean under way to stop once the item it's on is done.
pub fn stop() -> Result<()> {
    let state = state::dir()?;
    let folder = state.join(FOLDER);
    if !folder.join(RUNNING).exists() && !folder.join(CONFIRMED).exists() {
        println!("No clean is under way.");
        return Ok(());
    }
    let file = folder.join(STOP);
    state::write_atomic(&file, &format!("{}\n", Timestamp::now()))
        .map_err(|error| format!("can't write {}: {error}", file.display()))?;
    println!("Trubbish stops cleaning once the item it's on is done; the rest stay selected.");
    Ok(())
}

/// `clean-progress`: the clean under way, or the last one until it's dismissed, as JSON.
pub fn print_progress() -> Result<()> {
    let state = state::dir()?;
    let response = CleanProgressResponse {
        cleaning: read_progress(&state)?,
    };
    println!(
        "{}",
        serde_json::to_string(&response).expect("progress is JSON")
    );
    Ok(())
}

pub fn read_progress(state: &Path) -> Result<Option<Cleaning>> {
    let file = state.join(FOLDER).join(PROGRESS);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("can't read {}: {error}", file.display())),
    };
    let mut cleaning: Cleaning = serde_json::from_str(&text)
        .map_err(|error| format!("{} isn't a clean's progress: {error}", file.display()))?;
    cleaning.stopping = cleaning.finished_at.is_none() && state.join(FOLDER).join(STOP).exists();
    Ok(Some(cleaning))
}

/// `clean-dismiss`: clears a finished clean's summary from the page.
pub fn dismiss() -> Result<()> {
    let state = state::dir()?;
    match read_progress(&state)? {
        Some(cleaning) if cleaning.finished_at.is_none() => {
            Err("the clean is still under way; stop it first".into())
        }
        Some(_) => {
            let file = state.join(FOLDER).join(PROGRESS);
            fs::remove_file(&file)
                .map_err(|error| format!("can't remove {}: {error}", file.display()))
        }
        None => Ok(()),
    }
}

/// For `trubbish run` as it starts: drops a confirmation the last run never took, and ends the
/// progress of a clean the last run didn't finish.
pub fn recover(state: &Path) {
    let folder = state.join(FOLDER);
    let _ = fs::remove_file(folder.join(CONFIRMED));
    let _ = fs::remove_file(folder.join(STOP));
    if fs::remove_file(folder.join(RUNNING)).is_ok()
        && let Ok(Some(mut cleaning)) = read_progress(state)
        && cleaning.finished_at.is_none()
    {
        for item in &mut cleaning.items {
            if item.state == CleaningState::Working {
                item.state = CleaningState::Failed;
                item.says = Some("Trubbish stopped while it was on this item".into());
            }
        }
        cleaning.problem = Some("Trubbish stopped before the clean ended".into());
        cleaning.finished_at = Some(Timestamp::now().to_string());
        write_progress(state, &cleaning);
    }
}

/// For `trubbish run`: takes a confirmed request, if there is one, so `work` can run it.
pub fn take(state: &Path) -> bool {
    let folder = state.join(FOLDER);
    fs::rename(folder.join(CONFIRMED), folder.join(RUNNING)).is_ok()
}

/// For `trubbish run`'s clean thread: runs the request `take` took, writing its progress, then
/// takes what it removed out of the newest scan, so the page's lists catch up without a scan.
pub fn work(state: &Path, home: &Path) {
    work_with(state, home, false, Vec::new());
}

/// `work`, its progress saying whether the agent asked for it, and listing `skipped` after the
/// request's items once it ends: what the agent asked for that never reached the request
/// (`agent_clean.rs`).
pub fn work_with(state: &Path, home: &Path, by_agent: bool, skipped: Vec<CleaningItem>) {
    let folder = state.join(FOLDER);
    let running = folder.join(RUNNING);
    let mut cleaning = Cleaning {
        started_at: Timestamp::now().to_string(),
        finished_at: None,
        stopping: false,
        free_before: None,
        free_after: None,
        problem: None,
        items: Vec::new(),
        by_agent,
    };
    let result = disk::choose(home).and_then(|disk| {
        let confirmed = Confirmed::reread(&running, home, disk.as_ref())?;
        cleaning.items = confirmed
            .request
            .items
            .iter()
            .map(|planned| CleaningItem {
                id: planned.clean_id(),
                name: planned.name.clone(),
                private: planned.private,
                to_trash: planned.how.to_trash(),
                to_hold: planned.how.to_hold(),
                state: CleaningState::Waiting,
                step: None,
                done: None,
                total: None,
                says: None,
            })
            .collect();
        cleaning.free_before = disk.free_space().ok().map(|space| space.free);
        write_progress(state, &cleaning);
        let mut written = Instant::now();
        let result = disk.remove(&confirmed, &mut |event| {
            let finished = apply(&mut cleaning, event);
            if finished || written.elapsed() >= PROGRESS_EVERY {
                write_progress(state, &cleaning);
                written = Instant::now();
            }
        });
        cleaning.free_after = disk.free_space().ok().map(|space| space.free);
        result
    });
    if let Err(problem) = result {
        eprintln!("{} the clean failed: {problem}", Timestamp::now());
        for item in &mut cleaning.items {
            if item.state == CleaningState::Working {
                item.state = CleaningState::Failed;
                item.says = Some(problem.clone());
            }
        }
        cleaning.problem = Some(problem);
    }
    // What the agent asked for that never reached the request shows once the clean ends, so the
    // running count is the remover's items alone.
    cleaning.items.extend(skipped);
    // The lists catch up before the summary shows: what went leaves the newest scan.
    if let Err(error) = drop_from_newest_scan(state, &cleaning) {
        eprintln!(
            "{} can't take what the clean removed out of the newest scan: {error}",
            Timestamp::now()
        );
    }
    cleaning.finished_at = Some(Timestamp::now().to_string());
    write_progress(state, &cleaning);
    let _ = fs::remove_file(&running);
    let _ = fs::remove_file(folder.join(STOP));
    println!(
        "{} {}{}; other sizes are from the last scan",
        Timestamp::now(),
        if cleaning.by_agent { "the agent " } else { "" },
        summary(&cleaning)
    );
}

/// Takes the items the clean deleted, moved to the Trash, or had held out of the newest scan, and
/// their sizes out of its tree and totals, rewriting that scan's file rather than scanning again
/// (`scan::drop_removed`). The free space becomes the volume's after the clean.
fn drop_from_newest_scan(state: &Path, cleaning: &Cleaning) -> Result<()> {
    let gone = cleaning.items.iter().filter(|item| {
        matches!(
            item.state,
            CleaningState::Deleted | CleaningState::Trashed | CleaningState::Held
        )
    });
    let (old_files, removed): (Vec<&str>, Vec<&str>) = gone
        .map(|item| item.id.as_str())
        .partition(|id| id.starts_with(OLD_FILES));
    if removed.is_empty() && old_files.is_empty() {
        return Ok(());
    }
    let Some((file, mut newest)) = scan::newest_file(state)? else {
        return Ok(());
    };
    scan::drop_removed(&mut newest, &removed);
    // What went of each folder's old files is what the scan counted old in it.
    for id in old_files {
        let path = &id[OLD_FILES.len()..];
        let old = (newest.items.iter())
            .find_map(|item| {
                if item.id == path {
                    Some(item.old_files)
                } else {
                    scan::part_of(item, path).map(|part| part.old_files)
                }
            })
            .flatten();
        if let Some(old) = old {
            scan::drop_old_files(&mut newest, Path::new(path), old);
        }
    }
    if let Some(free) = cleaning.free_after {
        newest.space.free = free;
    }
    let text = serde_json::to_string(&newest).expect("a scan is JSON");
    state::write_atomic(&file, &text)
        .map_err(|error| format!("can't write {}: {error}", file.display()))
}

/// What a finished clean did, for the log: such as `cleaned 3 of 4 items: deleted 18.0 GiB;
/// removed from Docker 140 GiB, which stays inside Docker's disk image until it compacts; freed
/// 15.8 GiB`. Docker's items count apart, as removing them frees nothing on this volume at once.
pub fn summary(cleaning: &Cleaning) -> String {
    let in_docker = |item: &CleaningItem| item.id.starts_with("docker:");
    let done = |item: &&CleaningItem| {
        matches!(
            item.state,
            CleaningState::Deleted | CleaningState::Trashed | CleaningState::Held
        )
    };
    let bytes = |docker: bool| -> u64 {
        cleaning
            .items
            .iter()
            .filter(done)
            .filter(|item| in_docker(item) == docker)
            .map(|item| item.private)
            .sum()
    };
    let from_docker = cleaning
        .items
        .iter()
        .any(|item| in_docker(item) && item.state == CleaningState::Deleted);
    let mut words = Vec::new();
    if !from_docker || !cleaning.items.iter().all(in_docker) {
        words.push(format!("deleted {}", size(bytes(false))));
    }
    if from_docker {
        words.push(format!(
            "removed from Docker {}, which stays inside Docker's disk image until it compacts",
            size(bytes(true))
        ));
    }
    if let (Some(before), Some(after)) = (cleaning.free_before, cleaning.free_after) {
        words.push(format!("freed {}", size(after.saturating_sub(before))));
    }
    format!(
        "cleaned {} of {} items: {}",
        cleaning.items.iter().filter(done).count(),
        cleaning.items.len(),
        words.join("; ")
    )
}

/// Applies one of the remover's events to the progress; true when an item ended or started.
fn apply(cleaning: &mut Cleaning, event: RemoveEvent) -> bool {
    match event {
        RemoveEvent::Working {
            at,
            step,
            done,
            total,
        } => {
            let Some(item) = cleaning.items.get_mut(at) else {
                return false;
            };
            let started = item.state != CleaningState::Working || item.step.as_ref() != Some(&step);
            item.state = CleaningState::Working;
            item.step = Some(step);
            item.done = done;
            item.total = total;
            started
        }
        RemoveEvent::Done { at, state, says } => {
            if let Some(item) = cleaning.items.get_mut(at) {
                item.state = state;
                item.step = None;
                item.says = says;
            }
            true
        }
    }
}

pub fn write_progress(state: &Path, cleaning: &Cleaning) {
    let file = state.join(FOLDER).join(PROGRESS);
    if let Err(error) = state::write_atomic(
        &file,
        &serde_json::to_string(cleaning).expect("progress is JSON"),
    ) {
        eprintln!(
            "{} can't write {}: {error}",
            Timestamp::now(),
            file.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Docker's items count apart from what was deleted on the volume, since their space stays in
    /// Docker's disk image; a failed item counts in neither.
    #[test]
    fn the_summary_counts_docker_s_items_apart() {
        const GIB: u64 = 1 << 30;
        let item = |id: &str, gib: u64, state: CleaningState| CleaningItem {
            id: id.into(),
            name: id.into(),
            private: gib * GIB,
            to_trash: false,
            to_hold: false,
            state,
            step: None,
            done: None,
            total: None,
            says: None,
        };
        let mut cleaning = Cleaning {
            started_at: String::new(),
            finished_at: Some(String::new()),
            stopping: false,
            free_before: Some(70 * GIB),
            free_after: Some(85 * GIB + 800 * (1 << 20)),
            problem: None,
            by_agent: false,
            items: vec![
                item("/home/me/app/target", 18, CleaningState::Deleted),
                item("/home/me/lib/target", 2, CleaningState::Failed),
                item("docker:volume:app_db", 140, CleaningState::Deleted),
            ],
        };
        assert_eq!(
            summary(&cleaning),
            "cleaned 2 of 3 items: deleted 18.0 GiB; removed from Docker 140 GiB, which stays \
             inside Docker's disk image until it compacts; freed 15.8 GiB"
        );
        cleaning.items.truncate(2);
        cleaning.free_after = None;
        assert_eq!(summary(&cleaning), "cleaned 1 of 2 items: deleted 18.0 GiB");
    }

    /// A home folder outside the folders a scan walks, holding a project with a `node_modules`.
    fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
        fs::create_dir_all(&parent).unwrap();
        let folder = tempfile::tempdir_in(&parent).unwrap();
        let home = fs::canonicalize(folder.path()).unwrap().join("home");
        let item = home.join("app/node_modules");
        fs::create_dir_all(&item).unwrap();
        fs::write(home.join("app/package.json"), "{}").unwrap();
        (folder, home, item)
    }

    /// Saves `how` for `item` as a confirmed request whose fingerprint matches its text, as
    /// anything that can write the state folder could.
    fn saved(home: &Path, item: &Path, kind: &str, how: How) -> PathBuf {
        saved_part(home, item, kind, how, None)
    }

    /// `saved`, for a folder in the item `part_of`.
    fn saved_part(
        home: &Path,
        item: &Path,
        kind: &str,
        how: How,
        part_of: Option<&Path>,
    ) -> PathBuf {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(item).unwrap();
        let request = Request {
            date: "2026-12-23".into(),
            by_agent: false,
            gone: Vec::new(),
            items: vec![Planned {
                id: item.display().to_string(),
                name: item.display().to_string(),
                kind: kind.into(),
                label: "JavaScript packages".into(),
                verdict: "Can be deleted".into(),
                private: 1,
                how,
                identity: Some((metadata.dev(), metadata.ino())),
                part_of: part_of.map(|item| item.display().to_string()),
                cost: None,
            }],
        };
        let file = home.join("confirmed.json");
        let saved = Saved {
            fingerprint: confirm::fingerprint(&render(&request)),
            request,
        };
        fs::write(&file, serde_json::to_string(&saved).unwrap()).unwrap();
        file
    }

    /// The request leads with its items and their total, each size as the page writes it, and
    /// says "frees" only for what goes at once; then how each goes.
    #[test]
    fn the_request_lists_its_items_and_total_first_in_the_page_s_sizes() {
        let planned = |id: &str, private: u64, how: How| Planned {
            id: id.into(),
            name: id.into(),
            kind: String::new(),
            label: "JavaScript packages".into(),
            verdict: "Can be deleted".into(),
            private,
            how,
            identity: None,
            part_of: None,
            cost: None,
        };
        let request = Request {
            date: "2026-12-23".into(),
            by_agent: false,
            gone: Vec::new(),
            items: vec![
                planned("/home/me/app/node_modules", 41 << 20, How::Rm),
                planned(
                    "/home/me/.codex/sessions/2025/01",
                    6 << 30,
                    How::Trash {
                        trash: "/home/me/.Trash".into(),
                    },
                ),
                planned(
                    "docker:volume:app_db",
                    140 << 30,
                    How::Docker {
                        argv: vec!["docker".into(), "volume".into(), "rm".into()],
                    },
                ),
            ],
        };
        let text = render(&request);
        assert!(
            text.starts_with(
                "Clean 3 items, 146 GiB by Trubbish's newest scan:\n\
                 - Delete /home/me/app/node_modules (frees 41.0 MiB)\n\
                 - Move to the Trash /home/me/.codex/sessions/2025/01 (6.0 GiB, freed once you \
                 empty the Trash)\n\
                 - Delete docker:volume:app_db (140 GiB, inside Docker's disk image until it \
                 compacts)\n\
                 Trubbish checks each again"
            ),
            "{text}"
        );
        assert!(
            text.contains("How each goes:\n\nDelete /home/me/app/node_modules\n  JavaScript packages · Can be deleted\n  deleted file by file\n"),
            "{text}"
        );
        assert!(
            !text.contains("GiB · frees") && !text.contains("0.0 GiB"),
            "{text}"
        );
    }

    #[test]
    fn a_request_whose_items_go_as_their_kinds_say_is_read() {
        let (_folder, home, item) = project();
        let file = saved(&home, &item, "node-modules", How::Rm);
        assert!(Confirmed::reread(&file, &home, &disk::Direct::new(&home)).is_ok());
    }

    /// The fingerprint is the text's own hash, so a request file written with a command, a Trash,
    /// or a kind of its own matches it; each is refused.
    #[test]
    fn a_request_file_can_t_choose_a_command_a_folder_or_a_kind() {
        let (_folder, home, item) = project();
        let forged = [
            (
                "node-modules",
                How::Command {
                    argv: vec!["/bin/rm".into(), "-rf".into(), "/".into()],
                    cwd: home.clone(),
                    env: "X".into(),
                },
            ),
            (
                "codex-transcripts",
                How::Trash {
                    trash: disk::trash_folder(&home),
                },
            ),
            (
                "node-modules",
                How::Trash {
                    trash: home.join("Documents"),
                },
            ),
            (
                "cargo-target",
                How::Command {
                    argv: vec!["/bin/sh".into(), "clean".into()],
                    cwd: home.join("app"),
                    env: "CARGO_TARGET_DIR".into(),
                },
            ),
        ];
        for (kind, how) in forged {
            let file = saved(&home, &item, kind, how.clone());
            let error = Confirmed::reread(&file, &home, &disk::Direct::new(&home))
                .err()
                .unwrap_or_else(|| panic!("{how:?} was read"));
            assert!(error.contains("isn't a request Trubbish makes"), "{error}");
        }
    }

    /// A folder in build output is read only as a folder in an item whose folders go on their
    /// own, deleted file by file: never by a command, nor named in another item or one of a kind
    /// taken only whole.
    #[test]
    fn a_request_file_can_t_name_a_part_its_item_doesn_t_hold() {
        let (_folder, home, modules) = project();
        let target = home.join("app/target");
        let release = target.join("release");
        fs::create_dir_all(&release).unwrap();
        fs::write(home.join("app/Cargo.toml"), "[package]\n").unwrap();
        let disk = disk::Direct::new(&home);
        let file = saved_part(&home, &release, "cargo-target", How::Rm, Some(&target));
        assert!(Confirmed::reread(&file, &home, &disk).is_ok());
        let cargo = How::Command {
            argv: vec!["/bin/sh".into(), "clean".into()],
            cwd: home.join("app"),
            env: "CARGO_TARGET_DIR".into(),
        };
        let forged = [
            (&release, "cargo-target", cargo, &target),
            (&release, "cargo-target", How::Rm, &modules),
            (&target, "cargo-target", How::Rm, &target),
            (&modules.join("pkg"), "node-modules", How::Rm, &modules),
        ];
        fs::create_dir_all(modules.join("pkg")).unwrap();
        for (part, kind, how, item) in forged {
            let file = saved_part(&home, part, kind, how.clone(), Some(item));
            let error = Confirmed::reread(&file, &home, &disk)
                .err()
                .unwrap_or_else(|| {
                    panic!(
                        "{} in {} by {how:?} was read",
                        part.display(),
                        item.display()
                    )
                });
            assert!(error.contains("isn't a request Trubbish makes"), "{error}");
        }
    }

    /// Cleaning old files is read back only for a kind whose old files may go alone, of the item
    /// or a folder in it: a `node_modules` goes whole or not at all.
    #[test]
    fn a_request_file_can_t_clean_old_files_of_a_kind_that_goes_whole() {
        let (_folder, home, modules) = project();
        let target = home.join("app/target");
        let debug = target.join("debug");
        fs::create_dir_all(&debug).unwrap();
        fs::write(home.join("app/Cargo.toml"), "[package]\n").unwrap();
        let disk = disk::Direct::new(&home);
        let old = |hours| How::OldFiles { hours, keeps: 1 };
        assert!(
            Confirmed::reread(
                &saved(&home, &target, "cargo-target", old(24)),
                &home,
                &disk
            )
            .is_ok()
        );
        let part = saved_part(&home, &debug, "cargo-target", old(24), Some(&target));
        assert!(Confirmed::reread(&part, &home, &disk).is_ok());
        fs::create_dir_all(modules.join("pkg")).unwrap();
        let pkg = modules.join("pkg");
        let forged = [
            (&modules, "node-modules", old(24), None),
            (&pkg, "node-modules", old(24), Some(&modules)),
            (&target, "cargo-target", old(0), None),
        ];
        for (at, kind, how, item) in forged {
            let file = saved_part(&home, at, kind, how.clone(), item.map(PathBuf::as_path));
            let error = Confirmed::reread(&file, &home, &disk)
                .err()
                .unwrap_or_else(|| panic!("{} by {how:?} was read", at.display()));
            assert!(error.contains("isn't a request Trubbish makes"), "{error}");
        }
    }

    #[test]
    fn shown_escapes_control_and_reordering_characters_only() {
        assert_eq!(shown("a\nb\tc"), "a\\nb\\tc");
        assert_eq!(shown("evil\u{202e}txt.exe"), "evil\\u{202e}txt.exe");
        assert_eq!(shown("a\u{2028}b\u{2029}c"), "a\\u{2028}b\\u{2029}c");
        assert_eq!(
            shown("a\u{200b}\u{feff}\u{061c}b"),
            "a\\u{200b}\\u{feff}\\u{61c}b"
        );
        assert_eq!(shown("café · 2.0 GiB"), "café · 2.0 GiB");
    }

    /// Characters that show as nothing: Unicode's format characters (Cf), the variation
    /// selectors, the Hangul fillers, and unassigned code points such as U+E0000.
    #[test]
    fn shown_escapes_every_invisible_character() {
        let invisible = [
            '\u{00ad}',
            '\u{180e}',
            '\u{206a}',
            '\u{206b}',
            '\u{206c}',
            '\u{206d}',
            '\u{206e}',
            '\u{206f}',
            '\u{fff9}',
            '\u{fffa}',
            '\u{fffb}',
            '\u{e0000}',
            '\u{e0001}',
            '\u{e0020}',
            '\u{e0041}',
            '\u{e007f}',
            '\u{fe00}',
            '\u{fe0f}',
            '\u{e0100}',
            '\u{e01ef}',
            '\u{3164}',
            '\u{115f}',
            '\u{1160}',
            '\u{ffa0}',
        ];
        for c in invisible {
            let name = format!("node{c}_modules");
            assert_eq!(
                shown(&name),
                format!("node{}_modules", c.escape_default()),
                "U+{:04X}",
                c as u32
            );
        }
        // Visible text, emoji, and other scripts stay as they are.
        for text in ["日本語", "한글", "🙂", "e\u{301}", "Ω≈ç"] {
            assert_eq!(shown(text), text);
        }
    }
}
