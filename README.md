# Trubbish

A [Prompting Time](https://github.com/mattliu-mygit/prompting-time) plugin that shows what uses the
disk of the machine Prompting Time runs on.

Trubbish scans your home folder and the temporary folder when it starts and when you choose
**Scan now**. Its page lists the largest folders and files with two sizes:

- **frees**: what deleting it would free. On APFS this is the private size, which leaves out blocks
  shared with clones and snapshots, so a pnpm `node_modules` of cloned packages shows the few MiB it
  holds alone rather than the hundreds `du` reports. Hard links count once.
- **on disk**: its blocks, what `du` counts.

It never follows a link, never crosses to another volume, and never downloads iCloud files. Folders
macOS keeps from apps without Full Disk Access show as **Not readable**.

## What it recognizes, and whether it can go

Trubbish labels what it recognizes: Rust `target/` folders beside a `Cargo.toml`, `node_modules`
beside a `package.json`, git worktrees and repositories, the uv, Go, gopls, npm, pnpm, Yarn, pip,
and Homebrew caches, Whooper's cache, Codex and Claude Code transcripts, and Docker's volumes,
images, and build cache. Anything else stays in the size list and is never offered.

Each item is checked against the machine, not any app's records:

- **Processes:** a process works in it or holds a file in it, or, for build output, works anywhere
  in its project.
- **Tool lock:** its tool holds its lock (uv's `.lock`) or runs (`gopls`, Whooper, Codex).
- **Containers:** a Docker container uses the volume, was made from the image, or mounts a folder in
  it. Trubbish asks Docker only when its daemon already runs, so a scan never starts OrbStack's or
  Docker Desktop's VM.
- **Unsaved git work:** uncommitted files, commits on no remote, or commits no branch holds.
- **Written recently:** something in it was written in the last 24 hours (the `recent_hours`
  setting). Transcripts are offered only once nothing in them is 30 days new.

What a command makes again and nothing uses is **Can be deleted**; what holds your work and nothing
uses, such as a clean worktree or old transcripts, is **Check first**; anything a check finds in
use is **In use**, with the reason. A check that can't read what it needs counts the item as in
use. `explain <path>` prints all of it for one item. Trubbish only reads; it deletes nothing yet.

## The Keep list

Anything on the Keep list is never offered, nor anything inside it or holding it. The page's
**Keep** button and `keep <path> --why <text>` write `keep.json` in the state folder; `unkeep
<path>` takes an entry off. Other agents and scripts append to `~/.config/trubbish/keep`
(`$XDG_CONFIG_HOME/trubbish/keep`), which Trubbish only reads, one entry per line:

```text
# Lines starting with # are skipped.
/tmp/review-pr-12 # session x reviews PR 12 here; keep until it merges
~/scratch/benchmarks # baseline results
docker:volume:app_db # local database for the app's tests
```

A path, then ` # ` and why. `~/` starts at the home folder; a Docker item is named by its ID as
`explain` shows it. To add one from a shell:
`echo '/tmp/review-pr-12 # session x reviews here' >> ~/.config/trubbish/keep`.

## Install from a checkout

```sh
cargo build --release && mkdir -p libexec && install -m 755 target/release/trubbish libexec/trubbish
(cd page && npm ci && npm run build)
```

Then add the folder in Prompting Time's plugins. Its state is in `~/.local/state/trubbish`
(`$XDG_STATE_HOME/trubbish`): one JSON file per scan in `scans/`, `keep.json`, and `settings.toml`.
