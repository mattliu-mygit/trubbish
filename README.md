# Trubbish

A [Prompting Time](https://github.com/mattliu-mygit/prompting-time) plugin that shows what uses the
disk of the machine Prompting Time runs on.

Trubbish scans your home folder and the temporary folder when it starts, every 6 hours (the
`scan_every_hours` setting, counted in clock time, so a Mac that slept through a scan scans soon
after waking), and when you choose **Scan now**, one scan at a time. Its page lists the largest folders and files with two sizes:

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
- **Containers:** a Docker container uses the volume, was made from the image, or, running, mounts
  a folder in it or one that holds it, such as a project mounted for its `node_modules`. Trubbish
  asks Docker only when its daemon already runs, so a scan never starts OrbStack's or Docker
  Desktop's VM.
- **Unsaved git work:** uncommitted files, commits on no remote, or commits no branch holds.
- **Written recently:** something in it was written in the last 24 hours (the `recent_hours`
  setting). Transcripts are offered only once nothing in them is 30 days new.

What a command makes again and nothing uses is **Can be deleted**; what holds your work and nothing
uses, such as a clean worktree or old transcripts, is **Check first**; anything a check finds in
use is **In use**, with the reason. A check that can't read what it needs counts the item as in
use. An item is no safer than anything inside it: a repository holding a worktree with unpushed
commits is In use too, its reason naming the worktree. `explain <path>` prints all of it for one item. Trubbish only reads; it deletes nothing yet
but its own scans older than 30 days.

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

## Totals, history, and the low-disk warning

The page and the menu bar give two totals from the newest scan: what **can be deleted** and what to
**check first**. Items nest, such as a worktree and the `target/` inside it, and each byte counts
once, in the innermost item that holds it, under that item's verdict. A 10 GiB worktree to check
first holding an 8 GiB `target/` that can be deleted adds 8 GiB to Can be deleted and 2 GiB to
Check first. A view's **frees** on the page is what deleting every item it shows would free, so
there the worktree counts its whole 10 GiB.

Trubbish keeps 30 days of scans. Each scan adds a line to `scans/history.jsonl` (free, used, and
the two totals), which the page charts, and each item notes its size in the scan nearest 24 hours
before, 12 to 36 hours before, which the page shows as such as **+18 GiB since yesterday**. After
each scan, scan files and lines older than 30 days are deleted.

The menu bar reads such as **358 GiB free · 150 GiB can be deleted**, free space read from the
volume each time. Below 50 GiB free (the `low_disk_gib` setting), Needs you lists **Disk almost
full: 41 GiB free · 150 GiB can be deleted**, which opens the page, until there is more free again.

## The page

The page leads with what can be deleted and the 30-day chart, then a disk map: each tile's area is
what deleting it frees, red for Can be deleted, amber for Check first, gray for in use, kept, or not
labeled, grouped by the folders in the home folder, with the temporary folder as one group; a
group under 1% of the map that offers nothing joins Everything else. Each
byte is in the innermost item holding it, as the totals count it, and Docker's items stay off the
map, since their bytes are inside Docker's disk image, which the map counts in its folder. Clicking a
tile shows its row: an item's in the list, switching the view if it must; a folder's in the size
list, opened to it.

The list below shows one view at a time. What it offers for cleaning has a checkbox; what's in use
or kept follows, without one. Checked rows stay checked in every view, and the header reads such as
**2 selected · frees 156 GiB · 1 not shown**; an item a new scan finds in use or gone is unchecked.
**Clean** stays off until cleaning arrives.

## Install from a checkout

```sh
cargo build --release && mkdir -p libexec && install -m 755 target/release/trubbish libexec/trubbish
(cd page && npm ci && npm run build)
```

Until Ditto 0.10.0 is published, the page builds only with a pack of Ditto's `trubbish-parts`
branch installed after `npm ci` (`npm install --no-save <pack>.tgz`); AGENTS.md says more.

Then add the folder in Prompting Time's plugins. Its state is in `~/.local/state/trubbish`
(`$XDG_STATE_HOME/trubbish`): one JSON file per scan and `history.jsonl` in `scans/`, `keep.json`,
and `settings.toml`.
