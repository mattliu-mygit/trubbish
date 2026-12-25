---
name: use-trubbish
description: Use when the disk is full or nearly full, when asked what is using disk space or memory, what can be deleted, or to free space, clean build output or caches, or stop leftover processes on a machine where the Trubbish plugin for Prompting Time runs.
---

# Use Trubbish to audit and free disk space

Trubbish scans the home and temporary folders, labels what it recognizes (Rust `target/`,
`node_modules`, package caches, git worktrees, agent transcripts, Docker items), and gives each a
verdict from checks against the machine. You read its verdicts with its CLI. **You never delete:**
the user deletes by confirming a clean in Prompting Time.

## Safety rules (read first)

- **Never run a confirm action with `--expect`**: `clean`, `memory-stop`, `put-back`,
  `chat-level`, `chat-answer`. Prompting Time adds `--expect <fingerprint>` itself after the user
  confirms. Trubbish refuses `--expect` unless Prompting Time runs it ("only Prompting Time's
  confirmation runs this; nothing ran") and when `EEVEE_CHAT_AGENT` is set. Those refusals stop a
  mistake, not you: this rule does. Never unset that variable or set
  `PROMPTING_TIME_PLUGIN_TEST_CONFIRM`.
- **Never delete with your shell** (`rm`, `git clean`, `git worktree remove`, `cargo clean`,
  `docker prune`, `mv` to the Trash, ...), even for an item Trubbish rates Can be deleted. A clean
  checks each item again just before it goes, archives a worktree's work, and runs in a sandbox;
  your `rm` does none of that.
- **Trubbish never deletes these**, and neither do you: the home folder, `~/.ssh`, `~/.gnupg`, the
  Keychains, iCloud Drive and other cloud drives, Prompting Time's own folder, anything in a
  repository's `.git`, anything outside the home and temporary folders, a repository's main
  checkout, and in `~/Documents` and `~/Desktop` anything but build output and caches.
- **In use, Kept, and Check first are not yours to override.** Report the reasons; the user decides.
- **Never edit Trubbish's state files** (`scans/`, `keep.json`, `clean/`, `memory/`, `chats/`,
  `settings.toml`). Use the actions below.
- **Never change `chat_level`**: only the user changes it, on the chat's chip or in Settings.
- On Prompting Time's cloud instance a confirmed clean **holds** a Check first folder in
  `/data/held` for 7 days instead of deleting it; `held` lists those, and only the user's
  confirmed `put-back <held id>` returns one.

## Run it

Every action is `bin/trubbish <action>` in Trubbish's plugin folder: the checkout Prompting Time
runs, or for a release, `~/Library/Application Support/com.promptingtime.desktop/plugins/trubbish/`
on macOS. Run `bin/trubbish --help` and `bin/trubbish <action> --help` for arguments. State is in
`$XDG_STATE_HOME/trubbish` (default `~/.local/state/trubbish`); run with the same
`XDG_STATE_HOME` Prompting Time uses, or you read an empty state.

Scanning, cleaning, and memory need `trubbish run`, which Prompting Time starts. If an action says
"Trubbish isn't running", ask the user to start Trubbish in Prompting Time.

## Audit the disk

```sh
bin/trubbish status                       # free space and what can be deleted, one line
bin/trubbish view | jq '.scan.finished_at, .totals'
# Nothing, or a scan more than a day old? Scan (only one runs at a time; it can take minutes):
bin/trubbish scan-now
bin/trubbish scan-progress                # {"format":1,"progress":null} once it has ended
# The largest items that can be deleted:
bin/trubbish view | jq '[.scan.items[] | select(.verdict.is == "can_be_deleted")
  | {id, label, private}] | sort_by(-.private) | .[:20]'
```

- An item's `id` is its path, or `docker:volume:<name>`, `docker:image:<id>`,
  `docker:build-cache`. Every action that takes an item takes this.
- `private` is what deleting it frees (APFS clones and hard links counted once); `blocks` is what
  `du` shows. Quote `private` when you say how much a clean frees.
- `verdict.is` is one of:

| `verdict.is` | Meaning |
| --- | --- |
| `can_be_deleted` | A command makes it again and nothing uses it |
| `check_first` | Holds the user's work (a clean worktree, old transcripts), or rebuildable but written recently; nothing uses it |
| `in_use` | A check found it in use; `verdict.reasons` says how (a process, a lock, a container, unpushed git work) |
| `kept` | On the Keep list; `verdict.why` says why |

A check that can't read what it needs counts the item as in use. Then dig in:

```sh
bin/trubbish explain ~/repos/app/target    # kind, verdict, each check's result, how a clean removes it
bin/trubbish item-tree ~/repos/app/target  # folders inside, at any depth, each judged on its own
bin/trubbish recheck ~/repos/app/target    # run its checks again now, e.g. after a process stopped
```

A Rust `target/` is judged folder by folder, so an old `target/release` can go while
`target/debug` is in use. A `target/` or Go build cache held back only by a recent write may offer
its old files alone as `old-files:<path>`.

## Free space: the user confirms

1. Pick the items to suggest from `view` and `item-tree`, largest `private` first, and say why each
   is safe from `explain`.
2. Optionally preview the exact request:

   ```sh
   bin/trubbish clean ~/repos/app/target ~/.cache/uv --print
   ```

   It changes nothing but a request file in the state folder; its first line is that file (read it
   for how each item goes) and its last line `fingerprint: <hex>`. **Stop there.** It refuses while
   Trubbish isn't running or a clean is under way.
3. Ask the user to check those rows on Trubbish's page and press **Clean**. Prompting Time shows
   the request and runs it only once they confirm. At most 64 items at once.
4. Follow it with `bin/trubbish clean-progress`. `bin/trubbish clean-stop` asks it to stop after
   the current item.

How a clean removes an item: a tool's own command (`uv cache clean`, `go clean -modcache`, Docker's
commands), file by file for build output and caches, the Trash for what holds work, and for a git
worktree `git worktree remove` after saving its notes, uncommitted changes, untracked and ignored
files, and commits no branch holds into `~/archive/trubbish/<day>/<worktree>/`.

## Keep something

```sh
bin/trubbish keep ~/scratch/benchmarks --why "baseline results, no other copy"
bin/trubbish unkeep ~/scratch/benchmarks
```

Or append a line to `~/.config/trubbish/keep`, which Trubbish only reads: a path (absolute or
`~/`), then ` # ` and why, such as `/tmp/review-pr-12 # a review works here until it merges`.
Nothing on the Keep list, inside it, or holding it is ever offered.

## Memory (macOS)

```sh
bin/trubbish memory | jq '.pressure, [.groups[] | {id, label, footprint, verdict}]'
bin/trubbish memory-stop build:41234:1798040000 --print   # preview only; the user confirms
```

A group's `verdict.is` is `can_be_stopped` (a leftover), `check_first`, or `never`. `memory-stop`
takes group IDs from `memory`, or `pid:<pid>` for the group a process is in. Only the user's
confirmation in Prompting Time stops a group; don't `kill` it yourself.

## Ask Trubbish's own agent

Trubbish's page has a chat whose agent has Trubbish's tools. You can message it:

```sh
bin/trubbish chat-send "What can I delete?"   # prints the chat's newest 80 items; the reply arrives later
bin/trubbish chat-read --limit 20              # poll for the reply: the newest 20 items
```

`chat-read` alone prints every item of the chat. `--limit N` gives the newest N; `--before <seq>`
gives the newest before that seq, as for an older page from a read's `first_seq`, and `--after
<seq>` the oldest after it (80 unless `--limit` says, at most 500). Each read says `first_seq`
(`items[i]` is seq `first_seq + i`), `has_older`, `has_newer`, and `total`.

Each turn spends on the user's AI account. Its agent may itself clean what Trubbish rates Can be
deleted, after a go-ahead such as "yes" to its plan; send that go-ahead only when the user asked
for that cleanup. Everything else it puts on a card the user confirms. Never answer its
approvals or questions (`chat-answer`): that is the user's confirmation.

## Settings

```sh
bin/trubbish get-settings
bin/trubbish save-settings '{"recent_hours": 12}'
```

Keys: `smallest_mib`, `recent_hours`, `scan_every_hours`, `low_disk_gib`, `chat_level`;
`schemas/settings.json` gives each one's meaning and range. Change one only when the user asks.

## Common mistakes

- Reporting `blocks` (what `du` says) as space freed; `private` is what comes back.
- Deleting with `rm` an item rated Can be deleted "since Trubbish says it's safe".
- Reading an old scan: check `.scan.finished_at` and `scan-now` when it is more than a day old.
- Treating "Written recently" as safe: it is held back on purpose; lowering `recent_hours` is the
  user's choice.

## Read more

README.md: "What it recognizes, and whether it can go", "The Keep list", "Cleaning", "Memory",
"The chat". `prompting-time-plugin.json` lists every action; `schemas/settings.json` the settings.
