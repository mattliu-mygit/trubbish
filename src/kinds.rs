//! `KINDS`: what Trubbish recognizes, one reviewed row per kind. A row says what the data is, how
//! to find it, which in-use checks apply, how it would be removed, and its verdict when nothing uses
//! it: only data a command makes again (build output, package and tool caches, Docker's leftovers)
//! is ever Can be deleted; anything holding your work (checkouts, transcripts, named volumes) is at
//! most Check first. Anything no row recognizes is shown in the size tree and never offered.
//!
//! Whether an item is in use is the checks' job (`checks.rs`), at each scan and again just before
//! the remover removes it; "keep this" is the Keep list's (`keep.rs`). The first rows are the kinds
//! the owner's past cleanup sessions handled; `tests/replay` holds those decisions.

use std::path::Path;

use crate::checks::Check;
use crate::disk::{Disk, EntryKind};
use crate::page_types::{Node, NodeKind, Verdict};

pub struct Kind {
    /// Such as `cargo-target`.
    pub id: &'static str,
    /// Such as `Rust build output`.
    pub label: &'static str,
    pub matches: Match,
    /// The in-use checks, in the order `explain` lists them.
    pub checks: &'static [Check],
    pub remove: Remove,
    /// The verdict when no check finds it in use: `CanBeDeleted` for what a command makes again,
    /// `CheckFirst` for what holds your work.
    pub if_unused: Verdict,
    /// Why it is or isn't temporary, as the page and `explain` say it.
    pub why: &'static str,
    /// The checkouts in it are the tool's own, which it clones again, such as Whooper's review
    /// checkouts: one passes up to it only being in use or kept (`checks::judge_nested`), not
    /// Check first. Elsewhere a checkout makes what holds it no safer, as a git dependency's does
    /// a `node_modules`.
    pub owns_checkouts: bool,
    /// A folder in it may go on its own, deleted file by file rather than by the kind's command,
    /// which would take the whole item: its tool makes again whatever part is gone, as cargo
    /// builds again an output that's missing. Each folder the scan lists in it is then judged
    /// alone (`checks::judge_parts`), so an old `target/release` can go while `target/debug` is
    /// written to. Not for a kind whose tool may miss a part that's gone, such as a
    /// `node_modules`, where a package manager that finds its own record in it can count a
    /// missing package as installed.
    pub parts: bool,
    /// Its files not written within the recent-write window may go while newer ones stay, as
    /// `cargo sweep` cleans a `target/`: offered for it, or a part of it, that only a recent write
    /// holds back (`clean::old_files_offered`), and done by the remover file by file
    /// (`clean::How::OldFiles`). Only for a kind whose tool makes a missing file again and never
    /// counts one as there, such as cargo, which builds again an output that's gone, and Go, whose
    /// build cache counts a missing entry as a miss.
    pub old_files: bool,
}

pub enum Match {
    /// A folder named `name` in a folder holding `beside`, such as `target` beside `Cargo.toml`.
    Dir {
        name: &'static str,
        beside: Markers,
    },
    /// A checkout whose `.git` is a file: a linked worktree, whose branches live in its main
    /// checkout.
    GitWorktree,
    /// A checkout whose `.git` is a folder: a repository's main checkout, which holds every branch.
    GitClone,
    /// A folder at one of these paths in the home folder, `*` standing for any one name.
    Home(&'static [&'static str]),
    /// A Docker volume whose name Docker made up (64 hex digits), or one a person or file named.
    DockerVolume {
        anonymous: bool,
    },
    DockerImage,
    DockerBuildCache,
}

/// How a confirmed clean removes an item (`clean.rs`, `disk/remove.rs`), and what `explain` says.
pub enum Remove {
    /// Runs `argv` in the folder holding the item, such as `cargo clean` beside `Cargo.toml`, or in
    /// the home folder, with `env` set to the item's path, such as `CARGO_TARGET_DIR`, so the
    /// command removes exactly the item and not a folder the tool's own settings name.
    Command {
        argv: &'static [&'static str],
        in_parent: bool,
        env: &'static str,
        /// Variables set for the command too, to keep it from running what writes outside the
        /// item, which the remover's sandbox refuses: such as `RUSTC_WRAPPER` set to nothing, since
        /// sccache, a common wrapper, writes its temporary folder even for the `rustc -vV` that
        /// `cargo clean` runs.
        also: &'static [(&'static str, &'static str)],
    },
    /// Deletes the folder.
    Rm,
    /// Moves it to the Trash.
    Trash,
    /// Saves its `.agents/artifacts`, a patch and a tarball of uncommitted work, and a ref for
    /// commits no branch holds, then runs `git worktree remove`.
    SaveThenRemoveWorktree,
    /// Runs this Docker command with the item's name or ID last.
    Docker(&'static [&'static str]),
}

/// The files and folders in a folder that say what it is, as the scan meets them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Markers(u8);

impl Markers {
    pub const CARGO_TOML: Markers = Markers(1);
    pub const PACKAGE_JSON: Markers = Markers(2);
    /// `.git` is a file.
    pub const GIT_FILE: Markers = Markers(4);
    /// `.git` is a folder.
    pub const GIT_FOLDER: Markers = Markers(8);

    /// What an entry named `name` in a folder says of that folder.
    pub fn of_entry(name: &std::ffi::OsStr, folder: bool) -> Markers {
        match (name.as_encoded_bytes(), folder) {
            (b"Cargo.toml", false) => Markers::CARGO_TOML,
            (b"package.json", false) => Markers::PACKAGE_JSON,
            (b".git", false) => Markers::GIT_FILE,
            (b".git", true) => Markers::GIT_FOLDER,
            _ => Markers::default(),
        }
    }

    pub fn add(&mut self, other: Markers) {
        self.0 |= other.0;
    }

    pub fn has(self, other: Markers) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// A tool whose lock or running program says it uses its data.
pub struct Tool {
    /// Such as `uv`.
    pub name: &'static str,
    /// A file in the item the tool holds open while it uses the item, such as uv's `.lock`.
    pub lock: Option<&'static str>,
    /// Program names whose running means the tool uses the item, matched ignoring case.
    pub programs: &'static [&'static str],
}

const UV: Tool = Tool {
    name: "uv",
    lock: Some(".lock"),
    programs: &[],
};
const GOPLS: Tool = Tool {
    name: "gopls",
    lock: None,
    programs: &["gopls"],
};
const WHOOPER: Tool = Tool {
    name: "Whooper",
    lock: None,
    programs: &["whooper"],
};
const CODEX: Tool = Tool {
    name: "Codex",
    lock: None,
    programs: &["codex"],
};

const BUILD: &[Check] = &[
    Check::Processes,
    Check::ProjectProcesses,
    Check::ContainerUses,
    Check::RecentWrites,
];
const CACHE: &[Check] = &[Check::Processes, Check::RecentWrites];

/// `cargo clean` with no compiler wrapper, from the environment or cargo's config: an empty
/// `RUSTC_WRAPPER` overrides `build.rustc-wrapper`. It compiles nothing, but asks `rustc -vV`
/// through the wrapper, and sccache's then fails writing its temporary folder in the sandbox.
const CARGO: &[(&str, &str)] = &[("RUSTC_WRAPPER", ""), ("RUSTC_WORKSPACE_WRAPPER", "")];

/// `go clean` with the Go it is, never one a `go.mod` asks it to download first, which would write
/// the module cache.
const GO: &[(&str, &str)] = &[("GOTOOLCHAIN", "local")];
const CHECKOUT: &[Check] = &[
    Check::Processes,
    Check::ContainerUses,
    Check::RecentWrites,
    Check::UnsavedGit,
];

/// The kinds, tried in order: home-folder paths first, as they are the most specific, then build
/// output, then checkouts, so a cache that is a checkout counts as the cache.
pub const KINDS: &[Kind] = &[
    Kind {
        id: "uv-cache",
        label: "uv's package cache",
        matches: Match::Home(&[".cache/uv"]),
        checks: &[Check::ToolLock(&UV), Check::Processes, Check::RecentWrites],
        remove: Remove::Command {
            argv: &["uv", "cache", "clean"],
            in_parent: false,
            env: "UV_CACHE_DIR",
            also: &[],
        },
        if_unused: Verdict::CanBeDeleted,
        why: "uv downloads packages again when a project needs them",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "go-build-cache",
        label: "Go's build cache",
        matches: Match::Home(&["Library/Caches/go-build", ".cache/go-build"]),
        checks: CACHE,
        remove: Remove::Command {
            argv: &["go", "clean", "-cache"],
            in_parent: false,
            env: "GOCACHE",
            also: GO,
        },
        if_unused: Verdict::CanBeDeleted,
        why: "the next Go build compiles again what it held",
        owns_checkouts: false,
        parts: false,
        old_files: true,
    },
    Kind {
        id: "go-module-cache",
        label: "Go's module cache",
        matches: Match::Home(&["go/pkg/mod"]),
        checks: CACHE,
        remove: Remove::Command {
            argv: &["go", "clean", "-modcache"],
            in_parent: false,
            env: "GOMODCACHE",
            also: GO,
        },
        if_unused: Verdict::CanBeDeleted,
        why: "Go downloads modules again when a build needs them",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "gopls-cache",
        label: "gopls's index",
        matches: Match::Home(&["Library/Caches/gopls", ".cache/gopls"]),
        checks: &[
            Check::ToolLock(&GOPLS),
            Check::Processes,
            Check::RecentWrites,
        ],
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "gopls indexes a project again when an editor opens it",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "npm-cache",
        label: "npm's package cache",
        matches: Match::Home(&[".npm/_cacache"]),
        checks: CACHE,
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "npm downloads packages again when an install needs them",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "pnpm-store",
        label: "pnpm's package store",
        matches: Match::Home(&["Library/pnpm/store", ".local/share/pnpm/store"]),
        checks: CACHE,
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "pnpm downloads packages again; installed node_modules keep their own copies",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "yarn-cache",
        label: "Yarn's package cache",
        matches: Match::Home(&["Library/Caches/Yarn", ".cache/yarn"]),
        checks: CACHE,
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "Yarn downloads packages again when an install needs them",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "pip-cache",
        label: "pip's package cache",
        matches: Match::Home(&["Library/Caches/pip", ".cache/pip"]),
        checks: CACHE,
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "pip downloads packages again when an install needs them",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "homebrew-cache",
        label: "Homebrew's downloads",
        matches: Match::Home(&["Library/Caches/Homebrew"]),
        checks: CACHE,
        // Not `brew cleanup -s`, which also deletes old versions of installed formulae: more
        // than this item, and outside what the remover's sandbox lets it write.
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "Homebrew downloads a package, or clones a formula's source, again to install it",
        owns_checkouts: true,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "whooper-cache",
        label: "Whooper's cache",
        matches: Match::Home(&[".cache/whooper/*"]),
        checks: &[
            Check::ToolLock(&WHOOPER),
            Check::Processes,
            Check::RecentWrites,
        ],
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "Whooper clones and builds it again for its next review",
        owns_checkouts: true,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "codex-transcripts",
        label: "Codex transcripts",
        matches: Match::Home(&[".codex/sessions/*/*", ".codex/archived_sessions"]),
        checks: &[
            Check::ToolLock(&CODEX),
            Check::Processes,
            Check::OlderThan(30),
        ],
        remove: Remove::Trash,
        if_unused: Verdict::CheckFirst,
        why: "your past Codex chats, which nothing can make again",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "claude-transcripts",
        label: "Claude Code transcripts",
        matches: Match::Home(&[".claude/projects/*"]),
        checks: &[Check::Processes, Check::OlderThan(30)],
        remove: Remove::Trash,
        if_unused: Verdict::CheckFirst,
        why: "your past Claude Code chats, which nothing can make again",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "cargo-target",
        label: "Rust build output",
        matches: Match::Dir {
            name: "target",
            beside: Markers::CARGO_TOML,
        },
        checks: BUILD,
        remove: Remove::Command {
            argv: &["cargo", "clean"],
            in_parent: true,
            env: "CARGO_TARGET_DIR",
            also: CARGO,
        },
        if_unused: Verdict::CanBeDeleted,
        why: "cargo build makes it again",
        owns_checkouts: false,
        parts: true,
        old_files: true,
    },
    Kind {
        id: "node-modules",
        label: "JavaScript packages",
        matches: Match::Dir {
            name: "node_modules",
            beside: Markers::PACKAGE_JSON,
        },
        checks: BUILD,
        remove: Remove::Rm,
        if_unused: Verdict::CanBeDeleted,
        why: "the project's package manager installs it again",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "git-worktree",
        label: "Git worktree",
        matches: Match::GitWorktree,
        checks: CHECKOUT,
        remove: Remove::SaveThenRemoveWorktree,
        if_unused: Verdict::CheckFirst,
        why: "a checkout holds notes and files git doesn't track",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "git-clone",
        label: "Git repository",
        matches: Match::GitClone,
        checks: CHECKOUT,
        remove: Remove::Trash,
        if_unused: Verdict::CheckFirst,
        why: "a repository holds notes and files git doesn't track, and its branches",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "docker-volume-unnamed",
        label: "Docker volume, unnamed",
        matches: Match::DockerVolume { anonymous: true },
        checks: &[Check::ContainerUses],
        remove: Remove::Docker(&["docker", "volume", "rm"]),
        if_unused: Verdict::CanBeDeleted,
        why: "a container left it behind, and nothing can name it to use it again",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "docker-volume-named",
        label: "Docker volume",
        matches: Match::DockerVolume { anonymous: false },
        checks: &[Check::ContainerUses],
        remove: Remove::Docker(&["docker", "volume", "rm"]),
        if_unused: Verdict::CheckFirst,
        why: "a named volume may hold data such as a local database",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "docker-image",
        label: "Docker image",
        matches: Match::DockerImage,
        checks: &[Check::ContainerUses, Check::RecentWrites],
        remove: Remove::Docker(&["docker", "image", "rm"]),
        if_unused: Verdict::CanBeDeleted,
        why: "Docker pulls or builds it again",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
    Kind {
        id: "docker-build-cache",
        label: "Docker build cache",
        matches: Match::DockerBuildCache,
        checks: &[Check::ContainerUses, Check::RecentWrites],
        remove: Remove::Docker(&["docker", "builder", "prune", "--all", "--force"]),
        if_unused: Verdict::CanBeDeleted,
        why: "the next docker build builds its steps again",
        owns_checkouts: false,
        parts: false,
        old_files: false,
    },
];

/// Folders a tool makes again inside a checkout, which a worktree's clean deletes without saving
/// when git ignores them, as it does the kinds' build output (`build_folders`). Each with why it is
/// safe to drop. Anything else git ignores, such as `.env`, is saved first.
pub const REMADE: &[(&str, &str)] = &[
    (
        ".venv",
        "uv sync, or python -m venv and pip install, makes it again",
    ),
    ("__pycache__", "Python compiles it again on the next import"),
    (
        ".pytest_cache",
        "pytest's cache of the last run, written again on the next",
    ),
    (
        ".mypy_cache",
        "mypy's cache, written again on the next check",
    ),
    (
        ".ruff_cache",
        "ruff's cache, written again on the next check",
    ),
    (".tox", "tox makes its environments again"),
    (".nox", "nox makes its sessions again"),
    ("dist", "the package build writes it again"),
    ("build", "the build writes it again"),
    (".next", "Next.js builds it again"),
    (".nuxt", "Nuxt builds it again"),
    (".svelte-kit", "SvelteKit builds it again"),
    (".turbo", "Turborepo's cache, filled again on the next run"),
    (
        ".parcel-cache",
        "Parcel's cache, filled again on the next build",
    ),
    (
        ".gradle",
        "Gradle's caches for the project, made again on the next build",
    ),
    (
        ".cache",
        "tools' caches inside the project, filled again as they run",
    ),
];

/// The names of the folders a tool makes again: the build output the kinds recognize, such as
/// `target` and `node_modules`, then `REMADE`.
pub fn build_folders() -> Vec<&'static str> {
    KINDS
        .iter()
        .filter_map(|kind| match kind.matches {
            Match::Dir { name, .. } => Some(name),
            _ => None,
        })
        .chain(REMADE.iter().map(|(name, _)| *name))
        .collect()
}

pub fn by_id(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.id == id)
}

impl Kind {
    /// Whether this kind recognizes the item `id` on the machine as it is now, as a scan would:
    /// a folder's name and the markers beside or in it, as `disk` finds them, its place in the
    /// home folder, or a Docker ID's form.
    pub fn fits(&self, id: &str, home: &Path, disk: &dyn Disk) -> bool {
        let path = Path::new(id);
        let marked = |folder: &Path, markers: Markers| {
            [
                (Markers::CARGO_TOML, "Cargo.toml", false),
                (Markers::PACKAGE_JSON, "package.json", false),
                (Markers::GIT_FILE, ".git", false),
                (Markers::GIT_FOLDER, ".git", true),
            ]
            .iter()
            .filter(|(marker, ..)| markers.has(*marker))
            .all(|(_, name, folder_wanted)| {
                disk.kind_at(&folder.join(name)).is_ok_and(|kind| {
                    kind == Some(if *folder_wanted {
                        EntryKind::Folder
                    } else {
                        EntryKind::File
                    })
                })
            })
        };
        match &self.matches {
            Match::Dir { name, beside } => {
                path.file_name().is_some_and(|own| own == *name)
                    && path.parent().is_some_and(|parent| marked(parent, *beside))
            }
            Match::GitWorktree => id.starts_with('/') && marked(path, Markers::GIT_FILE),
            Match::GitClone => id.starts_with('/') && marked(path, Markers::GIT_FOLDER),
            Match::Home(patterns) => path
                .strip_prefix(home)
                .is_ok_and(|relative| patterns.iter().any(|pattern| fits(relative, pattern))),
            Match::DockerVolume { anonymous } => id
                .strip_prefix("docker:volume:")
                .is_some_and(|name| anonymous_volume(name) == *anonymous),
            Match::DockerImage => id.starts_with("docker:image:"),
            Match::DockerBuildCache => id == "docker:build-cache",
        }
    }

    pub fn is_checkout(&self) -> bool {
        matches!(self.matches, Match::GitWorktree | Match::GitClone)
    }

    /// How a clean removes the item at `id`, such as `` `cargo clean` in /home/me/app ``.
    pub fn removal(&self, id: &str, home: &Path) -> String {
        let path = Path::new(id);
        match &self.remove {
            Remove::Command {
                argv,
                in_parent,
                env,
                ..
            } => {
                let folder = if *in_parent {
                    path.parent().unwrap_or(path)
                } else {
                    home
                };
                format!(
                    "`{}` in {}, with {env} set to it",
                    argv.join(" "),
                    folder.display()
                )
            }
            Remove::Rm => "deleted".into(),
            Remove::Trash => "moved to the Trash".into(),
            Remove::SaveThenRemoveWorktree => {
                "its notes, uncommitted work, and commits no branch holds saved, then `git worktree remove`".into()
            }
            Remove::Docker(argv) => {
                let name = id.rsplit(':').next().unwrap_or(id);
                if matches!(self.matches, Match::DockerBuildCache) {
                    format!("`{}`", argv.join(" "))
                } else {
                    format!("`{} {name}`", argv.join(" "))
                }
            }
        }
    }
}

/// A folder of the scan's tree that a kind recognizes.
pub struct Found<'a> {
    pub path: std::path::PathBuf,
    pub node: &'a Node,
    pub kind: &'static Kind,
    /// The project it belongs to: the checkout holding it, else the folder holding it. A process
    /// working anywhere in a checkout uses its build output, such as a dev server at a worktree's
    /// root using `frontends/app/node_modules`.
    pub project: std::path::PathBuf,
}

/// The folders in `roots` the kinds recognize. `markers` holds each listed folder's markers, by
/// path. A root itself is never an item. Beneath an item that isn't a checkout only checkouts are
/// items, so a cache's insides are not, but a git dependency's checkout in `node_modules` is, and
/// the cache is no safer than it (`checks::judge_nested`); beneath a checkout every kind is, so a
/// worktree's `target/` is an item of its own. The tree lists every checkout and each folder
/// holding one whatever its size (`scan::tree`), so this finds them all.
pub fn recognize<'a>(
    roots: &'a [Node],
    home: &Path,
    markers: &std::collections::HashMap<std::path::PathBuf, Markers>,
) -> Vec<Found<'a>> {
    let mut found = Vec::new();
    for root in roots {
        let path = Path::new(&root.name);
        look(root, path, None, false, home, markers, &mut found);
    }
    found
}

/// Recognizes the folders beneath `node`, at `path`, inside the checkout `checkout` if any; only
/// checkouts when `in_item`, beneath an item that isn't one.
fn look<'a>(
    node: &'a Node,
    path: &Path,
    checkout: Option<&Path>,
    in_item: bool,
    home: &Path,
    markers: &std::collections::HashMap<std::path::PathBuf, Markers>,
    found: &mut Vec<Found<'a>>,
) {
    let here = markers.get(path).copied().unwrap_or_default();
    for child in node
        .children
        .iter()
        .filter(|child| child.kind == NodeKind::Folder)
    {
        let child_path = path.join(&child.name);
        let own = markers.get(&child_path).copied().unwrap_or_default();
        let kind = KINDS
            .iter()
            .filter(|kind| !in_item || kind.is_checkout())
            .find(|kind| match &kind.matches {
                Match::Dir { name, beside } => child.name == *name && here.has(*beside),
                Match::GitWorktree => own.has(Markers::GIT_FILE),
                Match::GitClone => own.has(Markers::GIT_FOLDER),
                Match::Home(patterns) => child_path
                    .strip_prefix(home)
                    .is_ok_and(|relative| patterns.iter().any(|pattern| fits(relative, pattern))),
                Match::DockerVolume { .. } | Match::DockerImage | Match::DockerBuildCache => false,
            });
        if let Some(kind) = kind {
            found.push(Found {
                path: child_path.clone(),
                node: child,
                kind,
                project: checkout.unwrap_or(path).to_owned(),
            });
            if kind.is_checkout() {
                look(
                    child,
                    &child_path,
                    Some(&child_path),
                    false,
                    home,
                    markers,
                    found,
                );
            } else {
                look(child, &child_path, checkout, true, home, markers, found);
            }
            continue;
        }
        look(child, &child_path, checkout, in_item, home, markers, found);
    }
}

/// Whether `relative` is `pattern`, `*` standing for any one name.
fn fits(relative: &Path, pattern: &str) -> bool {
    let names: Vec<_> = relative.iter().collect();
    let parts: Vec<_> = pattern.split('/').collect();
    names.len() == parts.len()
        && names
            .iter()
            .zip(&parts)
            .all(|(name, part)| *part == "*" || name.as_encoded_bytes() == part.as_bytes())
}

/// Whether Docker made up this volume's name: 64 hex digits.
pub fn anonymous_volume(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;

    fn folder(name: &str, children: Vec<Node>) -> Node {
        Node {
            name: name.into(),
            kind: NodeKind::Folder,
            private: 1,
            blocks: 1,
            files: 1,
            modified: 0,
            unreadable: false,
            measured_short: false,
            children,
        }
    }

    fn ids(found: &[Found]) -> Vec<(String, &'static str)> {
        found
            .iter()
            .map(|found| (found.path.display().to_string(), found.kind.id))
            .collect()
    }

    #[test]
    fn build_output_belongs_to_the_checkout_holding_it() {
        let roots = vec![folder(
            "/home/me",
            vec![
                folder(
                    "wt",
                    vec![folder("web", vec![folder("node_modules", vec![])])],
                ),
                folder("loose", vec![folder("node_modules", vec![])]),
            ],
        )];
        let markers: HashMap<PathBuf, Markers> = [
            ("/home/me/wt", Markers::GIT_FILE),
            ("/home/me/wt/web", Markers::PACKAGE_JSON),
            ("/home/me/loose", Markers::PACKAGE_JSON),
        ]
        .into_iter()
        .map(|(path, markers)| (PathBuf::from(path), markers))
        .collect();
        let found = recognize(&roots, Path::new("/home/me"), &markers);
        let projects: Vec<_> = found
            .iter()
            .map(|found| {
                (
                    found.path.display().to_string(),
                    found.project.display().to_string(),
                )
            })
            .collect();
        assert_eq!(
            projects,
            [
                ("/home/me/wt".into(), "/home/me".into()),
                ("/home/me/wt/web/node_modules".into(), "/home/me/wt".into()),
                (
                    "/home/me/loose/node_modules".into(),
                    "/home/me/loose".into()
                ),
            ]
        );
    }

    #[test]
    fn each_kind_id_is_unique_and_a_kind_that_holds_work_is_never_can_be_deleted() {
        for (at, kind) in KINDS.iter().enumerate() {
            assert!(
                KINDS[..at].iter().all(|other| other.id != kind.id),
                "{}",
                kind.id
            );
            assert!(!kind.checks.is_empty(), "{} has checks", kind.id);
            assert!(
                matches!(kind.if_unused, Verdict::CanBeDeleted | Verdict::CheckFirst),
                "{}",
                kind.id
            );
            if matches!(kind.remove, Remove::Trash | Remove::SaveThenRemoveWorktree) {
                assert_eq!(kind.if_unused, Verdict::CheckFirst, "{}", kind.id);
            }
        }
    }

    #[test]
    fn it_recognizes_build_output_beside_its_marker_checkouts_and_home_paths() {
        let roots = vec![folder(
            "/home/me",
            vec![
                folder(
                    "repos",
                    vec![
                        folder(
                            "app",
                            vec![
                                folder("target", vec![folder("debug", vec![])]),
                                folder("node_modules", vec![folder("node_modules", vec![])]),
                            ],
                        ),
                        // No Cargo.toml beside it: not build output.
                        folder("notes", vec![folder("target", vec![])]),
                    ],
                ),
                folder(
                    ".cache",
                    vec![
                        folder("uv", vec![]),
                        folder(
                            "whooper",
                            vec![folder("checkouts", vec![folder("pr-1", vec![])])],
                        ),
                    ],
                ),
                folder(
                    ".codex",
                    vec![folder(
                        "sessions",
                        vec![folder("2026", vec![folder("11", vec![])])],
                    )],
                ),
            ],
        )];
        let markers: HashMap<PathBuf, Markers> = [
            (
                "/home/me/repos/app",
                Markers(Markers::CARGO_TOML.0 | Markers::PACKAGE_JSON.0 | Markers::GIT_FILE.0),
            ),
            (
                "/home/me/.cache/whooper/checkouts/pr-1",
                Markers::GIT_FOLDER,
            ),
        ]
        .into_iter()
        .map(|(path, markers)| (PathBuf::from(path), markers))
        .collect();
        let found = recognize(&roots, Path::new("/home/me"), &markers);
        assert_eq!(
            ids(&found),
            [
                ("/home/me/repos/app".into(), "git-worktree"),
                ("/home/me/repos/app/target".into(), "cargo-target"),
                ("/home/me/repos/app/node_modules".into(), "node-modules"),
                ("/home/me/.cache/uv".into(), "uv-cache"),
                ("/home/me/.cache/whooper/checkouts".into(), "whooper-cache"),
                // A checkout in a cache is an item, which the cache is no safer than.
                ("/home/me/.cache/whooper/checkouts/pr-1".into(), "git-clone",),
                (
                    "/home/me/.codex/sessions/2026/11".into(),
                    "codex-transcripts"
                ),
            ]
        );
    }

    /// Each name goes into a glob pathspec (`disk::git::ignored`), so it holds no pattern or path
    /// characters, and each says why it is safe to drop.
    #[test]
    fn the_folders_a_tool_makes_again_are_plain_names_with_a_reason() {
        let names = build_folders();
        for (at, name) in names.iter().enumerate() {
            assert!(!names[..at].contains(name), "{name} twice");
            assert!(
                !name.contains(['/', '*', '?', '[', ']', ':', '\\']),
                "{name}"
            );
        }
        assert!(names.starts_with(&["target", "node_modules"]));
        assert!(REMADE.iter().all(|(_, why)| !why.is_empty()));
    }

    #[test]
    fn markers_and_volume_names() {
        use std::ffi::OsStr;
        assert_eq!(
            Markers::of_entry(OsStr::new(".git"), false),
            Markers::GIT_FILE
        );
        assert_eq!(
            Markers::of_entry(OsStr::new(".git"), true),
            Markers::GIT_FOLDER
        );
        assert!(Markers::of_entry(OsStr::new("Cargo.toml"), true).is_empty());
        assert!(anonymous_volume(&"ab12".repeat(16)));
        assert!(!anonymous_volume("app_db"));
    }

    #[test]
    fn removal_says_the_command_and_where() {
        let home = Path::new("/home/me");
        let target = by_id("cargo-target").unwrap();
        assert_eq!(
            target.removal("/home/me/app/target", home),
            "`cargo clean` in /home/me/app, with CARGO_TARGET_DIR set to it"
        );
        let volume = by_id("docker-volume-named").unwrap();
        assert_eq!(
            volume.removal("docker:volume:app_db", home),
            "`docker volume rm app_db`"
        );
    }

    /// Cleaning old files leaves the tool's folder with some of its files gone, so only a kind
    /// whose tool makes a missing file again may: build output or a cache, Can be deleted when
    /// unused, with no lock or git state to keep, whose only check a clean of old files sets aside
    /// is the recent-write check, so a process or a container still holds it back whole.
    #[test]
    fn a_kind_that_cleans_old_files_is_made_again_by_its_tool() {
        let opted: Vec<&str> = KINDS
            .iter()
            .filter(|kind| kind.old_files)
            .map(|kind| kind.id)
            .collect();
        assert_eq!(opted, ["go-build-cache", "cargo-target"]);
        for kind in KINDS.iter().filter(|kind| kind.old_files) {
            assert_eq!(kind.if_unused, Verdict::CanBeDeleted, "{}", kind.id);
            assert!(
                matches!(kind.matches, Match::Dir { .. } | Match::Home(_)),
                "{}",
                kind.id
            );
            assert!(
                kind.checks
                    .iter()
                    .any(|check| matches!(check, Check::RecentWrites)),
                "{}",
                kind.id
            );
            assert!(
                kind.checks.iter().all(|check| matches!(
                    check,
                    Check::Processes
                        | Check::ProjectProcesses
                        | Check::ContainerUses
                        | Check::RecentWrites
                )),
                "{}",
                kind.id
            );
        }
    }

    /// A part is judged by its item's checks run on it alone, so only a kind whose checks all
    /// look at the part's own folder may have parts: a tool's lock is the whole item's. And only
    /// what a command makes again goes in parts.
    #[test]
    fn a_kind_whose_folders_go_alone_is_build_output_judged_folder_by_folder() {
        for kind in KINDS.iter().filter(|kind| kind.parts) {
            assert_eq!(kind.if_unused, Verdict::CanBeDeleted, "{}", kind.id);
            assert!(
                matches!(kind.matches, Match::Dir { .. } | Match::Home(_)),
                "{}",
                kind.id
            );
            assert!(
                !kind
                    .checks
                    .iter()
                    .any(|check| matches!(check, Check::ToolLock(_) | Check::UnsavedGit)),
                "{}",
                kind.id
            );
        }
    }
}
