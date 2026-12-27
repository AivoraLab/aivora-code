# Aivora Code

A small, Windows-first coding agent written in Rust: one agent, one
OpenAI-compatible provider path, a single permission gate in front of
every tool call, and durable sessions you can resume.

## Features

- **Terminal UI and scriptable print mode** — a full-screen transcript
  with streamed text and reasoning, one line per tool call, scrollback
  and Markdown when output is a terminal; the line-based REPL takes over
  when it is redirected. For scripts, `--print` runs one turn and
  returns plain text, a single JSON result object, or a stream of JSON
  events (`stream-json`).
- **Read and change the run without leaving it** — five docks open over the
  composer. `/context` says where the model's window went, in six coloured parts
  and with the mark compaction starts at; `/model` switches profile, states a
  context window, walks the thinking level, and adds, edits or deletes a profile
  in place; `/skills` turns discovered packs on and off with the tokens each one
  costs; `/mcp` lists the configured MCP servers with their transport and state,
  connects and stops them, reloads one server's tools, and writes the switches
  down; `/settings` holds the language, the update switch, the co-author switch
  and the permission mode. All five take the mouse, and the four that hold a
  `key = value` write the config file atomically; the posture the gate is in
  (`ask`, `plan`, `accept-edits`, `full-access`,
  `read-only`) turns from the composer's border, with `Shift+Tab`, or with
  `/plan`.
- **A message typed mid-turn waits its turn** — it joins a queue drawn above the
  composer instead of being folded into a turn you can no longer see the end of.
  `Enter` on an empty composer steers the head into the running turn, `Ctrl+C`
  takes the last one back, and the next line opens its own turn when the running
  one finishes.
- **The plan is on screen** — a turn that writes a checklist with `update_todos`
  gets one row above the composer: `≡ 3/7` and the step it is working on, and
  `≡ 7/7 · xong` when the last one is done. A press on that row, or `Ctrl+T`,
  opens the whole list with its three states — done, in hand, waiting — and a
  run that never wrote a list draws no row at all.
- **Streaming replies** — text and reasoning/thinking deltas stream as
  they arrive; reasoning is kept separate from the visible reply.
  Replies cut off by the output limit are continued automatically.
- **Thirty-eight tools** — `read_file`, `write_file`, `edit_file`, `shell`,
  `search_text`, `find_files`, `list_dir`, `update_todos`, and twenty-one
  more read-only tools: the six line readers (`read_lines`, `read_start`,
  `read_end`, `read_numbered`, `count_file`, `list_symbols`) that take part
  of a file without a shell, and fifteen single-purpose ones (file facts,
  file comparison, sorting, unique lines, column selection, character
  translation, JSON queries, field programs, encoding conversion, path
  parts, tree size, program lookup, digests). Six further tools (`make_dir`,
  `delete_path`, `copy_path`, `move_path`, `stamp_path`,
  `write_many_files`) change the filesystem and run alone, and `shell`
  answers a common command line in process instead of starting a shell.
  A command that outlives its timeout is not killed: it keeps running as a
  background job, which `job_output`, `job_list` and `job_stop` read, list
  and end. Tool results are bounded to 16 KiB / 2,000 lines with truncation
  announced in-band; search respects hidden-file and `.gitignore` rules.
  `list_dir` takes `depth` (1–5, default 1) to walk that many levels below the
  path, `dirsOnly` to list subdirectories alone and `summary` to append each
  directory's own file and directory counts; `find_files` takes `entryType`
  (`any`, `file`, `dir`) and `maxDepth` to stop its walk that many levels down.
  A session advertises twelve of these — `read_file`, `read_lines`,
  `write_file`, `edit_file`, `shell`, `search_text`, `find_files`, `list_dir`,
  `update_todos`, `job_output`, `job_list` and `job_stop` — and `--toolset
  full`, or `toolset = "full"` in the config, adds the rest, because the
  schemas of thirty-eight cost about three times the prompt of twelve.
- **Permission gate** — every tool call passes one gate with five modes
  (`read-only`, `ask`, `accept-edits`, `full-access`, `plan`),
  pattern rules such as `bash(git status*)`, session grants
  ("always allow file edits"), and a hard blocklist for catastrophic
  shell commands that no mode or rule can allow.
- **Durable sessions** — history and an append-only event log live in
  SQLite. Resume by id or unique prefix, continue the most recent
  session in a directory, or pick from a list. A lease keeps two
  processes from driving the same session at once.
- **Project context** — `AGENTS.md` / `CLAUDE.md` /
  `CLAUDE.local.md` files are loaded from the agent directory and every
  ancestor of the working directory; `SYSTEM.md` replaces the system
  prompt and `APPEND_SYSTEM.md` extends it.
- **Skills and hooks** — `SKILL.md` instruction packs are discovered
  from global and project skill directories and indexed in the system
  prompt. JSON hook files can check, block, or annotate tool calls and
  results by running a command or returning a fixed decision.
- **Local telemetry** — protocol events are also appended to a SQLite
  database in Aivora's own state directory (`%USERPROFILE%\.aivora`,
  `~/.aivora`, or `AIVORA_HOME`), queryable with plain SQL. Nothing
  leaves the machine, and nothing is written into the project.

## Install / build

You need a Rust toolchain via [rustup](https://rustup.rs):

```powershell
winget install Rustlang.Rustup
rustup default stable
```

On Windows, also install the **Visual Studio Build Tools** with the
"C++ build tools" workload (MSVC compiler and Windows SDK). The bundled
SQLite used for session storage and telemetry is compiled from C, so a
C compiler must be present:

```powershell
winget install Microsoft.VisualStudio.2022.BuildTools
```

Then build from the repository root:

```powershell
cargo build --release
```

The binary is `target\release\aivora.exe` on Windows
(`target/release/aivora` elsewhere). The examples below call it
`aivora`; during development, `cargo run -- <args>` works the same way.

### Install and update

Releases live at <https://github.com/AivoraLab/aivora-code/releases> and carry
three files. `aivora-<tag>-x86_64-pc-windows-setup.exe` installs without an
administrator into `%LOCALAPPDATA%\Aivora\bin`, adds that directory to your own
`Path`, and leaves an uninstaller that takes the entry out again.

The same install from a prompt, which resolves the latest release, checks the
archive against `SHA256SUMS.txt` and unpacks it:

```powershell
irm https://aivoralab.tech/install.ps1 | iex
```

The script takes `-Version v0.3.0` to pin a release, and running it again upgrades
in place. Or take `aivora-<tag>-x86_64-pc-windows-msvc.zip`, unpack it and put
`aivora.exe` wherever you like: nothing is registered and no `Path` is touched.
Both routes use `%LOCALAPPDATA%\Aivora\bin`, so either upgrades what the other
installed, and a new terminal has the new `Path`.

`aivora update` downloads the latest release and replaces the installed binary
after checking the download's checksum against `SHA256SUMS.txt`. Add `--check` to
report whether a newer release exists and change nothing.

To remove it again, `aivora uninstall` takes the install directory off your
`Path` and deletes the binary after the process that is running it exits — or
hands the job to the setup executable's own uninstaller when that is how it was
installed. Your provider profile and sessions survive; `--purge` removes
`%USERPROFILE%\.aivora` as well, and `--yes` answers the confirmation. The
repository's `scripts/uninstall.ps1` does the same from a prompt for a machine
with no working `aivora` left, and takes `-Purge`.

## Usage

Point the agent at any OpenAI-compatible endpoint. The API key comes
from the environment or config, never from source:

```powershell
$env:AIVORA_BASE_URL = "https://api.example.com/v1"
$env:AIVORA_API_KEY = "<your-api-key>"
aivora --model "<model-id>"
```

```bash
export AIVORA_BASE_URL="https://api.example.com/v1"
export AIVORA_API_KEY="<your-api-key>"
aivora --model "<model-id>"
```

This starts the terminal UI in the current directory. On a machine with neither
variable set and no provider profile, the first interactive run opens a
five-question wizard instead of stopping on the missing endpoint: choose a preset
or paste any OpenAI-compatible URL, confirm it, give the key — the echo is off,
and you choose whether the config keeps the key or names the variable that does —
pick a model from the endpoint's own list, and state a context window if you know
one. `aivora setup` asks the same five questions at any time, and nothing else in
this section is required after it has run once. Type a task, or
use a slash command: `/help`, `/model [id]`, `/lang [en|vi]`, `/sessions`,
`/context`, `/skills`, `/mcp`, `/plan`, `/settings`, `/compact`, `/quit`.
When the gate asks about a tool call, answer `1` to allow
once, `2` to always allow that tool group for this session, or `3` /
`Esc` to refuse; arrows move the selection and `Enter` confirms.
Redirected output (a pipe, a file) falls back to the line-based REPL,
where the same answers are `y`, `a`, or anything else.

### Print mode

Run one turn and exit — for scripts and pipelines:

```powershell
aivora --model "<model-id>" --print "summarize README.md"
aivora --model "<model-id>" --print "summarize README.md" --output-format json
aivora --model "<model-id>" --print "summarize README.md" --output-format stream-json
```

- `text` (default): only the final assistant text on stdout.
- `json`: one result object with the session id, stop reason, final
  text, token usage, error, and exit code.
- `stream-json`: one versioned event envelope per line as the turn
  runs, with the result object last.

Notices and errors go to stderr. Exit codes: `0` completed, `1` failed
or incomplete (including an empty response), `2` usage error,
`130` cancelled with Ctrl+C.

In print mode there is nobody to answer the gate, so ask-tier tool
calls are denied unless you opt in with `--yes` or a permission mode
that allows them.

### Permission modes

```powershell
aivora --permission-mode read-only     # reads/searches only; writes denied
aivora --permission-mode ask           # default: reads free, the rest asks
aivora --permission-mode accept-edits  # edits inside the workspace are free
aivora --permission-mode full-access   # everything runs (throwaway dirs only)
aivora --permission-mode plan          # read-only investigation, ends with a plan
aivora --yes                           # approve every ask without prompting
```

Inside a session the same postures turn with `Shift+Tab`, with `/plan` to
plan and back, or by clicking the label at the right of the composer; the
label only changes once the gate really holds the new posture, so a change
asked for while a turn is running lands when that turn ends.

`accept-edits` still asks for edits outside the workspace root (the
git root containing the working directory) and for `.git/` or `.env*`
paths anywhere. The catastrophic-command blocklist applies in every
mode, including `full-access`. The gate is a guardrail, not a sandbox:
only use `full-access` / `--yes` in directories you can afford to lose.

### Sessions

```powershell
aivora --continue              # most recent session in this directory
aivora --resume                # pick from recent sessions
aivora --resume <session-id>   # exact id or unique prefix
aivora session list            # sessions in this directory
aivora session list --all --json
aivora config                  # config / agent / sessions / skills / hooks paths
aivora setup                   # wizard: write a provider profile, five questions
aivora version                 # bare version number
```

A resumed session keeps its history, model, and "always" permission
grants. If a session was interrupted mid-turn, resuming warns and
continues from the stored history as-is.

Other useful flags: `--cwd <dir>` to work in another directory,
`--provider <id>` to select a config profile, `--system-prompt` /
`--append-system-prompt`, `-c` / `--no-context-files` to skip context
files, and `--debug` for path/profile diagnostics on stderr.
`aivora --help` lists everything.

## Configuration

Configuration is TOML. The first file found wins:

1. `<cwd>/aivora.toml`
2. `<cwd>/.aivora/config.toml`
3. `%USERPROFILE%\.aivora\config.toml` on Windows,
   `~/.aivora/config.toml` elsewhere

Environment variables `AIVORA_BASE_URL` and `AIVORA_API_KEY` (or the
`--base-url` / `--api-key` flags) cover the simple case. For named
endpoints, define provider profiles and select one with
`--provider <id>`; each profile names an environment variable for its
key, or carries the key itself:

```toml
max_rounds = 8                   # optional cap; omit for no cap at all

[providers.example]
base_url = "https://api.example.com/v1"
api_key_env = "AIVORA_API_KEY"   # env var holding the key; "" = no key needed
api_key = ""                     # or the key itself, per profile
model = "<model-id>"
referer = ""                     # optional HTTP-Referer (OpenRouter)
title = ""                       # optional X-Title (OpenRouter)

[permissions]
mode = "ask"   # read-only | ask | accept-edits | full-access | plan

[permissions.rules]
"bash(git status*)" = "allow"
"write(~/secrets/*)" = "deny"
"read" = "allow"
```

Rule keys are a tool name, optionally with an argument pattern in
parentheses matched against the call's main argument (command, path, or
search pattern). Decisions are `allow`, `ask`, or `deny`. A
`--permission-mode` flag overrides the configured mode.

Four keys are preferences, and an absent one means the default:

| Key | Default | What it decides |
|---|---|---|
| `language` | `"en"` | What the interface speaks: `en` or `vi`. |
| `auto_update` | on | Whether a start that finds a newer release installs it; `AIVORA_NO_UPDATE_CHECK` in the environment stops the check and wins. |
| `co_author` | on | Whether the commits the agent writes carry the co-author trailer. |
| `max_output_tokens` | absent | On a profile: the most tokens one answer may hold. Absent means the endpoint's own default. |

`/settings` shows the first three over the composer, beside the permission mode,
and prints the same rows in the REPL; `/lang en` / `/lang vi` is the shortcut for
the language. `max_output_tokens` is written per profile, and `/model` sets it in
the profile's `out:` cell.

MCP servers live under `[mcp.servers.<id>]`, one table each, and are started with
the run. A server that names `command` is spoken to over stdio; one that names
`url` is reached over HTTP, and `bearer_token_env` holds the *name* of the
variable the token is read from, never the token. `timeout_secs` bounds one
request, and `enabled = false` keeps a table in the file unstarted:

```toml
# One table per MCP server. `command` runs it as a subprocess; `url` reaches it
# over HTTP. A table needs exactly one of the two.
[mcp.servers.files]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]
env = { FILES_ROOT = "." }            # optional, passed to the child
enabled = true                        # optional; absent means on
timeout_secs = 30                     # optional; absent means the client's budget

[mcp.servers.docs]
url = "https://mcp.example.com/mcp"
headers = { "X-Workspace" = "${WORKSPACE_ID}" }   # ${NAME} comes from the environment
bearer_token_env = "DOCS_MCP_TOKEN"               # a variable name, never the token
```

Data locations:

- Sessions: `%USERPROFILE%\.aivora\sessions.db` (`~/.aivora/sessions.db`
  elsewhere)
- Per workspace, in the same state directory: the event database at
  `workspaces/<key>/events.sqlite` and the audit log at
  `workspaces/<key>/audit/decisions.jsonl`. `<key>` is the workspace's
  directory name plus a hash of its path. The state directory is
  `AIVORA_HOME` when it is set, so a container can move all of it.
- A database an older build left at `.aivora\events.sqlite` inside a
  project is moved into the state directory on the next run, and only
  after the copy is verified; a move that fails leaves the file where
  it is. The searching tools skip a `.aivora` directory inside a
  workspace.
- Skills: `%USERPROFILE%\.aivora\skills`, `~/.agents/skills`,
  `<cwd>/.aivora/skills`, `<cwd>/.agents/skills`
- Hooks: `%USERPROFILE%\.aivora\hooks\*.json`,
  `<cwd>/.aivora/hooks/*.json`

## Architecture

A Cargo workspace: twelve library crates plus the `aivora` binary.
Surfaces only render protocol events; the turn engine, gate, and
storage each live in exactly one crate, and dependencies point one way.

| Crate | Responsibility |
|---|---|
| `aivora-provider` | OpenAI-compatible model calls: SSE streaming, reasoning and tool-call fragment assembly, usage. Knows nothing about tools, sessions, or UI. |
| `aivora-protocol` | Versioned event model and envelope shared by every surface, plus the print-mode result object and exit codes. |
| `aivora-backend` | The contract a surface drives: `AgentBackend`, `Host`, turn handles and outcomes, backend errors, and the cancellation token that wakes waiters. Depends on `aivora-protocol` only. |
| `aivora-agent` | The turn loop: context, continuation on truncation, tool dispatch through the gate, event emission. No UI. |
| `aivora-exec` | The in-process core behind the tools: file access with a verified cache, decoding, the line kernels, ranges, symbols, the day-3 filters, paths, hashing, comparison and query modules, the write operations (`make_dir`, `delete_path`, `copy_path`, `move_path`, `stamp_path`, `write_many_files`) and the command runner that answers a common command line without spawning a shell. |
| `aivora-tools` | The thirty-eight tools: definitions, argument validation, execution, shared output budget — and the background jobs a `shell` timeout leaves running, in `jobs.rs`. |
| `aivora-gate` | The single permission gate: modes, pattern/plain rules, blocklist, session grants, decision records. |
| `aivora-runtime` | The host layer: owns the agent, transcript and recorder for a turn and publishes its events, plus durable SQLite sessions — event log, message history, list/resume, lease, export/import. |
| `aivora-telemetry` | Project-local SQLite event sink with queryable projections and usage summaries. |
| `aivora-config` | TOML config and provider profiles, context files, skills discovery, JSON hooks, and the `[mcp.servers.<id>]` tables with the atomic switch the panel writes. |
| `aivora-mcp` | An MCP client: one handshake, two transports (stdio and HTTP), and the tools a server advertises — with a token that is read from the environment and never written anywhere. |
| `aivora-tui` | Full-screen terminal UI: the transcript model rendered at draw time, scrollback, Markdown, approval popup, slash commands, usage footer. |
| `aivora` (binary) | CLI surface: flags, subcommands, TUI/REPL dispatch, print-mode output contract, wiring. |

## Contributing

Small diffs, one crate at a time, and keep the dependency direction
above. Before sending a change:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo check --all-targets
cargo test
```

Every tool call must pass the gate — there is no second path. Never
commit API keys or `.aivora/` telemetry.

`cargo test` covers two layers: rendering tests in `aivora-tui` that
read a `TestBackend` frame back cell by cell, and surface tests in
`tests/tui_pty.rs` that drive the real binary in a pseudo terminal.
[docs/testing.md](docs/testing.md) explains both, the snapshot
workflow, and the Windows ConPTY rules.

## License

Licensed under the Apache License, Version 2.0
([LICENSE](LICENSE) or <http://www.apache.org/licenses/LICENSE-2.0>).

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this project by you, as defined in the
Apache-2.0 license, shall be licensed as above, without any
additional terms or conditions.
