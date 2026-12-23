# Trubbish

A Prompting Time plugin that shows what uses the disk of the machine Prompting Time runs on. One
Rust binary (`bin/trubbish` runs `libexec/trubbish`): `trubbish run` is the start command, and each
action in `prompting-time-plugin.json` is a subcommand. The page is Solid on `solid-ditto` in `page/`.

## Checks before pushing

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                      # unit tests, and tests/blackbox against a temp state folder and a fake disk
(cd page && npm ci && npm test && npm run typecheck && npm run build)
```

`page/src/api.gen.ts` is generated from `src/page_types.rs`; `npm run generate:types` in `page/`
rewrites it, and `cargo test` fails while it is stale.

## Layout

- `src/disk/`: the `Disk` trait, the one way Trubbish reads the machine. `direct.rs` walks folders
  itself (`getattrlistbulk` on macOS for APFS private size and clone IDs, `read_dir` and `lstat`
  elsewhere), never following a link or crossing a volume; `fake.rs` reads a JSON fixture tree, which
  a debug build uses when `TRUBBISH_TEST_DISK` names one.
- `src/scan.rs`: walks the home folder and the temporary folder, counts hard links once, folds items
  under the size floor into their folder, and saves `scans/<time>.json` in the state folder.
- `src/run.rs`: the start command and `scan-now`; `src/status.rs`: status format 2;
  `src/settings.rs`: `schemas/settings.json` in `settings.toml`.
- `tests/blackbox/`: the real binary against a throwaway `XDG_STATE_HOME` and `HOME`.

## Rules

- **This repository is public** (github.com/mattliu-mygit/trubbish). Commit nothing that isn't:
  no personal paths, no employer names or hosts, no real IDs. Fixtures use neutral stand-ins such as
  `/home/me` and `repos/app`.
- **Only the confirmed clean deletes.** Nothing in Trubbish removes a file except the `clean` action
  after Prompting Time's confirmation (`--print`, then `--expect <fingerprint>`), through the
  sandboxed remover. Scans, status, the page, and the agent only read; the agent gets no delete tool
  and suggests items for Matt to select. Keep every new path that could delete behind that one
  confirmed action.
