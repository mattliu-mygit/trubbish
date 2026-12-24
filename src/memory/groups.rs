//! Each process to a group, by the tree of processes that started it:
//!
//! - **system**: another user's, or the system's own (`/System`, `/usr/libexec`, `/usr/sbin`,
//!   `/sbin`, launchd), all in one group;
//! - **agent**: the nearest agent CLI above it or itself (`claude`, `codex`, `devin`,
//!   `cursor-agent`), with everything it started, labeled by its folder;
//! - **build** or **server**: the topmost build tool (`cargo`, `rustc`, `node`, `go`, `python`,
//!   ...) or server (`vite`, `next`, `rust-analyzer`, `gopls`, `tsserver`, `http.server`, ...)
//!   above it, short of an app, and everything it started: a server when any of them is one;
//! - **app** or **docker**: the app whose bundle (the outermost `.app` in its program's path) it
//!   or the nearest process above it runs from, all helpers together; OrbStack and Docker Desktop
//!   are Docker's VM;
//! - **other**: anything else of the user's, by the topmost process above it.
//!
//! A group's ID is its kind, its first process's ID, and that process's start time, so it stays
//! the same across samples and never names a later process that reuses the ID.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use super::Proc;
use crate::page_types::MemoryKind;

pub const AGENTS: [&str; 4] = ["claude", "codex", "devin", "cursor-agent"];

const BUILDS: [&str; 34] = [
    "cargo",
    "rustc",
    "rustdoc",
    "build-script-build",
    "cc",
    "c++",
    "clang",
    "clang++",
    "gcc",
    "g++",
    "ld",
    "ld64",
    "ld.lld",
    "node",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "go",
    "python",
    "python3",
    "pytest",
    "make",
    "cmake",
    "ninja",
    "swift",
    "swiftc",
    "xcodebuild",
    "tsc",
    "vitest",
    "jest",
    "gradle",
];

const SERVERS: [&str; 12] = [
    "vite",
    "next",
    "next-server",
    "rust-analyzer",
    "gopls",
    "tsserver",
    "typescript-language-server",
    "http.server",
    "webpack-dev-server",
    "pyright-langserver",
    "uvicorn",
    "gunicorn",
];

/// Programs that run a script named by their first argument, such as `node vite.js`.
const INTERPRETERS: [&str; 6] = ["node", "bun", "deno", "python", "python3", "ruby"];

/// The bundle names that are Docker's VM.
const DOCKER: [&str; 2] = ["OrbStack.app", "Docker.app"];

/// Shells, which run a script named by their first argument that isn't a flag, such as `sh
/// /tmp/x/run.sh`.
const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", "ksh", "fish"];

/// The system's own programs.
const SYSTEM: [&str; 5] = [
    "/System/",
    "/usr/libexec/",
    "/usr/sbin/",
    "/sbin/",
    "/Library/Apple/",
];

/// One group: its kind, its first process, and its processes, as indexes into the reading.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub kind: MemoryKind,
    /// None for the system's group.
    pub root: Option<usize>,
    pub members: Vec<usize>,
    /// An app's bundle.
    pub bundle: Option<PathBuf>,
}

/// What a process is called by: its name, its program's file name, and for an interpreter its
/// script's (`node …/vite.js` is `vite`) or module's (`python -m http.server`).
pub fn programs(proc: &Proc) -> Vec<String> {
    let mut names = vec![proc.name.to_lowercase()];
    if let Some(first) = proc.args.first() {
        let program = base(first).to_lowercase();
        let interpreter = is_interpreter(&program);
        names.push(program.clone());
        if interpreter {
            let mut rest = proc.args[1..].iter();
            while let Some(arg) = rest.next() {
                if arg == "-m" {
                    names.extend(rest.next().cloned());
                    break;
                }
                if !arg.starts_with('-') {
                    names.push(script(arg));
                    break;
                }
                if takes_value(&program, arg) {
                    rest.next();
                }
            }
        }
    }
    names
}

/// The script an interpreter or a shell runs, such as `/tmp/x/run.sh` for `sh /tmp/x/run.sh
/// build`, from its working folder when relative, past the options and their values (`node -r
/// dotenv/config server.js` runs `server.js`); None for a program that runs no script, or one
/// given a command or module (`sh -c …`, `python -m …`).
pub fn script_path(proc: &Proc) -> Option<PathBuf> {
    let program = base(proc.args.first()?).to_lowercase();
    if !is_interpreter(&program) && !SHELLS.contains(&program.as_str()) {
        return None;
    }
    let mut rest = proc.args[1..].iter();
    let arg = loop {
        let arg = rest.next()?;
        if is_command(arg) {
            return None;
        }
        if !arg.starts_with('-') {
            break arg;
        }
        if takes_value(&program, arg) {
            rest.next();
        }
    };
    let path = Path::new(arg);
    if path.is_absolute() {
        Some(path.to_owned())
    } else {
        proc.cwd.as_ref().map(|cwd| cwd.join(path))
    }
}

/// Whether `arg` gives an interpreter or a shell a command or module rather than a script.
fn is_command(arg: &str) -> bool {
    matches!(arg, "-c" | "-m" | "-e" | "--eval")
}

/// Whether `arg` is an option of the interpreter `program`'s that takes the next argument as its
/// value, such as node's `-r dotenv/config`, so the value isn't the script. `--require=x` and
/// `-rx` are one argument, and so need nothing here.
fn takes_value(program: &str, arg: &str) -> bool {
    let options: &[&str] = match program {
        "node" | "bun" => &[
            "-r",
            "--require",
            "--preload",
            "--loader",
            "--experimental-loader",
            "--import",
            "-C",
            "--conditions",
        ],
        "ruby" => &["-I", "-r"],
        _ if program.starts_with("python") => &["-W", "-X"],
        _ => &[],
    };
    options.contains(&arg)
}

/// Whether `program`, lowercase, runs a script its first argument names.
fn is_interpreter(program: &str) -> bool {
    INTERPRETERS.contains(&program) || program.starts_with("python")
}

/// A path's file name.
fn base(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

/// A script's file name without its extension, such as `vite` for `…/bin/vite.js`.
fn script(path: &str) -> String {
    let name = base(path);
    for extension in [".js", ".mjs", ".cjs", ".ts", ".py"] {
        if let Some(stem) = name.strip_suffix(extension) {
            return stem.to_owned();
        }
    }
    name
}

fn is_build(proc: &Proc) -> bool {
    programs(proc).iter().any(|name| {
        BUILDS.contains(&name.as_str()) || (name.starts_with("python") && !name.contains('.'))
    })
}

pub fn is_server(proc: &Proc) -> bool {
    programs(proc)
        .iter()
        .any(|name| SERVERS.contains(&name.as_str()))
}

/// Whether a build or server group may start here.
pub fn is_tool(proc: &Proc) -> bool {
    bundle(proc).is_none() && (is_build(proc) || is_server(proc))
}

pub fn is_agent(proc: &Proc) -> bool {
    bundle(proc).is_none()
        && programs(proc)
            .iter()
            .any(|name| AGENTS.contains(&name.as_str()))
}

pub fn is_system(proc: &Proc) -> bool {
    !proc.mine
        || proc.pid <= 1
        || proc.exe.as_ref().is_some_and(|exe| {
            let exe = exe.to_string_lossy();
            SYSTEM.iter().any(|prefix| exe.starts_with(prefix))
        })
}

/// The outermost `.app` in the program's path, such as `/Applications/Google Chrome.app` for its
/// helpers inside it; none inside a framework, such as the `Python.app` that runs `python3`.
pub fn bundle(proc: &Proc) -> Option<PathBuf> {
    let exe = proc.exe.as_ref()?;
    let mut so_far = PathBuf::new();
    for part in exe.components() {
        so_far.push(part);
        let name = part.as_os_str().to_string_lossy();
        if name.ends_with(".framework") {
            return None;
        }
        if name.ends_with(".app") {
            return Some(so_far);
        }
    }
    None
}

/// The processes above `at`, nearest first, short of launchd; a missing parent or a loop ends it.
pub fn ancestors(procs: &[Proc], by_pid: &HashMap<u32, usize>, at: usize) -> Vec<usize> {
    let mut chain = Vec::new();
    let mut here = at;
    while chain.len() < 128 {
        let parent = procs[here].ppid;
        if parent <= 1 || parent == procs[here].pid {
            break;
        }
        let Some(&next) = by_pid.get(&parent) else {
            break;
        };
        if next == at || chain.contains(&next) {
            break;
        }
        chain.push(next);
        here = next;
    }
    chain
}

pub fn index(procs: &[Proc]) -> HashMap<u32, usize> {
    procs
        .iter()
        .enumerate()
        .map(|(at, proc)| (proc.pid, at))
        .collect()
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    System,
    Agent(usize),
    Tool(usize),
    App(PathBuf),
    Other(usize),
}

/// Every process in a group; the system's group first when there is one.
pub fn group(procs: &[Proc]) -> Vec<Group> {
    let by_pid = index(procs);
    let mut keys: BTreeMap<Key, Vec<usize>> = BTreeMap::new();
    for at in 0..procs.len() {
        keys.entry(key(procs, &by_pid, at)).or_default().push(at);
    }
    keys.into_iter()
        .map(|(key, members)| match key {
            Key::System => Group {
                kind: MemoryKind::System,
                root: None,
                members,
                bundle: None,
            },
            Key::Agent(root) => Group {
                kind: MemoryKind::Agent,
                root: Some(root),
                members,
                bundle: None,
            },
            Key::Tool(root) => Group {
                kind: if members.iter().any(|&at| is_server(&procs[at])) {
                    MemoryKind::Server
                } else {
                    MemoryKind::Build
                },
                root: Some(root),
                members,
                bundle: None,
            },
            Key::App(bundle) => {
                let in_bundle = |at: &usize| self::bundle(&procs[*at]).as_ref() == Some(&bundle);
                // The main process: one in the bundle whose parent isn't, the earliest started.
                let root = (members.iter().copied())
                    .filter(in_bundle)
                    .filter(|&at| {
                        (by_pid.get(&procs[at].ppid))
                            .is_none_or(|parent| !members.contains(parent) || !in_bundle(parent))
                    })
                    .min_by_key(|&at| (procs[at].start, procs[at].pid))
                    .or_else(|| members.first().copied());
                let docker = (bundle.file_name())
                    .is_some_and(|name| DOCKER.iter().any(|docker| name == *docker));
                Group {
                    kind: if docker {
                        MemoryKind::Docker
                    } else {
                        MemoryKind::App
                    },
                    root,
                    members,
                    bundle: Some(bundle),
                }
            }
            Key::Other(root) => Group {
                kind: MemoryKind::Other,
                root: Some(root),
                members,
                bundle: None,
            },
        })
        .collect()
}

fn key(procs: &[Proc], by_pid: &HashMap<u32, usize>, at: usize) -> Key {
    if is_system(&procs[at]) {
        return Key::System;
    }
    let chain: Vec<usize> = std::iter::once(at)
        .chain(ancestors(procs, by_pid, at))
        .collect();
    if let Some(&agent) = chain.iter().find(|&&up| is_agent(&procs[up])) {
        return Key::Agent(agent);
    }
    let short_of_app = chain
        .iter()
        .take_while(|&&up| bundle(&procs[up]).is_none() && !is_system(&procs[up]));
    if let Some(&tool) = short_of_app.filter(|&&up| is_tool(&procs[up])).last() {
        return Key::Tool(tool);
    }
    if let Some(bundle) = chain.iter().find_map(|&up| bundle(&procs[up])) {
        return Key::App(bundle);
    }
    Key::Other(*chain.last().expect("the chain holds the process itself"))
}

/// A group's ID: its kind, its first process's ID, and that process's start time, such as
/// `build:41234:1798040000`; `system` for the system's.
pub fn id(group: &Group, procs: &[Proc]) -> String {
    match (group.kind, group.root.map(|at| &procs[at])) {
        (MemoryKind::System, _) | (_, None) => "system".to_string(),
        (kind, Some(root)) => format!(
            "{}:{}:{}",
            super::sample::kind_word(kind),
            root.pid,
            root.start
        ),
    }
}

/// Each process's group's ID in `groups`, `group(procs)`, by the process's ID: what a stop of
/// `pid:<pid>` names.
pub fn ids(groups: &[Group], procs: &[Proc]) -> HashMap<u32, String> {
    groups
        .iter()
        .flat_map(|group| {
            let id = id(group, procs);
            (group.members.iter()).map(move |&at| (procs[at].pid, id.clone()))
        })
        .collect()
}

/// A group's label and folder: a command such as `cargo test` and `~/repos/app`, an agent's CLI
/// and its folder, an app's name.
pub fn label(group: &Group, procs: &[Proc], home: &Path) -> (String, Option<String>) {
    let Some(root) = group.root.map(|at| &procs[at]) else {
        return ("macOS and other users".into(), None);
    };
    let place = root.cwd.as_ref().map(|cwd| from_home(cwd, home));
    match group.kind {
        MemoryKind::App | MemoryKind::Docker => {
            let name = (group.bundle.as_ref())
                .and_then(|bundle| bundle.file_stem())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.name.clone());
            (name, None)
        }
        MemoryKind::Agent => {
            let name = (programs(root).into_iter())
                .find(|name| AGENTS.contains(&name.as_str()))
                .unwrap_or_else(|| root.name.clone());
            (name, place)
        }
        MemoryKind::Build | MemoryKind::Server => (command(root), place),
        MemoryKind::Other | MemoryKind::System => (root.name.clone(), place),
    }
}

/// A command in a few words: its program, or an interpreter's script or module, and up to two
/// words after it that aren't flags or paths, such as `cargo test`, `npm run dev`, or `vite`.
pub fn command(proc: &Proc) -> String {
    let Some(first) = proc.args.first() else {
        return proc.name.clone();
    };
    let mut program = base(first);
    let mut rest = &proc.args[1..];
    if is_interpreter(&program.to_lowercase()) {
        let mut at = 0;
        while at < rest.len() {
            if rest[at] == "-m" && at + 1 < rest.len() {
                program = rest[at + 1].clone();
                rest = &rest[at + 2..];
                break;
            }
            if !rest[at].starts_with('-') {
                program = script(&rest[at]);
                rest = &rest[at + 1..];
                break;
            }
            at += 1;
        }
    }
    let mut words = vec![program];
    words.extend(
        rest.iter()
            .take_while(|arg| !arg.starts_with('-') && !arg.contains('/') && arg.len() <= 24)
            .take(2)
            .cloned(),
    );
    words.join(" ")
}

/// `path` from `~`, such as `~/repos/app`; the path itself outside the home folder.
pub fn from_home(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A process of the user's, started at `pid * 10`.
    pub fn proc(pid: u32, ppid: u32, args: &[&str], cwd: &str) -> Proc {
        Proc {
            pid,
            ppid,
            start: i64::from(pid) * 10,
            mine: true,
            name: args.first().map(|arg| base(arg)).unwrap_or_default(),
            exe: args.first().map(PathBuf::from),
            cwd: Some(PathBuf::from(cwd)),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            footprint: 100,
            cpu_ns: 0,
            cwd_deleted: false,
            script_folder_missing: false,
        }
    }

    /// The groups as (kind, label, folder, member pids).
    fn grouped(procs: &[Proc]) -> Vec<(MemoryKind, String, Option<String>, Vec<u32>)> {
        let home = Path::new("/home/me");
        group(procs)
            .iter()
            .map(|group| {
                let (label, place) = label(group, procs, home);
                let mut pids: Vec<u32> = group.members.iter().map(|&at| procs[at].pid).collect();
                pids.sort();
                (group.kind, label, place, pids)
            })
            .collect()
    }

    #[test]
    fn an_apps_helpers_and_what_its_shells_run_go_with_it_but_a_build_is_its_own() {
        let chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
        let helper = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)";
        let terminal = "/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
        let mut system = proc(5, 1, &["/usr/libexec/logd"], "/");
        system.mine = false;
        let procs = [
            proc(10, 1, &[chrome], "/"),
            proc(11, 10, &[helper, "--type=renderer"], "/"),
            proc(12, 10, &[helper, "--type=gpu"], "/"),
            proc(20, 1, &[terminal], "/"),
            proc(21, 20, &["/bin/zsh", "-l"], "/home/me"),
            proc(
                22,
                21,
                &["/home/me/.cargo/bin/cargo", "test", "--workspace"],
                "/home/me/repos/app",
            ),
            proc(
                23,
                22,
                &["/home/me/repos/app/target/debug/deps/app-0f1e"],
                "/home/me/repos/app",
            ),
            proc(
                24,
                22,
                &[
                    "/home/me/.rustup/toolchains/stable/bin/rustc",
                    "--crate-name",
                    "app",
                ],
                "/home/me/repos/app",
            ),
            system,
            proc(
                6,
                1,
                &["/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock"],
                "/",
            ),
            proc(
                30,
                1,
                &["/opt/homebrew/bin/postgres", "-D", "/opt/homebrew/var/pg"],
                "/",
            ),
        ];
        assert_eq!(
            grouped(&procs),
            [
                (
                    MemoryKind::System,
                    "macOS and other users".into(),
                    None,
                    vec![5, 6]
                ),
                (
                    MemoryKind::Build,
                    "cargo test".into(),
                    Some("~/repos/app".into()),
                    vec![22, 23, 24]
                ),
                (
                    MemoryKind::App,
                    "Google Chrome".into(),
                    None,
                    vec![10, 11, 12]
                ),
                (MemoryKind::App, "Terminal".into(), None, vec![20, 21]),
                (
                    MemoryKind::Other,
                    "postgres".into(),
                    Some("/".into()),
                    vec![30]
                ),
            ]
        );
        let groups = group(&procs);
        let chrome = groups
            .iter()
            .find(|group| {
                group
                    .bundle
                    .as_ref()
                    .is_some_and(|b| b.ends_with("Google Chrome.app"))
            })
            .unwrap();
        assert_eq!(procs[chrome.root.unwrap()].pid, 10);
    }

    #[test]
    fn an_agent_holds_everything_it_started_and_a_left_behind_build_or_server_is_its_own() {
        let procs = [
            proc(40, 1, &["/home/me/.local/bin/claude"], "/home/me/repos/app"),
            proc(
                41,
                40,
                &["/bin/zsh", "-c", "cargo build"],
                "/home/me/repos/app",
            ),
            proc(
                42,
                41,
                &["/home/me/.cargo/bin/cargo", "build"],
                "/home/me/repos/app",
            ),
            proc(
                43,
                42,
                &["/home/me/.rustup/toolchains/stable/bin/rustc"],
                "/home/me/repos/app",
            ),
            // A nested agent is its own session.
            proc(
                44,
                40,
                &[
                    "/usr/local/bin/node",
                    "/usr/local/lib/node_modules/@openai/codex/bin/codex.js",
                    "exec",
                ],
                "/home/me/repos/lib",
            ),
            // Left behind: its agent ended, launchd took it.
            proc(
                50,
                1,
                &["/home/me/.cargo/bin/cargo", "test"],
                "/home/me/repos/old",
            ),
            proc(
                51,
                50,
                &["/home/me/repos/old/target/debug/deps/old-1a2b"],
                "/home/me/repos/old",
            ),
            proc(
                60,
                1,
                &[
                    "/usr/local/bin/node",
                    "/home/me/repos/web/node_modules/.bin/npm",
                    "run",
                    "dev",
                ],
                "/home/me/repos/web",
            ),
            proc(
                61,
                60,
                &[
                    "/usr/local/bin/node",
                    "/home/me/repos/web/node_modules/vite/bin/vite.js",
                ],
                "/home/me/repos/web",
            ),
            proc(
                70,
                1,
                &["/usr/bin/python3", "-m", "http.server", "8000"],
                "/home/me/site",
            ),
            // Python's own Python.app, inside its framework, is no app.
            proc(
                80,
                1,
                &[
                    "/Library/Frameworks/Python.framework/Versions/3.12/Resources/Python.app/Contents/MacOS/Python",
                    "-m",
                    "pytest",
                ],
                "/home/me/repos/py",
            ),
        ];
        assert_eq!(
            grouped(&procs),
            [
                (
                    MemoryKind::Agent,
                    "claude".into(),
                    Some("~/repos/app".into()),
                    vec![40, 41, 42, 43]
                ),
                (
                    MemoryKind::Agent,
                    "codex".into(),
                    Some("~/repos/lib".into()),
                    vec![44]
                ),
                (
                    MemoryKind::Build,
                    "cargo test".into(),
                    Some("~/repos/old".into()),
                    vec![50, 51]
                ),
                (
                    MemoryKind::Server,
                    "npm run dev".into(),
                    Some("~/repos/web".into()),
                    vec![60, 61]
                ),
                (
                    MemoryKind::Server,
                    "http.server 8000".into(),
                    Some("~/site".into()),
                    vec![70]
                ),
                (
                    MemoryKind::Build,
                    "pytest".into(),
                    Some("~/repos/py".into()),
                    vec![80]
                ),
            ]
        );
    }
}
