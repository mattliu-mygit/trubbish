//! The remover: `trubbish remove <request>`, which `Disk::remove` starts in a sandbox made for one
//! confirmed clean (`sandbox.rs`), and which deletes nothing else.
//!
//! It reads the confirmed request itself and checks its fingerprint and that each item goes as its
//! kind in the kinds table says (`Confirmed::reread`), then for
//! each item, in order, until `clean-stop` asks it to stop:
//!
//! - refuses the places Trubbish never deletes from (`protected`);
//! - checks the item's kind's in-use checks again, reading the processes, git, and Docker now,
//!   and skips one something uses, saying what;
//! - opens the item from `/` one folder at a time without following a link, and refuses it unless
//!   it is still the folder of the device and inode Matt confirmed;
//! - removes it as its kind says: the tool's own command, with the tool's folder setting pointed at
//!   the item; deleted file by file through folder handles, never following a link or leaving the
//!   item's volume, each entry's device and inode checked again just before it is unlinked; moved
//!   to the Trash; or, for a worktree, its notes, uncommitted work, and commits no branch holds
//!   saved into `~/archive/trubbish/<day>/<name>/`, then `git worktree remove`.
//!
//! It prints each step and each item's end as one JSON line (`Event`), which `Disk::remove` passes
//! on to the clean's progress.

use std::ffi::{CStr, CString, OsStr};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use eevee_os::spawn::Spawn;
use serde::{Deserialize, Serialize};

use super::{Disk, sandbox};
use crate::checks::{self, Machine, Target};
use crate::clean::{self, Confirmed, How, Planned};
use crate::page_types::{CleaningState, Verdict};
use crate::{Result, kinds, run, scan, settings, state};

/// What the remover reports, one JSON line each on its stdout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Item `at` of the request is under way: what it does now, and how far, in bytes or steps
    /// as the remover counts them, when it can say.
    Working {
        at: usize,
        step: String,
        done: Option<u64>,
        total: Option<u64>,
    },
    /// Item `at` ended.
    Done {
        at: usize,
        state: CleaningState,
        says: Option<String>,
    },
}

/// A tool's command, such as `go clean -modcache` of a 50 GiB module cache, past this is stuck.
const COMMAND_LIMIT: Duration = Duration::from_secs(4 * 60 * 60);
/// git's reads and saves for a worktree.
const GIT_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How often a deletion reports its bytes.
const REPORT_EVERY: Duration = Duration::from_millis(200);

/// The places in a home folder Trubbish never deletes from, whatever a scan or a request says:
/// keys, the Keychains, the folders macOS syncs to iCloud, cloud drives, and Prompting Time's
/// own database and secrets.
const PROTECTED: &[&str] = &[
    ".ssh",
    ".gnupg",
    "Library/Keychains",
    "Library/Mobile Documents",
    "Library/CloudStorage",
    "Library/Application Support/com.promptingtime.desktop",
];

/// The places in a home folder where Trubbish deletes only what a command makes again: an item in
/// one whose kind is Can be deleted when unused, such as a `target/` or a `node_modules`. The
/// place itself, anything holding it, and every other item in it, such as a worktree, a clone, or
/// a transcript, it never deletes.
const BUILD_OUTPUT_ONLY: &[&str] = &["Documents", "Desktop"];

/// Why Trubbish never deletes `path`, an item of the kind whose ID is `kind`, or None: it is the
/// home folder or holds it, is in or holds one of the protected places, is or holds one of the
/// build-output-only places or is in one and not of a kind a command makes again, is in a
/// repository's `.git`, or is outside the folders Trubbish scans. A scan leaves unoffered what
/// this refuses, and `clean --print`, its confirmed run, and the remover refuse it.
pub fn protected(path: &Path, home: &Path, kind: &str) -> Option<String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Some("it isn't a plain absolute path".into());
    }
    if home.starts_with(path) {
        return Some("it is or holds your home folder, which Trubbish never deletes".into());
    }
    for place in PROTECTED.iter().chain(BUILD_OUTPUT_ONLY) {
        let at = home.join(place);
        if at.starts_with(path) || (path.starts_with(&at) && PROTECTED.contains(place)) {
            return Some(format!(
                "it is in or holds {}, which Trubbish never deletes from",
                at.display()
            ));
        }
        if path.starts_with(&at)
            && !kinds::by_id(kind).is_some_and(|kind| kind.if_unused == Verdict::CanBeDeleted)
        {
            return Some(format!(
                "it is in ~/{place}, where Trubbish cleans only build output and caches"
            ));
        }
    }
    if path.components().any(|part| part.as_os_str() == ".git") {
        return Some("it is in a repository's .git, which Trubbish never deletes from".into());
    }
    if !scan::roots(home).iter().any(|root| path.starts_with(root)) {
        return Some("it is outside the folders Trubbish scans".into());
    }
    None
}

/// The Trash a Check first item moves into: `~/.Trash` on macOS; elsewhere the freedesktop.org
/// Trash, `$XDG_DATA_HOME/Trash`, by default `~/.local/share/Trash`.
pub fn trash_folder(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        return home.join(".Trash");
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|data| data.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"))
        .join("Trash")
}

/// The worktree's folder in its main checkout's `.git`, `<.git>/worktrees/<name>`, as its `.git`
/// file names it, with `..` and links resolved: git 2.48's relative worktrees name it such as
/// `../main/.git/worktrees/wt`, which stops resolving once the worktree is gone.
pub fn worktree_admin(worktree: &Path) -> Result<PathBuf> {
    let file = worktree.join(".git");
    let metadata = fs::symlink_metadata(&file)
        .map_err(|error| format!("can't read {}: {error}", file.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} isn't a worktree's .git file", file.display()));
    }
    let text = fs::read_to_string(&file)
        .map_err(|error| format!("can't read {}: {error}", file.display()))?;
    let named = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir: "))
        .ok_or_else(|| format!("{} names no gitdir", file.display()))?;
    let named = worktree.join(named.trim());
    let admin = fs::canonicalize(&named).map_err(|error| {
        format!(
            "{} names {}, which Trubbish can't find: {error}",
            file.display(),
            named.display()
        )
    })?;
    if admin
        .parent()
        .and_then(Path::file_name)
        .is_none_or(|name| name != "worktrees")
    {
        return Err(format!(
            "{} names {}, which isn't in a .git's worktrees folder",
            file.display(),
            admin.display()
        ));
    }
    Ok(admin)
}

/// `Disk::remove` for this machine: makes the folders the remover saves into, which deletes
/// nothing, then starts `trubbish remove` in the request's sandbox and passes on its events.
pub fn sandboxed(
    confirmed: &Confirmed,
    home: &Path,
    progress: &mut dyn FnMut(Event),
) -> Result<()> {
    for planned in &confirmed.request.items {
        let folders: Vec<PathBuf> = match &planned.how {
            How::Worktree { archive, .. } => {
                archive.parent().map(Path::to_owned).into_iter().collect()
            }
            How::Trash { trash } if cfg!(target_os = "macos") => vec![trash.clone()],
            How::Trash { trash } => vec![trash.join("files"), trash.join("info")],
            _ => Vec::new(),
        };
        for folder in folders {
            fs::create_dir_all(&folder)
                .map_err(|error| format!("can't make {}: {error}", folder.display()))?;
        }
    }
    let exe = std::env::current_exe()
        .map_err(|error| format!("can't find Trubbish's own program: {error}"))?;
    let mut command = sandbox::command(&exe, &confirmed.file, &confirmed.request, home)?;
    let mut child = command
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_locked()
        .map_err(|error| format!("can't start the remover: {error}"))?;
    let mut err = child.stderr.take().expect("piped above");
    let reading_err = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = err.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let out = child.stdout.take().expect("piped above");
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        match serde_json::from_str::<Event>(&line) {
            Ok(event) => progress(event),
            Err(_) => eprintln!("the remover said: {line}"),
        }
    }
    let status = child
        .wait()
        .map_err(|error| format!("can't wait for the remover: {error}"))?;
    let err = reading_err.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let last = err
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim_start_matches("trubbish: ").to_owned());
    Err(last.unwrap_or_else(|| format!("the remover ended with {status}")))
}

/// `trubbish remove <request>`: the remover, run only by `Disk::remove`, inside its sandbox.
pub fn child(file: &Path) -> Result<()> {
    if eevee_os::agent::started_by_agent() {
        return Err(
            "a chat's agent started this; only a clean you confirm removes anything".into(),
        );
    }
    let home = run::home()?;
    let disk = super::choose(&home)?;
    let confirmed = Confirmed::reread(file, &home, disk.as_ref())?;
    sandbox::enter(&confirmed.request, &home)?;
    let state = state::dir()?;
    let stop = state.join(clean::FOLDER).join(clean::STOP);
    let recent_hours = settings::load(&state).unwrap_or_default().recent_hours;
    // `trubbish run`, whose scan may hold a folder open in an item as it walks it.
    let parent = std::os::unix::process::parent_id();
    // The folders that held items this clean removed: removing one wrote to its folder, which says
    // nothing of whether anything else uses an item holding it.
    let mut emptied: Vec<PathBuf> = Vec::new();
    for (at, planned) in confirmed.request.items.iter().enumerate() {
        test_gate(at);
        if stop.exists() {
            break;
        }
        emit(&Event::Working {
            at,
            step: "Checking it again".into(),
            done: None,
            total: None,
        });
        let ended = match recheck(
            planned,
            disk.as_ref(),
            &home,
            recent_hours,
            parent,
            &emptied,
        ) {
            Ok(Some(busy)) => Ok((CleaningState::Skipped, Some(busy))),
            Ok(None) => remove_one(at, planned, &home),
            Err(error) => Err(error),
        };
        let (state, says) = ended.unwrap_or_else(|error| (CleaningState::Failed, Some(error)));
        if matches!(state, CleaningState::Deleted | CleaningState::Trashed)
            && let Some(folder) = Path::new(&planned.id).parent()
        {
            emptied.push(folder.to_owned());
        }
        emit(&Event::Done { at, state, says });
    }
    Ok(())
}

fn emit(event: &Event) {
    let mut out = io::stdout().lock();
    let _ = writeln!(
        out,
        "{}",
        serde_json::to_string(event).expect("an event is JSON")
    );
    let _ = out.flush();
}

/// In a debug build, waits before item `at` until `<TRUBBISH_TEST_REMOVE_GATE>/<at>` exists, so a
/// test can change the machine between the confirmation and the item's turn.
pub(super) fn test_gate(at: usize) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(gate) = std::env::var_os("TRUBBISH_TEST_REMOVE_GATE") else {
        return;
    };
    let file = Path::new(&gate).join(at.to_string());
    let started = Instant::now();
    while !file.exists() && started.elapsed() < Duration::from_secs(30) {
        thread::sleep(Duration::from_millis(20));
    }
}

/// Runs the item's kind's checks again on the machine as it is now: why it's in use, or None.
pub(super) fn recheck(
    planned: &Planned,
    disk: &dyn Disk,
    home: &Path,
    recent_hours: u32,
    parent: u32,
    emptied: &[PathBuf],
) -> Result<Option<String>> {
    let kind = kinds::by_id(&planned.kind)
        .ok_or_else(|| format!("Trubbish no longer knows the kind {}", planned.kind))?;
    let docker = if kind
        .checks
        .iter()
        .any(|check| matches!(check, checks::Check::ContainerUses))
    {
        disk.docker()
    } else {
        Ok(None)
    };
    let (target, modified) = if planned.id.starts_with('/') {
        let path = PathBuf::from(&planned.id);
        let mut newest = 0;
        if let Err(error) = disk.walk(&path, &mut |entry| {
            if !emptied.contains(&entry.path) {
                newest = newest.max(entry.mtime);
            }
        }) {
            return Ok(Some(format!("can't read it again: {error}")));
        }
        // A part's project is its item's, as the scan judged it.
        let item = planned.part_of.as_ref().map_or(path.clone(), PathBuf::from);
        let project = match project_of(&item, home, disk) {
            Ok(project) => project,
            Err(error) => return Ok(Some(format!("can't read it again: {error}"))),
        };
        let target = Target::Path {
            project,
            main_checkout: matches!(kind.matches, kinds::Match::GitClone),
            path,
        };
        (target, newest)
    } else {
        let listing = match &docker {
            Ok(Some(docker)) => docker,
            Ok(None) => return Ok(Some("Docker isn't running now".into())),
            Err(error) => return Ok(Some(format!("can't ask Docker: {error}"))),
        };
        let name = clean::docker_name(&planned.id);
        if planned.id.starts_with("docker:volume:") {
            (Target::Volume(name.to_owned()), 0)
        } else if planned.id.starts_with("docker:image:") {
            let Some(image) = listing.images.iter().find(|image| image.id == name) else {
                return Ok(Some("Docker no longer lists it".into()));
            };
            (
                Target::Image {
                    containers: image.containers,
                },
                image.created,
            )
        } else {
            let Some(cache) = &listing.build_cache else {
                return Ok(Some("Docker no longer lists it".into()));
            };
            (
                Target::BuildCache {
                    in_use: cache.in_use,
                },
                cache.last_used,
            )
        }
    };
    let machine = Machine {
        disk,
        holders: disk.holders().map(|holders| holders.without(parent)),
        docker,
        now: jiff::Timestamp::now().as_second(),
        recent_hours,
    };
    // Cleaning old files keeps what was written recently, so a recent write doesn't hold it back;
    // nor does it hold back what a command makes again that Matt confirmed as Check first, which
    // a recent write alone makes it (`checks::judge`). One confirmed as Can be deleted and written
    // since is skipped: he didn't confirm that cost.
    let old_files = matches!(planned.how, How::OldFiles { .. });
    let confirmed_recent =
        planned.verdict == "Check first" && kind.if_unused == Verdict::CanBeDeleted;
    let reasons: Vec<String> = checks::run(kind, &target, modified, &machine)
        .into_iter()
        .filter(|check| check.in_use)
        .filter(|check| !((old_files || confirmed_recent) && check.check == checks::RECENT_WRITES))
        .map(|check| check.says)
        .collect();
    Ok((!reasons.is_empty()).then(|| reasons.join("; ")))
}

/// The project an item belongs to, as the scan finds it (`kinds::Found::project`): the nearest
/// checkout holding it beneath the scanned folder it is in, else the folder holding it. An error
/// when `disk` can't tell whether a folder above it is a checkout.
fn project_of(path: &Path, home: &Path, disk: &dyn Disk) -> Result<PathBuf> {
    let holder = path.parent().unwrap_or(home);
    let roots = scan::roots(home);
    let Some(root) = roots.iter().find(|root| path.starts_with(root)) else {
        return Ok(holder.to_owned());
    };
    for folder in holder
        .ancestors()
        .take_while(|folder| folder != root && folder.starts_with(root))
    {
        if disk.kind_at(&folder.join(".git"))?.is_some() {
            return Ok(folder.to_owned());
        }
    }
    Ok(holder.to_owned())
}

fn remove_one(
    at: usize,
    planned: &Planned,
    home: &Path,
) -> Result<(CleaningState, Option<String>)> {
    let skipped = |why: String| Ok((CleaningState::Skipped, Some(why)));
    if let How::Docker { argv } = &planned.how {
        emit(&Event::Working {
            at,
            step: format!("Running `{}`", argv.join(" ")),
            done: None,
            total: None,
        });
        run_tool(argv, home, None, &[])?;
        return Ok((CleaningState::Deleted, None));
    }
    let path = Path::new(&planned.id);
    if let Some(why) = protected(path, home, &planned.kind) {
        return skipped(format!("refused: {why}"));
    }
    let (parent, name) = match open_parent(path) {
        Ok(opened) => opened,
        Err(why) => return skipped(format!("refused: {why}")),
    };
    let found = match stat_at(&parent, &name) {
        Ok(found) => found,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return skipped("it's gone already".into());
        }
        Err(error) => return Err(format!("can't read it: {error}")),
    };
    if is_link(&found) {
        return skipped(
            "refused: it's a link now, which Trubbish never follows; nothing was removed".into(),
        );
    }
    if Some(identity(&found)) != planned.identity || !is_dir(&found) {
        return skipped(format!(
            "refused: it isn't the folder you confirmed any more (device {}, inode {} now); nothing was removed",
            found.st_dev, found.st_ino
        ));
    }
    match &planned.how {
        How::Rm => {
            rm(at, &parent, &name, &found, path)?;
            Ok((CleaningState::Deleted, None))
        }
        How::OldFiles { hours, .. } => {
            let kept = old_files(at, &parent, &name, &found, path, *hours)?;
            Ok((CleaningState::Deleted, Some(kept)))
        }
        How::Command { argv, cwd, env } => {
            emit(&Event::Working {
                at,
                step: format!("Running `{}`", argv.join(" ")),
                done: None,
                total: None,
            });
            drop(open_dir(cwd)?);
            let also = match kinds::by_id(&planned.kind).map(|kind| &kind.remove) {
                Some(kinds::Remove::Command { also, .. }) => *also,
                _ => &[],
            };
            run_tool(argv, cwd, Some((env, path)), also)?;
            Ok((CleaningState::Deleted, None))
        }
        How::Trash { trash } => {
            emit(&Event::Working {
                at,
                step: "Moving it to the Trash".into(),
                done: None,
                total: None,
            });
            let moved = move_to_trash(&parent, &name, &found, path, trash)?;
            Ok((
                CleaningState::Trashed,
                Some(format!("in {}", moved.display())),
            ))
        }
        How::Worktree { admin, archive, .. } => {
            let saved = worktree(at, path, admin, archive, &parent, &name, &found)?;
            Ok((CleaningState::Deleted, Some(saved)))
        }
        How::Docker { .. } => unreachable!("handled above"),
        How::Helper { .. } | How::Hold { .. } => Err(
            "only Prompting Time's storage helper removes this item, and it isn't here; nothing was removed"
                .into(),
        ),
    }
}

/// Runs a tool's command, its program by the absolute path the request names, with `env` naming
/// the item's path and the kind's `also` variables set, for what it prints.
fn run_tool(
    argv: &[String],
    cwd: &Path,
    env: Option<(&String, &Path)>,
    also: &[(&str, &str)],
) -> Result<String> {
    let (program, args) = argv.split_first().ok_or("the command is empty")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .envs(also.iter().copied());
    if let Some((name, path)) = env {
        command.env(name, path);
    }
    super::command::stdout(command, COMMAND_LIMIT)
}

fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    super::command::stdout(command, GIT_LIMIT)
}

/// Saves what a worktree holds that nothing can make again, then removes it with git.
fn worktree(
    at: usize,
    path: &Path,
    admin: &Path,
    archive: &Path,
    parent: &Fd,
    name: &CStr,
    found: &libc::stat,
) -> Result<String> {
    if worktree_admin(path)? != admin {
        return Err(format!(
            "its .git no longer names {}, so Trubbish leaves it",
            admin.display()
        ));
    }
    // What it holds now, which may be more than when you confirmed.
    let artifacts = path.join(".agents/artifacts");
    let artifacts = fs::symlink_metadata(&artifacts).is_ok_and(|metadata| metadata.is_dir());
    let dirty = !git(path, &["status", "--porcelain", "--untracked-files=normal"])?
        .trim()
        .is_empty();
    let unheld: u32 = git(
        path,
        &[
            "rev-list",
            "--count",
            "HEAD",
            "--not",
            "--branches",
            "--remotes",
        ],
    )?
    .trim()
    .parse()
    .map_err(|error| format!("git's count of commits no branch holds isn't a number: {error}"))?;
    // What git ignores, such as `.env`, which `git worktree remove` deletes too; less build
    // output, which a build makes again.
    let ignored = super::git::ignored(path)?;
    let total = 2
        + u64::from(artifacts)
        + 2 * u64::from(dirty)
        + u64::from(!ignored.is_empty())
        + u64::from(unheld > 0);
    let mut done = 0;
    let mut step = |words: &str| {
        emit(&Event::Working {
            at,
            step: words.into(),
            done: Some(done),
            total: Some(total),
        });
        done += 1;
    };
    step("Making its archive folder");
    fs::create_dir(archive)
        .map_err(|error| format!("can't make {}: {error}", archive.display()))?;
    let mut saved = Vec::new();
    if artifacts {
        step("Saving .agents/artifacts");
        let mut copy = Command::new("/bin/cp");
        copy.arg("-RP")
            .arg(path.join(".agents/artifacts"))
            .arg(archive.join("artifacts"));
        super::command::stdout(copy, GIT_LIMIT)?;
        saved.push("artifacts/");
    }
    if dirty {
        step("Saving the uncommitted work as a patch");
        let patch = archive.join("uncommitted.patch");
        git(
            path,
            &[
                "diff",
                "HEAD",
                "--binary",
                &format!("--output={}", patch.display()),
            ],
        )?;
        saved.push("uncommitted.patch");
        step("Saving the untracked files");
        let untracked = git(path, &["ls-files", "--others", "--exclude-standard", "-z"])?;
        if !untracked.is_empty() {
            tarball(path, archive, "untracked", untracked.as_bytes())?;
            saved.push("untracked.tar.gz");
        }
    }
    if !ignored.is_empty() {
        step("Saving the files git ignores");
        let list: Vec<u8> = ignored
            .iter()
            .flat_map(|file| file.as_bytes().iter().copied().chain([0]))
            .collect();
        tarball(path, archive, "ignored", &list)?;
        saved.push("ignored.tar.gz");
    }
    if unheld > 0 {
        step("Saving the commits no branch holds");
        let bundle = archive.join("unheld-commits.bundle");
        git(
            path,
            &[
                "bundle",
                "create",
                &bundle.display().to_string(),
                "HEAD",
                "--not",
                "--branches",
                "--remotes",
            ],
        )?;
        saved.push("unheld-commits.bundle");
    }
    let head = git(path, &["rev-parse", "HEAD"])?.trim().to_owned();
    let branch = git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map(|branch| branch.trim().to_owned())
        .unwrap_or_else(|_| "none (detached)".into());
    let note = archive.join("README.txt");
    let mut restore =
        format!("To restore: `git worktree add <folder> {head}` in the repository.\n");
    if dirty {
        restore.push_str("In it, `git apply <this folder>/uncommitted.patch`");
        if saved.contains(&"untracked.tar.gz") {
            restore.push_str(" and `tar -xzf <this folder>/untracked.tar.gz`");
        }
        restore.push_str(".\n");
    }
    if !ignored.is_empty() {
        restore.push_str(
            "In it, `tar -xzf <this folder>/ignored.tar.gz` brings back what git ignored.\n",
        );
    }
    if unheld > 0 {
        restore.push_str(
            "`git fetch <this folder>/unheld-commits.bundle HEAD:refs/heads/<name>` brings back the commits no branch held.\n",
        );
    }
    fs::write(
        &note,
        format!(
            "Trubbish removed the git worktree {} after saving this.\n\
             HEAD was {head}, on branch {branch}; its repository's .git is {}.\n\
             Saved: {}.\n{restore}",
            path.display(),
            admin
                .parent()
                .and_then(Path::parent)
                .unwrap_or(admin)
                .display(),
            if saved.is_empty() {
                "nothing but this note".into()
            } else {
                saved.join(", ")
            }
        ),
    )
    .map_err(|error| format!("can't write {}: {error}", note.display()))?;
    step("Removing the worktree");
    if identity(&stat_at(parent, name).map_err(|error| format!("can't read it: {error}"))?)
        != identity(found)
    {
        return Err("it changed while Trubbish saved it, so Trubbish leaves it".into());
    }
    let common = admin
        .parent()
        .and_then(Path::parent)
        .ok_or("its .git has no worktrees folder")?;
    let mut remove = Command::new("git");
    remove
        .arg(format!("--git-dir={}", common.display()))
        .args(["worktree", "remove"]);
    if dirty {
        // Its changes and untracked files are saved above.
        remove.arg("--force");
    }
    remove.arg(path).env("GIT_TERMINAL_PROMPT", "0");
    super::command::stdout(remove, GIT_LIMIT)?;
    Ok(format!("saved into {}", archive.display()))
}

/// Saves the entries `list` names (NUL-separated, relative to `folder`) into
/// `<archive>/<name>.tar.gz`, beside the list as `<name>-files.txt`.
fn tarball(folder: &Path, archive: &Path, name: &str, list: &[u8]) -> Result<()> {
    let names = archive.join(format!("{name}-files.txt"));
    fs::write(&names, list).map_err(|error| format!("can't write {}: {error}", names.display()))?;
    let mut tar = Command::new("tar");
    if cfg!(target_os = "macos") {
        tar.arg("--no-mac-metadata");
    }
    tar.arg("-czf")
        .arg(archive.join(format!("{name}.tar.gz")))
        .arg("-C")
        .arg(folder)
        .arg("--null")
        .arg("-T")
        .arg(&names);
    super::command::stdout(tar, GIT_LIMIT)?;
    Ok(())
}

/// Moves the folder `name` in `parent` into the Trash, under a name no entry there has, never
/// replacing one; returns where it went.
fn move_to_trash(
    parent: &Fd,
    name: &CStr,
    found: &libc::stat,
    path: &Path,
    trash: &Path,
) -> Result<PathBuf> {
    let files = if cfg!(target_os = "macos") {
        trash.to_owned()
    } else {
        trash.join("files")
    };
    let into = open_dir(&files)?;
    // The freedesktop.org Trash keeps where each entry came from and when beside it, in
    // `info/<name>.trashinfo`.
    let info = (!cfg!(target_os = "macos")).then(|| trash.join("info"));
    let (chosen, info) = trash_name(&into, info.as_deref(), name.to_bytes())?;
    let moved = (|| {
        if let Some((note, _)) = &info {
            let mut note = note;
            let when = jiff::Timestamp::now()
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%dT%H:%M:%S")
                .to_string();
            write!(
                note,
                "[Trash Info]\nPath={}\nDeletionDate={when}\n",
                percent_encode(path)
            )
            .map_err(|error| format!("can't write the Trash's note of it: {error}"))?;
        }
        let now = stat_at(parent, name).map_err(|error| format!("can't read it: {error}"))?;
        if identity(&now) != identity(found) {
            return Err("it changed just before the move, so Trubbish leaves it".to_owned());
        }
        rename_new(parent, name, &into, &chosen)
            .map_err(|error| format!("can't move it to the Trash: {error}"))
    })();
    if let Err(error) = moved {
        if let Some((_, note)) = &info {
            let _ = fs::remove_file(note);
        }
        return Err(error);
    }
    Ok(files.join(OsStr::from_bytes(chosen.to_bytes())))
}

/// The longest name an entry in a folder may have, in bytes.
const NAME_MAX: usize = 255;

/// A name for an entry moving into the Trash folder `into`, from its own name `base`: `base`,
/// else `base 2`, `base 3`, …, cut short so the name fits. With `info`, the freedesktop.org
/// Trash's `info` folder, the name must also have no `<name>.trashinfo` there, which this creates
/// (`create_new`, so a leftover one is skipped, not replaced) and returns open with its path.
fn trash_name(
    into: &Fd,
    info: Option<&Path>,
    base: &[u8],
) -> Result<(CString, Option<(fs::File, PathBuf)>)> {
    const INFO: &str = ".trashinfo";
    let room = NAME_MAX - " 999".len() - if info.is_some() { INFO.len() } else { 0 };
    let mut cut = base.len().min(room);
    // Cut at a character's start, for a name that is UTF-8.
    if let Ok(text) = std::str::from_utf8(base) {
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
    }
    let base = &base[..cut];
    for n in 1..1000 {
        let mut candidate = base.to_vec();
        if n > 1 {
            candidate.extend(format!(" {n}").bytes());
        }
        let c = CString::new(candidate).map_err(|_| "a name holds a NUL")?;
        match stat_at(into, &c) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => continue,
            Err(error) => return Err(format!("can't read the Trash: {error}")),
        }
        let Some(info) = info else {
            return Ok((c, None));
        };
        let note = info.join(OsStr::from_bytes(&[c.to_bytes(), INFO.as_bytes()].concat()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&note)
        {
            Ok(file) => return Ok((c, Some((file, note)))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("can't write {}: {error}", note.display())),
        }
    }
    Err("the Trash holds 999 items of this name".into())
}

fn percent_encode(path: &Path) -> String {
    path.as_os_str()
        .as_bytes()
        .iter()
        .map(|&byte| {
            if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// Deletes the folder `name` in `parent` and everything in it, reporting the bytes deleted of
/// the bytes it found first. It refuses a folder that is a repository's main checkout, holding
/// its `.git`, and anything on another volume, before deleting anything.
fn rm(at: usize, parent: &Fd, name: &CStr, found: &libc::stat, path: &Path) -> Result<()> {
    let folder = open_dir_at(parent, name).map_err(|error| format!("can't open it: {error}"))?;
    if identity(&fstat(&folder).map_err(|error| format!("can't read it: {error}"))?)
        != identity(found)
    {
        return Err("it changed as Trubbish opened it, so Trubbish leaves it".into());
    }
    let git = CString::new(".git").expect("no NUL");
    if stat_at(&folder, &git).is_ok_and(|git| is_dir(&git)) {
        return Err(format!(
            "it holds a repository's .git, which Trubbish never deletes: {}",
            path.join(".git").display()
        ));
    }
    emit(&Event::Working {
        at,
        step: "Measuring it".into(),
        done: None,
        total: None,
    });
    let mut total = 0;
    walk(&folder, found, path, &mut |entry| {
        if let Entry::File { found, .. } = entry {
            total += found.st_blocks as u64 * 512;
        }
        Ok(())
    })?;
    let mut done = 0;
    let mut reported = Instant::now();
    let mut report = |done: u64, last: bool| {
        if last || reported.elapsed() >= REPORT_EVERY {
            emit(&Event::Working {
                at,
                step: "Deleting".into(),
                done: Some(done.min(total)),
                total: Some(total),
            });
            reported = Instant::now();
        }
    };
    report(0, true);
    walk(&folder, found, path, &mut |entry| {
        let (folder, name, found, path, dir) = match entry {
            Entry::File {
                folder,
                name,
                found,
                path,
            } => (folder, name, found, path, false),
            Entry::Emptied {
                folder,
                name,
                found,
                path,
            } => (folder, name, found, path, true),
        };
        unlink_checked(folder, name, found, dir)
            .map_err(|error| format!("can't delete {}: {error}", path.display()))?;
        if !dir {
            done += found.st_blocks as u64 * 512;
            report(done, false);
        }
        Ok(())
    })?;
    report(done, true);
    drop(folder);
    unlink_checked(parent, name, found, true)
        .map_err(|error| format!("can't delete {}: {error}", path.display()))
}

/// Deletes each file in the folder `name` in `parent` (at `path`, with stat `found`) last written
/// more than `hours` ago, counted back from now, then each folder that leaves empty, reporting the
/// bytes deleted of the bytes it found old first; the folder itself stays. It deletes only regular
/// files, never a link, reads each file's last write again just before unlinking it, and refuses
/// a folder holding a checkout's `.git` anywhere in it, and anything on another volume, before
/// deleting anything. Says how many files it deleted and kept.
fn old_files(
    at: usize,
    parent: &Fd,
    name: &CStr,
    found: &libc::stat,
    path: &Path,
    hours: u32,
) -> Result<String> {
    let folder = open_dir_at(parent, name).map_err(|error| format!("can't open it: {error}"))?;
    if identity(&fstat(&folder).map_err(|error| format!("can't read it: {error}"))?)
        != identity(found)
    {
        return Err("it changed as Trubbish opened it, so Trubbish leaves it".into());
    }
    let cutoff = jiff::Timestamp::now().as_second() - i64::from(hours) * 3600;
    // Cargo writes `CACHEDIR.TAG` only when it makes `target/`, and backup tools read it to skip
    // the folder, so it stays however old it is.
    let old = |name: &CStr, found: &libc::stat| {
        is_file(found) && modified(found) < cutoff && name.to_bytes() != b"CACHEDIR.TAG"
    };
    emit(&Event::Working {
        at,
        step: "Measuring its old files".into(),
        done: None,
        total: None,
    });
    let mut total = 0;
    walk(&folder, found, path, &mut |entry| {
        let (name, found, path) = match entry {
            Entry::File {
                name, found, path, ..
            }
            | Entry::Emptied {
                name, found, path, ..
            } => (name, found, path),
        };
        if name.to_bytes() == b".git" {
            return Err(format!(
                "it holds a checkout, {}, which Trubbish never cleans old files from; nothing \
                 was removed",
                path.parent().unwrap_or(path).display()
            ));
        }
        if old(name, found) {
            total += found.st_blocks as u64 * 512;
        }
        Ok(())
    })?;
    let mut done = 0;
    let (mut deleted, mut kept) = (0u64, 0u64);
    // The folders something was deleted in, which may be left empty.
    let mut emptied: Vec<PathBuf> = Vec::new();
    let mut reported = Instant::now();
    let mut report = |done: u64, last: bool| {
        if last || reported.elapsed() >= REPORT_EVERY {
            emit(&Event::Working {
                at,
                step: "Deleting its old files".into(),
                done: Some(done.min(total)),
                total: Some(total),
            });
            reported = Instant::now();
        }
    };
    report(0, true);
    walk(&folder, found, path, &mut |entry| {
        match entry {
            Entry::File {
                folder,
                name,
                found,
                path,
            } => {
                if !is_file(found) {
                    return Ok(());
                }
                if !old(name, found)
                    || !unlink_old(folder, name, found, cutoff)
                        .map_err(|error| format!("can't delete {}: {error}", path.display()))?
                {
                    kept += 1;
                    return Ok(());
                }
                deleted += 1;
                done += found.st_blocks as u64 * 512;
                report(done, false);
                if let Some(holder) = path.parent()
                    && !emptied.iter().any(|folder| folder == holder)
                {
                    emptied.push(holder.to_owned());
                }
            }
            Entry::Emptied {
                folder,
                name,
                found,
                path,
            } => {
                if !emptied.iter().any(|folder| folder == path) {
                    return Ok(());
                }
                emptied.retain(|folder| folder != path);
                match unlink_checked(folder, name, found, true) {
                    Ok(()) => {
                        if let Some(holder) = path.parent() {
                            emptied.push(holder.to_owned());
                        }
                    }
                    // It holds what was written since, or a link.
                    Err(error)
                        if matches!(error.raw_os_error(), Some(libc::ENOTEMPTY | libc::EEXIST)) => {
                    }
                    Err(error) => {
                        return Err(format!("can't delete {}: {error}", path.display()));
                    }
                }
            }
        }
        Ok(())
    })?;
    report(done, true);
    let files = |n: u64| format!("{n} {}", if n == 1 { "file" } else { "files" });
    Ok(format!(
        "deleted {} not written in the last {hours} h; kept {} written since",
        files(deleted),
        files(kept)
    ))
}

/// Unlinks the file `name` in `folder` if it still has `found`'s device and inode and is still a
/// file last written before `cutoff`: true when it did, false when it was written since.
fn unlink_old(folder: &Fd, name: &CStr, found: &libc::stat, cutoff: i64) -> io::Result<bool> {
    let now = stat_at(folder, name)?;
    if identity(&now) != identity(found) || !is_file(&now) {
        return Err(io::Error::other(
            "it was replaced just before deleting it, so Trubbish left it",
        ));
    }
    if modified(&now) >= cutoff {
        return Ok(false);
    }
    // SAFETY: `folder` is an open folder and `name` a NUL-terminated name.
    if unsafe { libc::unlinkat(folder.0, name.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

fn is_file(found: &libc::stat) -> bool {
    found.st_mode & libc::S_IFMT == libc::S_IFREG
}

/// When the file was last written, seconds since 1970.
#[allow(clippy::unnecessary_cast)]
fn modified(found: &libc::stat) -> i64 {
    found.st_mtime as i64
}

/// What `walk` meets: a file, link, or other entry that isn't a folder, in the open `folder`; or a
/// folder it has walked all of, in the open folder holding it.
enum Entry<'a> {
    File {
        folder: &'a Fd,
        name: &'a CStr,
        found: &'a libc::stat,
        path: &'a Path,
    },
    Emptied {
        folder: &'a Fd,
        name: &'a CStr,
        found: &'a libc::stat,
        path: &'a Path,
    },
}

/// A folder `walk` is in: its name in the folder above, its stat, and the names in it it hasn't
/// taken yet.
struct Level {
    name: CString,
    found: libc::stat,
    left: Vec<CString>,
}

/// Calls `visit` with everything beneath `folder` (at `path`, with stat `top`): each entry that
/// isn't a folder, then each folder once everything in it was visited, so `visit` may delete them
/// in turn. It never follows a link and refuses a folder of another volume. It keeps a stack of
/// names rather than calling itself, and only the folder it is in open: it goes back up through
/// `..`, which must have the device and inode of the folder it came down from, so neither a tree
/// thousands of folders deep nor the open-files limit stops it.
fn walk(
    folder: &Fd,
    top: &libc::stat,
    path: &Path,
    visit: &mut dyn FnMut(Entry) -> Result<()>,
) -> Result<()> {
    let list = |folder: &Fd, path: &Path| {
        names(folder).map_err(|error| format!("can't list {}: {error}", path.display()))
    };
    let mut here =
        dup(folder).map_err(|error| format!("can't open {}: {error}", path.display()))?;
    let mut at = path.to_owned();
    let mut levels = vec![Level {
        name: CString::default(),
        found: *top,
        left: list(&here, &at)?,
    }];
    loop {
        let level = levels.last_mut().expect("the walk is in a folder");
        if let Some(name) = level.left.pop() {
            let inner = at.join(OsStr::from_bytes(name.to_bytes()));
            let found = stat_at(&here, &name)
                .map_err(|error| format!("can't read {}: {error}", inner.display()))?;
            if !is_dir(&found) {
                visit(Entry::File {
                    folder: &here,
                    name: &name,
                    found: &found,
                    path: &inner,
                })?;
                continue;
            }
            if found.st_dev != top.st_dev {
                return Err(format!(
                    "{} is another volume, which Trubbish never crosses into",
                    inner.display()
                ));
            }
            let opened = open_dir_at(&here, &name)
                .map_err(|error| format!("can't open {}: {error}", inner.display()))?;
            if identity(&fstat(&opened).map_err(|error| error.to_string())?) != identity(&found) {
                return Err(format!("{} changed as Trubbish opened it", inner.display()));
            }
            let left = list(&opened, &inner)?;
            levels.push(Level { name, found, left });
            here = opened;
            at = inner;
            continue;
        }
        let done = levels.pop().expect("the walk is in a folder");
        let Some(above) = levels.last() else {
            return Ok(());
        };
        let up = open_dir_at(&here, c"..")
            .map_err(|error| format!("can't go back up from {}: {error}", at.display()))?;
        if identity(&fstat(&up).map_err(|error| error.to_string())?) != identity(&above.found) {
            return Err(format!(
                "{} moved while Trubbish was in it, so Trubbish leaves the rest",
                at.display()
            ));
        }
        here = up;
        let emptied = at.clone();
        at.pop();
        visit(Entry::Emptied {
            folder: &here,
            name: &done.name,
            found: &done.found,
            path: &emptied,
        })?;
    }
}

fn dup(fd: &Fd) -> io::Result<Fd> {
    // SAFETY: duplicates a descriptor this process holds.
    let copy = unsafe { libc::fcntl(fd.0, libc::F_DUPFD_CLOEXEC, 0) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Fd(copy))
}

/// Unlinks `name` in `folder` if it still has `found`'s device and inode.
fn unlink_checked(folder: &Fd, name: &CStr, found: &libc::stat, dir: bool) -> io::Result<()> {
    let now = stat_at(folder, name)?;
    if identity(&now) != identity(found) {
        return Err(io::Error::other(
            "it was replaced just before deleting it, so Trubbish left it",
        ));
    }
    let flags = if dir { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: `folder` is an open folder and `name` a NUL-terminated name.
    if unsafe { libc::unlinkat(folder.0, name.as_ptr(), flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// An open file descriptor, closed when dropped.
struct Fd(libc::c_int);

impl Drop for Fd {
    fn drop(&mut self) {
        // SAFETY: this owns the descriptor.
        unsafe { libc::close(self.0) };
    }
}

// st_dev is i32 on macOS and u64 on Linux.
#[allow(clippy::unnecessary_cast)]
fn identity(found: &libc::stat) -> (u64, u64) {
    (found.st_dev as u64, found.st_ino as u64)
}

fn is_dir(found: &libc::stat) -> bool {
    found.st_mode & libc::S_IFMT == libc::S_IFDIR
}

fn is_link(found: &libc::stat) -> bool {
    found.st_mode & libc::S_IFMT == libc::S_IFLNK
}

fn open_dir_at(folder: &Fd, name: &CStr) -> io::Result<Fd> {
    // SAFETY: a NUL-terminated name, relative to an open folder.
    let fd = unsafe {
        libc::openat(
            folder.0,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Fd(fd))
}

fn stat_at(folder: &Fd, name: &CStr) -> io::Result<libc::stat> {
    let mut found = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `found` is written by fstatat on success.
    if unsafe {
        libc::fstatat(
            folder.0,
            name.as_ptr(),
            found.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat succeeded.
    Ok(unsafe { found.assume_init() })
}

fn fstat(fd: &Fd) -> io::Result<libc::stat> {
    let mut found = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `found` is written by fstat on success.
    if unsafe { libc::fstat(fd.0, found.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstat succeeded.
    Ok(unsafe { found.assume_init() })
}

/// The names in `folder`, less `.` and `..`.
fn names(folder: &Fd) -> io::Result<Vec<CString>> {
    // SAFETY: fdopendir takes over the duplicate, and closedir closes it.
    unsafe {
        let copy = libc::dup(folder.0);
        if copy < 0 {
            return Err(io::Error::last_os_error());
        }
        let dir = libc::fdopendir(copy);
        if dir.is_null() {
            let error = io::Error::last_os_error();
            libc::close(copy);
            return Err(error);
        }
        libc::rewinddir(dir);
        let mut names = Vec::new();
        loop {
            *errno() = 0;
            let entry = libc::readdir(dir);
            if entry.is_null() {
                let code = *errno();
                libc::closedir(dir);
                if code != 0 {
                    return Err(io::Error::from_raw_os_error(code));
                }
                return Ok(names);
            }
            let name = CStr::from_ptr((*entry).d_name.as_ptr());
            if name.to_bytes() != b"." && name.to_bytes() != b".." {
                names.push(name.to_owned());
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn errno() -> *mut libc::c_int {
    // SAFETY: the calling thread's errno.
    unsafe { libc::__error() }
}

#[cfg(not(target_os = "macos"))]
fn errno() -> *mut libc::c_int {
    // SAFETY: the calling thread's errno.
    unsafe { libc::__errno_location() }
}

/// Opens the folder holding `path`, one folder at a time from `/`, refusing a link anywhere on
/// the way; returns it and `path`'s last name.
fn open_parent(path: &Path) -> Result<(Fd, CString)> {
    let names: Vec<&OsStr> = path
        .components()
        .map(|part| match part {
            Component::RootDir => Ok(None),
            Component::Normal(name) => Ok(Some(name)),
            _ => Err(format!("{} isn't a plain absolute path", path.display())),
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    let (last, folders) = names
        .split_last()
        .ok_or_else(|| format!("{} is the root folder", path.display()))?;
    let root = CString::new("/").expect("no NUL");
    // SAFETY: a NUL-terminated path.
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(format!("can't open /: {}", io::Error::last_os_error()));
    }
    let mut folder = Fd(fd);
    let mut so_far = PathBuf::from("/");
    for name in folders {
        so_far.push(name);
        let c = CString::new(name.as_bytes()).map_err(|_| "a name holds a NUL")?;
        folder = open_dir_at(&folder, &c).map_err(|error| {
            if matches!(
                error.raw_os_error(),
                Some(libc::ELOOP) | Some(libc::ENOTDIR)
            ) {
                format!(
                    "{} is a link or not a folder, and Trubbish never follows a link",
                    so_far.display()
                )
            } else {
                format!("can't open {}: {error}", so_far.display())
            }
        })?;
    }
    let last = CString::new(last.as_bytes()).map_err(|_| "a name holds a NUL")?;
    Ok((folder, last))
}

/// Opens the folder at `path` as `open_parent` does, refusing a link at its end too.
fn open_dir(path: &Path) -> Result<Fd> {
    let (parent, name) = open_parent(path)?;
    open_dir_at(&parent, &name).map_err(|error| {
        if matches!(
            error.raw_os_error(),
            Some(libc::ELOOP) | Some(libc::ENOTDIR)
        ) {
            format!(
                "{} is a link or not a folder, and Trubbish never follows a link",
                path.display()
            )
        } else {
            format!("can't open {}: {error}", path.display())
        }
    })
}

/// Renames `name` in `from` to `to_name` in `to`, failing rather than replacing an entry there.
#[cfg(target_os = "macos")]
fn rename_new(from: &Fd, name: &CStr, to: &Fd, to_name: &CStr) -> io::Result<()> {
    // SAFETY: NUL-terminated names relative to open folders.
    if unsafe {
        libc::renameatx_np(
            from.0,
            name.as_ptr(),
            to.0,
            to_name.as_ptr(),
            libc::RENAME_EXCL,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn rename_new(from: &Fd, name: &CStr, to: &Fd, to_name: &CStr) -> io::Result<()> {
    // SAFETY: NUL-terminated names relative to open folders.
    if unsafe {
        libc::renameat2(
            from.0,
            name.as_ptr(),
            to.0,
            to_name.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_new(_: &Fd, _: &CStr, _: &Fd, _: &CStr) -> io::Result<()> {
    Err(io::Error::other(
        "Trubbish moves to the Trash only on macOS and Linux",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_places_are_refused_and_ordinary_items_are_not() {
        let home = Path::new("/home/me");
        for (path, kind) in [
            ("/home/me", "git-clone"),
            ("/home", "git-clone"),
            ("/home/me/.ssh", "git-clone"),
            ("/home/me/.ssh/keys", "node-modules"),
            ("/home/me/Library/Keychains/login.keychain-db", "uv-cache"),
            ("/home/me/Documents", "git-clone"),
            ("/home/me/Documents", "node-modules"),
            ("/home/me/Desktop/wt", "git-worktree"),
            ("/home/me/Documents/app", "git-clone"),
            ("/home/me/Documents/x/.worktrees/wt", "git-worktree"),
            ("/home/me/Documents/app/notes", "claude-transcripts"),
            ("/home/me/Documents/app/stuff", "no-such-kind"),
            ("/home/me/Documents/app/.git/target", "cargo-target"),
            (
                "/home/me/Library/Mobile Documents/com~apple~CloudDocs/app/node_modules",
                "node-modules",
            ),
            (
                "/home/me/Library/CloudStorage/Drive/app/target",
                "cargo-target",
            ),
            ("/home/me/Library", "git-clone"),
            ("/home/me/repos/app/.git", "git-clone"),
            ("/home/me/repos/app/.git/worktrees/wt", "git-worktree"),
            ("/home/me/repos/../.ssh", "git-clone"),
            ("/etc/app/node_modules", "node-modules"),
            ("relative/target", "cargo-target"),
        ] {
            assert!(protected(Path::new(path), home, kind).is_some(), "{path}");
        }
        assert_eq!(
            protected(Path::new("/home/me/Documents/app"), home, "git-clone").as_deref(),
            Some("it is in ~/Documents, where Trubbish cleans only build output and caches")
        );
        for (path, kind) in [
            ("/home/me/repos/app/target", "cargo-target"),
            ("/home/me/.cache/uv", "uv-cache"),
            ("/home/me/repos/wt", "git-worktree"),
            ("/home/me/Documents/app/node_modules", "node-modules"),
            ("/home/me/Documents/x/.worktrees/wt/target", "cargo-target"),
            ("/home/me/Desktop/app/target", "cargo-target"),
        ] {
            assert_eq!(protected(Path::new(path), home, kind), None, "{path}");
        }
    }

    #[test]
    fn a_worktree_s_admin_folder_is_read_from_its_git_file() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let admin = root.join("app/.git/worktrees/wt");
        fs::create_dir_all(&admin).unwrap();
        let wt = root.join("wt");
        fs::create_dir(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        assert_eq!(worktree_admin(&wt).unwrap(), admin);
        // A relative worktree's, as git 2.48 writes with --relative-paths.
        fs::write(wt.join(".git"), "gitdir: ../app/.git/worktrees/wt\n").unwrap();
        assert_eq!(worktree_admin(&wt).unwrap(), admin);
        fs::create_dir(root.join("elsewhere")).unwrap();
        fs::write(wt.join(".git"), "gitdir: ../elsewhere\n").unwrap();
        assert!(worktree_admin(&wt).is_err());
        fs::write(wt.join(".git"), "gitdir: ../app/.git/worktrees/gone\n").unwrap();
        assert!(worktree_admin(&wt).is_err());
    }

    #[test]
    fn rm_deletes_a_tree_without_following_its_links() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        let item = root.join("node_modules");
        fs::create_dir_all(item.join("a/b")).unwrap();
        fs::write(item.join("a/b/file"), vec![7u8; 100_000]).unwrap();
        std::os::unix::fs::symlink(&outside, item.join("a/link")).unwrap();
        let (parent, name) = open_parent(&item).unwrap();
        let found = stat_at(&parent, &name).unwrap();
        rm(0, &parent, &name, &found, &item).unwrap();
        assert!(!item.exists());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn an_item_s_project_is_a_checkout_beneath_its_scanned_folder_else_its_folder() {
        // Outside the scanned folders: on Linux the temporary folder is one, and a test's home
        // in it would make the whole temporary folder the root the search stops at.
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
        fs::create_dir_all(&parent).unwrap();
        let folder = tempfile::tempdir_in(&parent).unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        // A checkout holding the home folder, as when a test's home is in a repository.
        fs::create_dir(root.join(".git")).unwrap();
        let home = root.join("home");
        fs::create_dir_all(home.join("wt/web/node_modules")).unwrap();
        fs::create_dir_all(home.join("loose/target")).unwrap();
        let disk = super::super::Direct::new(&home);
        assert_eq!(
            project_of(&home.join("loose/target"), &home, &disk).unwrap(),
            home.join("loose")
        );
        fs::write(home.join("wt/.git"), "gitdir: x").unwrap();
        assert_eq!(
            project_of(&home.join("wt/web/node_modules"), &home, &disk).unwrap(),
            home.join("wt")
        );
    }

    /// A folder `node_modules` in a temporary folder holding `a/a/a/…`, `depth` folders deep.
    fn nest(depth: usize) -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let item = fs::canonicalize(folder.path())
            .unwrap()
            .join("node_modules");
        fs::create_dir(&item).unwrap();
        let mut fd = open_dir(&item).unwrap();
        for _ in 0..depth {
            // SAFETY: a NUL-terminated name in an open folder.
            assert_eq!(unsafe { libc::mkdirat(fd.0, c"a".as_ptr(), 0o755) }, 0);
            fd = open_dir_at(&fd, c"a").unwrap();
        }
        fs::write(item.join("a/a/file"), "x").unwrap();
        (folder, item)
    }

    fn rm_item(item: &Path) -> Result<()> {
        let (parent, name) = open_parent(item).unwrap();
        let found = stat_at(&parent, &name).unwrap();
        rm(0, &parent, &name, &found, item)
    }

    /// 800 folders deep, on a thread with a 256 KiB stack, which overflowed when `rm` called itself
    /// per level; a release build's 8 MiB main thread overflowed between 10,000 and 30,000.
    #[test]
    fn rm_deletes_a_deep_folder_with_little_stack() {
        let (_folder, item) = nest(800);
        let removing = item.clone();
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || rm_item(&removing))
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
        assert!(!item.exists());
    }

    /// With 64 open files allowed, a tree 300 folders deep, which took one open folder per level.
    /// The limit is the process's, so the test runs itself again in a process of its own.
    #[test]
    fn rm_keeps_few_folders_open() {
        const NAME: &str = "disk::remove::tests::rm_keeps_few_folders_open";
        if std::env::var_os("TRUBBISH_TEST_FEW_FILES").is_none() {
            let out = Command::new(std::env::current_exe().unwrap())
                .args([NAME, "--exact", "--nocapture"])
                .env("TRUBBISH_TEST_FEW_FILES", "1")
                .output_locked()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && text.contains("1 passed"),
                "{text}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let (_folder, item) = nest(300);
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: reads, then lowers, this process's own limit.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
            limit.rlim_cur = 64;
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
        }
        rm_item(&item).unwrap();
        assert!(!item.exists());
    }

    #[test]
    fn a_trash_name_is_free_in_files_and_info_and_fits_beside_its_trashinfo() {
        let folder = tempfile::tempdir().unwrap();
        let trash = fs::canonicalize(folder.path()).unwrap();
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let files = open_dir(&trash.join("files")).unwrap();
        let info = trash.join("info");
        // A leftover note with nothing beside it in files/ isn't replaced: the next name is taken.
        fs::write(info.join("app.trashinfo"), "left over").unwrap();
        let (name, note) = trash_name(&files, Some(&info), b"app").unwrap();
        assert_eq!(name.to_bytes(), b"app 2");
        assert_eq!(note.unwrap().1, info.join("app 2.trashinfo"));
        assert_eq!(
            fs::read_to_string(info.join("app.trashinfo")).unwrap(),
            "left over"
        );
        // A name of 249 bytes, as Claude Code names a project by its whole path, is cut so its
        // note's name fits in 255 bytes.
        let long = format!("-home-me-{}", "a".repeat(240));
        let (name, note) = trash_name(&files, Some(&info), long.as_bytes()).unwrap();
        assert!(name.to_bytes().len() + ".trashinfo".len() <= NAME_MAX);
        assert!(long.as_bytes().starts_with(name.to_bytes()));
        assert!(note.unwrap().1.exists());
        // In the macOS Trash, only files/ counts.
        fs::create_dir(trash.join("files/app")).unwrap();
        let (name, note) = trash_name(&files, None, b"app").unwrap();
        assert_eq!(name.to_bytes(), b"app 2");
        assert!(note.is_none());
    }

    #[test]
    fn open_parent_refuses_a_link_on_the_way() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        fs::create_dir(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let error = open_parent(&root.join("link/target")).err().unwrap();
        assert!(error.contains("never follows a link"), "{error}");
        assert!(open_parent(&root.join("real/target")).is_ok());
    }
}
