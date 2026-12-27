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

The page reads in sections, one per prompt. Scroll up and the prompt that
opens the section you are reading is pinned on the first row, so an answer
is never mistaken for the answer to another question; it appears the moment
the prompt's own text leaves the screen and is drawn over the page, so
nothing below it moves. A prompt is one row: a long one is cut with `…`. On
a page shorter than 15 rows nothing is pinned, and a steering message joins
the pin on a second row once the page has 24 rows to spare. Click the pin to
come back to the question itself. `enable_sticky_prompt = false` in the
config file turns the pin off.

The line at the bottom says where you are and how full the model's window
is: `← sessions · <path> · branch <branch>` on the left, then
`ctx <bar> <used>/<limit>` on the right, narrowing to `ctx ▁ 18%` and then
`ctx ▁` as the terminal gets smaller. The words are the interface language's,
English unless `language` in the config file or `/lang` says otherwise — in
`vi` the same row reads `← phiên · <path> · nhánh <branch>`. The window comes
from the profile's `context_limit`, which is also what compaction measures the
conversation against; a run with no provider profile at all has no window and
shows no gauge, because a bar over a guessed limit reads like a measurement.
The model and the approval mode sit on the top edge of the input box.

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
| `←` with an empty input | Open the Sessions page; the footer's `← sessions` and the `/sessions` command open the same page |
| Click the pinned prompt | Scroll back to the question it names, uncovered by the pin |

### The Sessions page

`/sessions`, a click on `← sessions` in the footer, or `←` while the input is
empty opens a full-screen page over the conversation: the most recent stored sessions
across every directory (200 of them), what each one is doing, and the conversation of the row under
the cursor. `Esc` closes it and puts the reader back at the tail.

```
 Sessions
 / Search sessions
 s sorted by activity · . archived · c this folder · g gone folders
 › All            ◐ 4 │ aivora-code                                        │ quét dự án
   aivora-code    ◐ 2 │ ▸ ◉ quét dự án      aivora-code · 2m ago          │ Đang chạy
   aivora-router  ⊗ 1 │ ── aivora-router 1 ─────────────────────────────  │ First   2025-12-20 08:00 UTC
   zalo-bot-js    ○ 1 │   ⊗ thử router      aivora-router · 3d ago        │ Folder  D:\…
```

The left column counts the sessions of each directory and carries each folder's
own mark — the most attention anything inside it is asking for — before the
count; `All` brings everything back. The marks are `◐` open in another Aivora
process, `◉` working, `⊗` a turn that stopped mid-way, and `○` nothing new. `●`
new reply and `◎` waiting for you are not shown: Aivora records neither.

Under `All` the middle column is grouped by folder, one header per group, and a
group's header stays on the top row of the list while its sessions scroll under
it. A row is named by its stored title, else by the first line of its first
message; a session with neither is `Untitled session` — never its id, which only
the preview's `Id` fact shows. The row of the session this process is driving
carries `▸`.

The filter line names what the keys below toggle, lit while on: `s` sorts by
activity or by name, `.` shows the drawer instead of the live sessions, `c`
keeps only this process's folder, and `g` shows sessions whose folder is not on
this disk any more, which are hidden by default. Nothing is ever deleted from
the store, and archiving only moves a session between those two lists.

`a` puts the session under the cursor in the drawer and takes it out again when
the drawer is what you are looking at. The session you are in, and one another
Aivora process is driving, are refused with a notice rather than archived
behind your back. `r` renames the session under the cursor: `Enter` keeps the
name, `Esc` throws it away, and an empty name is not saved. A name the reader
gave wins over the one taken from the first message, now and after a restart.
`u` marks it read or unread; a session with an unread turn is `●`. A turn that
ends while the Sessions page is open ran for a reader looking elsewhere, so its
session keeps that mark until you open it — closing the page does not count as
reading it. `Space` folds or opens the group of sessions that session started;
a group starts folded, says `+N`, and the one holding the session you are in
starts open. `?` opens the key list and the marks; `?` or `Esc` closes it.

A session you switch to comes back with its stored conversation on screen —
the prompts behind `>`, the answers, and each step with the answer it got — so
you land where you were instead of on an empty page. The store keeps messages,
not their details: a replayed step shows its output without a verdict, and a
replayed turn has no duration.

The marks, in the order they win: `◐` open in another Aivora process, `◎` the
session you are in is waiting for you to answer something, `◉` a turn is
running, `⊗` a turn stopped part-way, `●` an unread turn, `○` nothing new.

The preview starts with the session's name and a line saying what it is doing —
`Đang chạy`, `Đang mở ở tiến trình Aivora khác`, `Lượt trước bị dừng`, or
`Không có gì mới` — then the facts the store holds — `First`, `Folder`, `Branch`, `Model`,
`Tokens`, `Id` — then the conversation. A fact the store has no value for is
left out: an old session keeps no token count until a turn of it runs after
those numbers started being recorded.
Prompts are drawn with `>`, the agent's words plainly, and a run of tool steps
folds into one summary row, `▸ Đã chạy 3 bước · bấm để mở`; clicking it opens the
steps and clicking again folds them. A drag over the conversation selects it and
copies it on release, the same way a drag over the transcript does.

| Key | Effect |
|---|---|
| `↑` `↓` `j` `k` | Move in the column that has the keys |
| `←` | Move to the folder column; `→` or `Enter` on a folder shows its sessions |
| `→`, `Enter` | Open the session under the cursor; the one already open just closes the page |
| `/` | Search by name, id or directory; `Backspace` narrows, erasing it all leaves the field |
| `s` `.` `c` `g` | Toggle the filter the line above names |
| `a` | Archive the session under the cursor, or take it out of the drawer |
| `r` | Rename it: `Enter` keeps the name, `Esc` throws it away |
| `u` | Mark it read or unread |
| `Space` | Fold or open the group of sessions it started |
| `?` | The key list and the marks; `?` or `Esc` closes it |
| `n` | Start a new session and switch to it |
| `PgUp`, `PgDn` | Scroll the preview |
| Click a folder | Show only that folder's sessions; `All` brings them back |
| Click a session | Select it and load its preview; a second click on it opens it, like `Enter` |
| Wheel | Over the preview it scrolls the conversation; anywhere else it moves the list |
| Click a folded step row | Open or close that run of tool steps in the preview |
| Drag in the preview | Select and copy the conversation |
| `Esc` | Leave the search field first, then close the page; erasing the search with `Backspace` leaves it too |

**The page never touches the turn.** A reply that is streaming keeps streaming:
opening the page, searching and reading a preview all leave the turn alone, and
coming back shows everything it wrote while the page was up. Opening another
session while a turn runs is refused with a notice rather than by cancelling
anything, and a session another Aivora process holds open cannot be driven from
here either. A session switched to comes back with its stored conversation on
screen — the prompts, the answers and each step with the output it got, exactly
as described above — and its history is loaded, so the next turn continues it.

## Interactive REPL

When stdout is not a terminal, `aivora` starts the line-based REPL
instead. Type a task in plain language; replies stream as they arrive.
Slash commands:

| Command | Effect |
|---|---|
| `/help` | List slash commands |
| `/model [id]` | Show or switch the model |
| `/lang [en\|vi]` | Show or change the interface language, and write the choice down |
| `/sessions` | List recent sessions in this directory |
| `/context` | Where the model's context window went |
| `/skills` | List discovered skills |
| `/mcp` | List the configured MCP servers and their state |
| `/plan` | Toggle the plan posture: investigate read-only and propose a plan, then back |
| `/settings` | The four settings and the value each holds |
| `/compact` | Replace the older part of the conversation with a summary |
| `/quit` | Exit |
| `/exit` | The same as `/quit` |

`/lang` writes `language` into the config file, so the next run speaks it too;
`/settings` prints the rows the TUI's settings dock draws — language, update,
co-author and permission mode. `/compact` is the one command here that the TUI
answers and the REPL does not: typed at the prompt it comes back as an unknown
command.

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
aivora setup                   # wizard: write a provider profile, five questions
aivora uninstall               # take the install dir off Path, delete the binary
aivora uninstall --purge       # ... and %USERPROFILE%\.aivora with it
aivora version                 # bare version number
aivora update                  # replace this installation with the latest release
aivora update --check          # only say whether a newer release exists
aivora session list            # sessions in this directory, newest first
aivora session list --all      # sessions from every directory
aivora session list --json     # JSON array instead of text lines
```

`setup` asks five questions and writes one `[providers.<id>]` table through the
same layer the panels use: atomic, through a symlink, at 0600. The first
interactive run opens it by itself when there is no profile and neither
`AIVORA_BASE_URL` nor `AIVORA_API_KEY` is set; it never opens under `--print` or
without a terminal.

`uninstall` is the way out. It removes the install directory from your user
`Path`, then deletes the binary once the process running it has exited — Windows
will not let it go sooner — or hands the job to the setup executable's own
uninstaller when that is how the tool was installed. Config and sessions stay
unless you ask for `--purge`; `--yes` answers the confirmation, and is required
where there is no terminal to ask on.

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
