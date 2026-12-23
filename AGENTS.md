# Trubbish

A Prompting Time plugin that shows what uses the disk of the machine Prompting Time runs on. One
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
- `src/clean.rs`: `clean --print`/`--expect`, the only code that makes a `Confirmed`; the clean
  `trubbish run` works through, its progress file, `clean-stop`, and the end summary. A finished
  clean takes what it removed out of the newest scan's file (`scan::drop_removed`) instead of
  scanning again.
- `src/held.rs`: `held`, what Prompting Time's storage helper holds for Trubbish, and `put-back
  --print`/`--expect`, which moves one back once Matt confirms a request naming its held ID.
- `src/kinds.rs`: `KINDS`, the one reviewed table of what Trubbish recognizes, its checks, how it
  would be removed, and its verdict when unused. Only what a command makes again may be Can be
  deleted; a kind holding the user's work is at most Check first.
- `src/checks.rs`: the in-use checks and the verdict; a check that can't read what it needs counts
  the item as in use. `src/keep.rs`: the Keep list (`keep.json` and the shared
  `~/.config/trubbish/keep`, whose line format README.md gives).
- `src/scan.rs`: walks the home folder and the temporary folder, counts hard links once, folds items
  under the size floor into their folder, recognizes and checks items, and saves
  `scans/<time>.json` in the state folder. `src/scan_progress.rs`: what a running scan has counted,
  its steps, the disk map so far (at most 150 tiles), and the last 50 lines of its log,
  `scan-progress.json`, written at most once a second, which `scan-progress` prints for the page.
- `src/history.rs`: `scans/history.jsonl`, pruning after each scan, each item's size a day
  before, and the totals rule: each byte counts once, in the innermost item that holds it.
- `src/chat.rs`: the chat on eevee-chat: the `Product` whose plan each chat's session opens with
  (the chat's chosen AI, model, and effort at `chat_level`, Trubbish's tools, the read-only commands, eevee-chat's deny
  list over the whole state folder), the host `trubbish run` runs on a thread, and the chat
  actions, `chat-choices` and `chat-choose` among them. `src/tools.rs`: the agent's tools, served by `trubbish mcp`; there is no delete tool.
- `src/run.rs`: the start command, which never scans as it starts, its schedule (off by
  default), and `scan-now`; `src/status.rs`: status format 2
  with the low-disk item; `src/settings.rs`: `schemas/settings.json` in `settings.toml`.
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
- **Only the confirmed clean deletes.** Nothing in Trubbish removes a file outside its own state
  folder (where `history.rs` deletes scans older than 30 days) except the `clean` action
  after Prompting Time's confirmation (`--print`, then `--expect <fingerprint>`), through the
  sandboxed remover, or on the cloud instance through Prompting Time's storage helper, which takes
  that fingerprint. Scans, status, the page, and the agent only read; the agent gets no delete tool
  and suggests items for Matt to select, and every confirmed action refuses `--expect` from a
  process the agent started (`eevee_chat::started_by_agent`). Keep every new path that could delete behind that one
  confirmed action.
