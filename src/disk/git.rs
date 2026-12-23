//! `Disk::git` for `Direct`: asks `git` what deleting a checkout would lose. It only reads: git
//! runs with optional locks off, so `git status` doesn't rewrite the index, and never prompts.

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

fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command::stdout(git, LIMIT)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn run(folder: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(status.status.success(), "git {args:?}: {status:?}");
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
