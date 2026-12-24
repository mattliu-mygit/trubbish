# Example configuration

Scrubbed examples of what you set up for Trubbish. `<state>` is Trubbish's state folder,
`$XDG_STATE_HOME/trubbish` (default `~/.local/state/trubbish`, on macOS too). The tests load each
example with Trubbish's own loader, so an example that stops fitting fails `cargo test`.

| Example | Goes in | What it configures |
| --- | --- | --- |
| [`settings.toml`](settings.toml) | `<state>/settings.toml` | The scan schedule, the size below which items fold into their folder, how recent a write keeps an item, the low-disk warning, and what the chat's agent runs without asking. Prompting Time's Settings tab edits it; `schemas/settings.json` describes each key. |
| [`keep`](keep) | `$XDG_CONFIG_HOME/trubbish/keep` (default `~/.config/trubbish/keep`) | The shared Keep list: paths and Docker items Trubbish never offers to clean, each with why. Other agents and scripts append to it; Trubbish only reads it. |

The chat's AI, model, effort, and context size are chosen in the chat's picker, not in a file;
Trubbish has no secrets of its own.

## Environment

| Variable | What it changes |
| --- | --- |
| `HOME` | The home folder Trubbish scans, and where `~/` in the Keep list starts. It must be an absolute path. |
| `XDG_STATE_HOME` | The state folder, `$XDG_STATE_HOME/trubbish`. |
| `XDG_CONFIG_HOME` | The shared Keep list, `$XDG_CONFIG_HOME/trubbish/keep`, when it is an absolute path. |
| `XDG_CACHE_HOME` | The cache folder, `$XDG_CACHE_HOME/trubbish` (default `~/.cache/trubbish`), when it is an absolute path: each chat's agent's working folder and the AIs' model lists, which Trubbish makes again. |
| `XDG_DATA_HOME` | On Linux, the Trash a Check first item moves into, `$XDG_DATA_HOME/Trash` (default `~/.local/share/Trash`), when it is an absolute path. macOS uses `~/.Trash`. |
| `PATH` | Where Trubbish looks first for the programs a clean runs (`uv`, `go`, `docker`) and for `docker`, before the install folders README.md lists; `git` it runs from `PATH` alone. |
| `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG` | Which Docker Trubbish asks, as the Docker CLI chooses it: `DOCKER_HOST`, else `DOCKER_CONTEXT`'s endpoint, else the current context in `$DOCKER_CONFIG/config.json` (default `~/.docker`). |
| `PROMPTING_TIME_STORAGE_HELPER` | Set by Prompting Time on its cloud instance, never by hand: the storage helper's socket, such as `/run/prompting-time/storage-helper.sock`, through which Trubbish scans `/data` and `/tmp` and cleans. |

Variables named `TRUBBISH_TEST_…` are for the tests; a release build ignores them.

## Not configuration

Everything else in the state and cache folders is Trubbish's own record, which it writes for
itself: scans and their history, `keep.json` (the page's Keep button and the `keep` and `unkeep`
actions write it), `chat-choice.json` (the chat's picker writes it), the chats, cleans, memory
samples, and the agent's view. `prompting-time-plugin.json` is Trubbish's manifest for Prompting
Time and ships as it is. Claude Code, Codex CLI, and Devin keep their own logins and settings, and
Docker its contexts; set them up with each tool.
