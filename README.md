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
macOS keeps from apps without Full Disk Access show as **Not readable**. Trubbish only reads; it
deletes nothing.

## Install from a checkout

```sh
cargo build --release && mkdir -p libexec && install -m 755 target/release/trubbish libexec/trubbish
(cd page && npm ci && npm run build)
```

Then add the folder in Prompting Time's plugins. Its state is in `~/.local/state/trubbish`
(`$XDG_STATE_HOME/trubbish`): one JSON file per scan in `scans/`, and `settings.toml`.
