# Trubbish

A Prompting Time plugin that shows what uses the disk and the memory of the machine Prompting Time
runs on. One
Rust binary (`bin/trubbish` runs `libexec/trubbish`): `trubbish run` is the start command, and each
action in `prompting-time-plugin.json` is a subcommand. The page is Solid on `solid-ditto` in `page/`.

## Checks before pushing

Run only what covers the change: fmt and clippy, plus the tests for the code you touched
(`cargo test --test blackbox <module>`, `cargo test <unit module>`, `cargo test --test replay` when
judging changed, `npx vitest run <files>` in `page/`). Run the whole list below only for a broad
change, such as a dependency bump or a change to shared types; other agents share this Mac.
GitHub Actions (`.github/workflows/ci.yml`) runs the whole list on macOS and Linux for every push
to `main` and every pull request; read its result rather than repeating it.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                      # unit tests; tests/blackbox against a temp state folder and a fake disk;
                                # tests/replay, past cleanup sessions' decisions as synthetic fixtures
(cd page && npm ci && npm test && npm run typecheck && npm run build)
```

`page/src/api.gen.ts` is generated from `src/page_types.rs`; `npm run generate:types` in `page/`
rewrites it, and `cargo test` fails while it is stale.

## Taking a new eevee or Ditto

Every product moves to the same eevee commit and Ditto version in one pass.

- **eevee:** read eevee's `AGENTS.md`, "Taking a new eevee", and the subjects with `!` in
  `git log --oneline <old>..<new>`. Set the one rev on `eevee`, `eevee-chat`, `eevee-os`, and the
  `eevee` dev-dependency, and on `prompting-time-plugin`'s rev, which pins its own `eevee-os`: take
  the Prompting Time commit that pins the same eevee rev, or the build has two `eevee-os`
  (`cargo tree -i eevee-os` shows one). Run `cargo update -p eevee -p eevee-chat -p eevee-os -p
  prompting-time-plugin`, then the checks.
- **Ditto:** read the release commits since the version `page/package.json` names: a breaking
  change says what to do instead. Set the exact version, `npm install` in `page/` to update the
  lockfile, then the page's checks.

## Layout

- `src/disk/`: the `Disk` trait, the one way Trubbish reads the machine and, through `remove`,
  deletes. `direct.rs` walks folders
  itself (`getattrlistbulk` on macOS for APFS private size and clone IDs, `read_dir` and `lstat`
  elsewhere), never following a link or crossing a volume; `processes.rs` reads the process table
  (libproc on macOS, `/proc` on Linux), `git.rs` asks git with optional locks off, `docker.rs` asks
  `docker system df -v` and `docker ps -a`; `fake.rs` reads a JSON fixture of all of it, which a
  debug build uses when `TRUBBISH_TEST_DISK` names one. `remove.rs` is the remover, `trubbish
  remove`, and `sandbox.rs` its per-request Seatbelt profile or Landlock rules. `helper.rs` is the
  `Disk` on Prompting Time's cloud instance, chosen when `PROMPTING_TIME_STORAGE_HELPER` names the
  storage helper's socket: the helper, which runs as root, lists sizes, says which processes use a
  path, and removes a folder, or holds a Check first one for 7 days in Prompting Time's holding
  folder, only for a request Prompting Time showed and Matt confirmed, once; a scan there walks
  `/data` and `/tmp`, and a clean takes only folders, not Docker's items.
- `src/clean.rs`: `clean --print`/`--expect`, which saves the request Matt confirmed (the agent's
  own, of only what it may clean, comes from `src/agent_clean.rs`); the clean `trubbish run` works
  through, its progress file, `clean-stop`, and the end summary. A finished
  clean takes what it removed out of the newest scan's file (`scan::drop_removed`) instead of
  scanning again.
- `src/held.rs`: `held`, what Prompting Time's storage helper holds for Trubbish, and `put-back
  --print`/`--expect`, which moves one back once Matt confirms a request naming its held ID.
- `src/kinds.rs`: `KINDS`, the one reviewed table of what Trubbish recognizes, its checks, how it
  would be removed, and its verdict when unused. Only what a command makes again may be Can be
  deleted; a kind holding the user's work is at most Check first.
- `src/checks.rs`: the in-use checks and the verdict; a check that can't read what it needs counts
  the item as in use. For a kind a command makes again, a recent write alone (no process, project
  process, lock, or container) makes it Check first, written recently, saying what cleaning it now
  costs (`checks::judge`, `clean::recent_cost`): a clean Matt confirms takes it, the agent's never
  whole; a kind holding work stays In use. `judge_parts` judges each folder in a kind whose folders go on their own
  (`Kind::parts`, Rust's `target/`), from the checks `scan.rs` ran on it alone (`Item::parts`, which
  `view` leaves out and `item-tree` prints with the tree); `clean.rs`'s `offered_as` is the one rule
  for whether a clean takes an item or such a folder. A kind with `Kind::old_files` (Rust's
  `target/`, Go's build cache) may lose only its files older than the recent-write window
  (`old-files:<path>`, `clean::How::OldFiles`) when only a recent write holds it or a part back:
  the scan records `old_files` (bytes and count) per item and part, and `clean::old_files_offer`
  is the one rule the page, `view`, the agent's tools, `plan`, and `Confirmed::reread` use. `src/keep.rs`: the Keep list (`keep.json` and the shared
  `~/.config/trubbish/keep`, whose line format README.md gives).
- `src/scan.rs`: walks the home folder and the temporary folder, counts hard links once, folds items
  under the size floor into their folder, recognizes and checks items, and saves
  `scans/<time>.json` in the state folder; `recheck` runs one item's checks again into the newest
  scan's file, as `drop_removed` rewrites it. `src/scan_progress.rs`: what a running scan has counted,
  its steps, the disk map so far (at most 150 tiles), and the last 50 lines of its log,
  `scan-progress.json`, written at most once a second, which `scan-progress` prints for the page.
- `src/history.rs`: `scans/history.jsonl`, pruning after each scan, each item's size a day
  before, and the totals rule: each byte counts once, in the innermost item that holds it.
- `src/chat.rs`: the chat on eevee-chat: the `Product` whose plan each chat's session opens with
  (the chat's chosen AI, model, and effort at `chat_level`, `auto` by default, Trubbish's tools,
  eevee-chat's read-only commands and Trubbish's (`reads`), eevee-chat's deny list over the whole
  state folder, and the shell's deletes by name (`deletes`) for Claude Code and Devin), the host
  `trubbish run` runs on a thread, and the chat actions, `chat-choices`, `chat-choose`, and the
  confirmed `chat-level` among them; its instructions hold the cleanup flow (one plan in two
  groups and one card, then one go-ahead). `src/tools.rs`: the agent's tools,
  served by `trubbish mcp`, which gets the variables choosing its disk on its command line
  (`tools::FORWARDED`); `clean` is the one that deletes (`src/agent_clean.rs`).
- `src/memory/`: memory, macOS only so far. `machine.rs` reads the pressure, page counts, swap, and
  each process (libproc, reusing `disk/processes.rs`'s; a debug build reads the fixture
  `TRUBBISH_TEST_PROCESSES` names); `groups.rs` puts each process in a group (app, agent, build,
  server, Docker, system, other) by its tree; `verdict.rs` judges each (Can be stopped, Check first,
  Never); `sample.rs`, a thread of `trubbish run`, samples every 10 s into `memory/now.json` and
  `ring.rs`'s `memory/samples.jsonl` (24 h, at most 1 MiB), and carries out the agent's
  `memory_stop`; `stop.rs` is `memory-stop --print`/`--expect` and the agent's `memory_stop`, which
  asks `trubbish run` through `memory/agent-stop.json`, either taking `pid:<pid>` for the group a
  process is in; `mod.rs` the `memory` action. `status.rs`
  adds the memory item beside the low-disk one.
- `src/run.rs`: the start command, which never scans as it starts, its schedule (off by
  default), and `scan-now`; `src/status.rs`: status format 2
  with the low-disk item; `src/settings.rs`: the settings Trubbish runs with, from `settings.toml`
  checked against `schemas/settings.json` by `prompting_time_plugin::settings`.
- Every child process starts under eevee-os's spawn lock (`eevee_os::spawn::Spawn`), which eevee
  takes for the agents it starts in `trubbish run`; `clippy.toml` refuses std's own `spawn`,
  `output`, and `status`.
- `examples/`: scrubbed examples of `settings.toml` and the shared Keep file, and the environment
  variables Trubbish reads (`examples/README.md`), which `settings.rs`'s, `keep.rs`'s, and
  `main.rs`'s tests check, so a change to a format or a variable changes its example too.
- `skills/use-trubbish/`: the skill that tells an agent how to use Trubbish's actions, not how to
  develop it; a change to an action, a verdict, or a safety rule changes it too.
- `scripts/build-release`: the release archives, one for macOS and one for `linux-x86_64`
  (Prompting Time's cloud instance, built in Docker on its image's Debian), each one folder with
  the manifest, `libexec/trubbish`, and the built page.
- `tests/blackbox/`: the real binary against a throwaway `XDG_STATE_HOME` and `HOME`, and with
  `Trubbish::on_helper` a stand-in for the storage helper (`fake_helper.rs`); the chat
  tests run eevee's stand-in CLIs from `eevee::fake` (the dev-dependency's `fake` feature), at
  the rev `Cargo.toml` pins.
- `tests/replay/`: each kept or removed item of three past cleanup sessions, as a synthetic fixture
  with the session's reason. Trubbish must never rate an item a session kept as Can be deleted.
  When a new kind or check changes a verdict, add the case here; the mapping from the real
  sessions stays outside this repository.

## Rules

- **This repository is public** (github.com/mattliu-mygit/trubbish). Commit nothing that isn't:
  no personal paths, no employer names or hosts, no real IDs. Fixtures use neutral stand-ins such as
  `/home/me` and `repos/app`.
- **Only a confirmed clean, or the agent's clean of rebuildable items, deletes.** Matt decided on
  2026-12-23 that the chat's agent may clean by itself. Nothing in Trubbish removes a file outside
  its own state folder (where `history.rs` deletes scans older than 30 days) except two paths, both
  through the sandboxed remover, which checks each item again just before it goes:
  - the `clean` action after Prompting Time's confirmation (`--print`, then `--expect
    <fingerprint>`), or on the cloud instance through Prompting Time's storage helper, which takes
    that fingerprint; every confirmed action refuses `--expect` from a process the agent started
    (prompting-time-plugin's `confirm::confirm`, by `eevee_os::agent::started_by_agent`) and from
    one whose parent isn't Prompting Time (the black-box tests stand in for it with
    `PROMPTING_TIME_PLUGIN_TEST_CONFIRM=1`, which only a debug build reads);
  - the agent's `clean` tool (`src/agent_clean.rs`), which `trubbish run` carries out: only items
    the newest scan offers (`clean::offered`), or folders in one that go on their own
    (`clean::plan`'s parts), or the old files `clean::old_files_offer` offers, whose verdict is Can
    be deleted, of a kind a command
    makes again, going by their tool's command or file by file (`agent_clean::may`, which the
    remover reads again for the agent's request). Never Check first, In use, Kept, protected,
    Docker's, or anything on the cloud instance, with one exception Matt decided on 2026-12-23:
    the old files of build output held back only by a recent write, newer files staying. The progress records it as the agent's.
  Scans, status, and the page only read; the agent has no other delete path, suggests everything
  else on a card whose Clean these runs the confirmed action, and is told never to delete with its
  shell. Keep every new path that could delete behind one of these two, and never widen what
  `agent_clean::may` allows without Matt's decision.
- **Only a confirmed `memory-stop`, or the agent's stop of Can be stopped groups, signals a
  process.** Matt decided on 2026-12-23 that the chat's agent may stop leftovers by itself, and
  that a process launchd holds, seen so 10 minutes, whose working folder was deleted, at any CPU,
  or whose script's folder is missing, under 10% CPU, is one, stopped by `pid:<pid>` however
  small. Nothing
  in Trubbish sends a signal or quits an app except `memory/stop.rs`, on two paths: the
  `memory-stop` action after Prompting Time's confirmation (`--print`, then `--expect
  <fingerprint>`, refused from a process the agent started), and the agent's `memory_stop` tool,
  which `trubbish run` carries out from its sampler's in-memory verdicts, never from
  `memory/now.json` or another file the agent's shell could rewrite: the tool only writes the
  group IDs and waits, and the sampler samples at once and stops only groups that sample and the
  one before rate Can be stopped (`stop::for_agent`, `Sampler::may_stop`). Both check each group
  again just before (the same first process ID and start time, the same verdict) and, judged
  from the processes then, never signal a group that is Never: the system's, other users',
  Prompting Time and what it started, Trubbish and the chat's own agent. The agent's shell is refused `kill`, `pkill`, `killall`, and `osascript`
  (`chat.rs`'s `deletes::STOPS`). Apart from them, only the runner for the programs Trubbish
  runs itself, such as `git` and `docker` (`disk/command.rs`, eevee-os's `process::run_with`),
  signals, and only such a program's tree: its process group once it exits, and the groups it
  started too when it runs past its limit. Keep every new path that could signal a process behind one of
  these two, and never widen what the agent may stop without Matt's decision.
