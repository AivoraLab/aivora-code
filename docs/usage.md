# Usage

Point the agent at any OpenAI-compatible endpoint, then run it in the
project directory you want it to work in:

```powershell
$env:AIVORA_BASE_URL = "https://api.example.com/v1"
$env:AIVORA_API_KEY = "<your-api-key>"
aivora --model "<model-id>"
```

See [configuration.md](configuration.md) for provider profiles and
permission rules. `aivora --help` lists every flag.

## Steering a running turn

Typing and pressing Enter while a turn runs does not start a second
turn: the message is folded into the one that is running, at its next
round. The transcript shows it as a prompt block at the point it
entered the conversation, and the turn keeps its busy clock.

`QueueMode::OneAtATime` (the default) hands the model one queued
message per round; `QueueMode::All` hands it everything queued so far.
A message that arrives when no turn is running is refused with an
error rather than queued, so nothing looks sent that was not.

Slash commands wait: typing `/help` mid-turn answers that the turn is
running and leaves it alone, because running the command would take the
agent out from under the turn.

## Terminal UI

Running `aivora` with no prompt opens the full-screen UI in the current
directory (or `--cwd <dir>`) when stdout is a terminal; redirected
output falls back to the line-based REPL below. Replies stream as they
arrive, reasoning is kept visually separate from the reply, and each
tool call is one line naming the argument that matters, with its result
indented under it. The same slash commands and gate approvals work in
both surfaces.

| Key | Effect |
|---|---|
| `Enter` | Send the prompt |
| `Ctrl+C` | Cancel the running turn; when idle, leave (a second press always leaves) |
| `1` / `2` / `3` or `Esc` | At an approval popup: allow once / always for this tool group / refuse (arrows and `Enter` also work) |
| `PgUp`, `PgDn`, `Ctrl+U`, `Ctrl+D` | Scroll the transcript |
| `Shift+Up`, `Shift+Down` | Scroll when the input line is not empty |
| `Home`, `End` | Jump to the top / back to the live tail |
| `Ctrl+E` | Toggle expanded tool groups |
| `F2` | Hand the mouse back to the terminal so a drag selects text |

## Interactive REPL

When stdout is not a terminal, `aivora` starts the line-based REPL
instead. Type a task in plain language; replies stream as they arrive.
Slash commands:

| Command | Effect |
|---|---|
| `/help` | List slash commands |
| `/model [id]` | Show or switch the model |
| `/sessions` | List recent sessions |
| `/skills` | List discovered skills |
| `/quit` | Exit |

When the permission gate asks about a tool call, answer `y` to allow
once, `a` to always allow that tool group for this session, or
anything else to refuse.

## Print mode

`--print "<prompt>"` runs one turn and exits — built for scripts and
pipelines:

```powershell
aivora --model "<model-id>" --print "summarize README.md"
aivora --model "<model-id>" --print "summarize README.md" --output-format json
aivora --model "<model-id>" --print "summarize README.md" --output-format stream-json
```

Output formats (`--output-format`, requires `--print`):

- `text` (default) — only the final assistant text on stdout.
- `json` — one result object: session id, stop reason, final text,
  token usage, error, exit code.
- `stream-json` — one versioned event envelope per line as the turn
  runs, with the result object last.

Notices and errors go to stderr, so stdout stays machine-readable.
Exit codes: `0` completed, `1` failed or incomplete (including an
empty response), `2` usage error, `130` cancelled with Ctrl+C.

Nobody is there to answer the gate in print mode, so ask-tier tool
calls are denied unless you opt in with `--yes` or a permission mode
that allows them.

## Flags

| Flag | Purpose |
|---|---|
| `--cwd <dir>` | Work in another directory |
| `--provider <id>` | Select a config provider profile |
| `--base-url <url>` | Endpoint base URL (env `AIVORA_BASE_URL`) |
| `--api-key <key>` | API key (env `AIVORA_API_KEY`) |
| `--model <id>` | Model id (env `AIVORA_MODEL`) |
| `--system-prompt <text>` | Replace the system prompt |
| `--append-system-prompt <text>` | Append to the system prompt |
| `-c`, `--no-context-files` | Skip `AGENTS.md` / `CLAUDE.md` context files |
| `--resume [id]` | Resume by id/prefix; bare flag lists recent sessions |
| `--continue` | Continue the most recent session in this directory |
| `--permission-mode <mode>` | `read-only`, `ask`, `accept-edits`, `full-access`, or `plan` |
| `--print <prompt>` | Run one turn and exit |
| `--output-format <format>` | `text`, `json`, or `stream-json` (with `--print`) |
| `--yes` | Approve every ask-tier tool call without prompting |
| `--debug` | Path/profile diagnostics and startup timings on stderr |

## Subcommands

```powershell
aivora config                  # config / agent / sessions / skills / hooks paths
aivora version                 # bare version number
aivora session list            # sessions in this directory, newest first
aivora session list --all      # sessions from every directory
aivora session list --json     # JSON array instead of text lines
```

## Sessions

History and an append-only event log live in SQLite
(`%USERPROFILE%\.aivora\sessions.db` on Windows). Resume keeps the
history, model, and "always" permission grants:

```powershell
aivora --continue              # most recent session here
aivora --resume                # pick from recent sessions
aivora --resume <session-id>   # exact id or unique prefix
```

A lease keeps two processes from driving the same session at once.
If a session was interrupted mid-turn, resuming warns and continues
from the stored history as-is.
