//! `Disk::git` for `Direct`: asks `git` what deleting a checkout would lose. It only reads: git
//! runs with optional locks off, so `git status` doesn't rewrite the index, and never prompts.

use std::collections::HashSet;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::GitState;
use super::command;
use crate::Result;

/// A `git status` in a large checkout can take seconds; past this one is stuck.
const LIMIT: Duration = Duration::from_secs(120);

pub fn state(folder: &Path, main: bool) -> Result<GitState> {
    let uncommitted = git(
        folder,
        &["status", "--porcelain", "--untracked-files=normal"],
    )?
    .lines()
    .count();
    let detached = git(folder, &["symbolic-ref", "--quiet", "HEAD"]).is_err();
    // A main checkout's .git holds every branch, tag, and stash, which deleting it loses; a linked
    // worktree's branches stay in the main checkout, so only its HEAD counts.
    let unpushed = if main {
        count(
            folder,
            &["rev-list", "--count", "--all", "--not", "--remotes"],
        )?
    } else {
        count(
            folder,
            &["rev-list", "--count", "HEAD", "--not", "--remotes"],
        )?
    };
    let unheld = if detached && unpushed > 0 {
        count(
            folder,
            &[
                "rev-list",
                "--count",
                "HEAD",
                "--not",
                "--branches",
                "--remotes",
            ],
        )?
    } else {
        0
    };
    Ok(GitState {
        uncommitted: u32::try_from(uncommitted).unwrap_or(u32::MAX),
        unpushed,
        unheld,
    })
}

fn count(folder: &Path, args: &[&str]) -> Result<u32> {
    let text = git(folder, args)?;
    text.trim()
        .parse()
        .map_err(|error| format!("git {} printed {text:?}: {error}", args.join(" ")))
}

/// The files git ignores in the checkout at `folder`, such as `.env`, which deleting it loses with
/// no copy anywhere, less those in folders a tool makes again (`kinds::build_folders`: `target/`,
/// `node_modules/`, `.venv/`, `__pycache__/`, …); each once, as git names it, relative to `folder`
/// and not necessarily UTF-8. Git first names each ignored folder once without looking inside it,
/// so a large `target/` costs nothing; any other ignored folder is listed file by file, leaving out
/// build output inside it. Each folder goes back to git as a literal path (`:(literal)`), so a
/// name such as `:secrets` or `*` is that folder, not pathspec magic or a pattern.
pub fn ignored(folder: &Path) -> Result<Vec<OsString>> {
    let build = crate::kinds::build_folders();
    let list = |more: &[OsString]| -> Result<Vec<OsString>> {
        let mut git = command(folder);
        git.args([
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ])
        .args(more);
        Ok(command::stdout_bytes(git, LIMIT)?
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| OsString::from_vec(entry.to_vec()))
            .collect())
    };
    let leave_out: Vec<OsString> = build
        .iter()
        .map(|name| format!(":(exclude,glob)**/{name}/**").into())
        .collect();
    let mut files: Vec<OsString> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |file: OsString| {
        if seen.insert(file.clone()) {
            files.push(file);
        }
    };
    for entry in list(&["--directory".into()])? {
        let Some(inner) = entry.as_bytes().strip_suffix(b"/") else {
            add(entry);
            continue;
        };
        let name = inner.rsplit(|byte| *byte == b'/').next().unwrap_or(inner);
        if build.iter().any(|build| build.as_bytes() == name) {
            continue;
        }
        let mut literal = OsString::from(":(literal)");
        literal.push(&entry);
        let mut more = vec![OsString::from("--"), literal];
        more.extend(leave_out.iter().cloned());
        for file in list(&more)? {
            add(file);
        }
    }
    Ok(files)
}

/// `git -C <folder>` that only reads: optional locks off, never prompting, in the C locale.
fn command(folder: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(folder)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    git
}

fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let mut git = command(folder);
    git.args(args);
    command::stdout(git, LIMIT)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;

    use eevee_os::spawn::Spawn;

    use super::*;

    fn run(folder: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output_locked()
            .unwrap();
        assert!(status.status.success(), "git {args:?}: {status:?}");
    }

    #[test]
    fn ignored_lists_what_git_ignores_less_build_output() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        run(&root, &["init", "--quiet", "-b", "main"]);
        fs::write(
            root.join(".gitignore"),
            ".env\ntarget/\nnode_modules/\ndata/\n",
        )
        .unwrap();
        for file in [
            ".env",
            "target/debug/app",
            "web/node_modules/x/index.js",
            "data/db.sqlite",
        ] {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "x").unwrap();
        }
        let mut ignored = ignored(&root).unwrap();
        ignored.sort();
        assert_eq!(ignored, [OsString::from(".env"), "data/db.sqlite".into()]);
    }

    /// A repository ignoring everything at its top but `.gitignore`, holding `files`.
    fn ignoring_all(files: &[&OsStr]) -> (tempfile::TempDir, std::path::PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        run(&root, &["init", "--quiet", "-b", "main"]);
        fs::write(root.join(".gitignore"), "/*\n!.gitignore\n").unwrap();
        for file in files {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "SECRET=1").unwrap();
        }
        (folder, root)
    }

    /// A folder whose name git would read as pathspec magic or a pattern, each in a repository of
    /// its own beside a plain `a/`: its `.env` is listed exactly once, so it is saved and counted
    /// once, and nothing else is listed twice.
    #[test]
    fn ignored_lists_a_folder_named_like_a_pathspec_as_that_folder() {
        for name in [
            ":secrets",
            ":(glob)data",
            ":(icase)Keys",
            "*",
            "[ab]",
            ":!x",
        ] {
            let mut files = vec![format!("{name}/.env"), ".env".into(), "a/.env".into()];
            let paths: Vec<&OsStr> = files.iter().map(OsStr::new).collect();
            let (_folder, root) = ignoring_all(&paths);
            let mut listed = ignored(&root).unwrap();
            listed.sort();
            files.sort();
            let files: Vec<OsString> = files.into_iter().map(OsString::from).collect();
            assert_eq!(listed, files, "{name}");
        }
    }

    /// A name that isn't UTF-8 comes back as git wrote it, which only Linux's file systems allow.
    #[cfg(target_os = "linux")]
    #[test]
    fn ignored_keeps_a_name_that_isn_t_utf8() {
        let name = OsStr::from_bytes(b"dat\xff/db.sqlite");
        let (_folder, root) = ignoring_all(&[name]);
        assert_eq!(ignored(&root).unwrap(), [name.to_owned()]);
    }

    /// A repository with one pushed commit and one more on `main`, and a worktree beside it.
    #[test]
    fn it_counts_uncommitted_files_unpushed_commits_and_commits_no_branch_holds() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let (origin, clone, worktree) = (root.join("origin"), root.join("clone"), root.join("wt"));
        fs::create_dir(&origin).unwrap();
        run(&origin, &["init", "--quiet", "--bare", "-b", "main"]);
        fs::create_dir(&clone).unwrap();
        run(&clone, &["init", "--quiet", "-b", "main"]);
        run(
            &clone,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        run(&clone, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
        run(&clone, &["push", "--quiet", "origin", "main"]);
        run(&clone, &["fetch", "--quiet", "origin"]);
        assert_eq!(state(&clone, true).unwrap(), GitState::default());

        run(&clone, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
        fs::write(clone.join("new.txt"), "x").unwrap();
        assert_eq!(
            state(&clone, true).unwrap(),
            GitState {
                uncommitted: 1,
                unpushed: 1,
                unheld: 0
            }
        );

        run(
            &clone,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                worktree.to_str().unwrap(),
            ],
        );
        run(
            &worktree,
            &["commit", "--quiet", "--allow-empty", "-m", "three"],
        );
        assert_eq!(
            state(&worktree, false).unwrap(),
            GitState {
                uncommitted: 0,
                unpushed: 2,
                unheld: 1
            }
        );
        assert!(state(&root, false).is_err(), "not a checkout");
    }
}
