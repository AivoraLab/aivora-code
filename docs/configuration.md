# Configuration

Configuration is TOML. The first file found wins:

1. `<cwd>/aivora.toml`
2. `<cwd>/.aivora/config.toml`
3. `%USERPROFILE%\.aivora\config.toml` on Windows,
   `~/.aivora/config.toml` elsewhere

Run `aivora config` to see the paths the binary resolved, and add
`--debug` to any run for path/profile diagnostics on stderr.

## Environment variables

| Variable | Purpose |
|---|---|
| `AIVORA_BASE_URL` | OpenAI-compatible endpoint base URL |
| `AIVORA_API_KEY` | API key for that endpoint |
| `AIVORA_MODEL` | Model id to request |

The matching flags `--base-url`, `--api-key`, and `--model` override
the environment. For anything beyond a single endpoint, prefer
provider profiles: each one carries its own endpoint, model and key, so
they cannot drift apart.

## Provider profiles

```toml
[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key = "sk-..."               # the key itself, kept with the profile
model = "deepseek-chat"

[providers.local]
base_url = "http://localhost:1234/v1"
api_key_env = ""                 # "" = the endpoint needs no key
model = "local-model"
```

Select a profile with `--provider <id>`. Because a profile can carry its
own `api_key`, several providers work without any environment variable.

The key is resolved in this order:

1. the env var named by `api_key_env`, when it is set and non-empty —
   this wins so a temporary override does not need editing the file;
2. `api_key` in the profile;
3. otherwise the run fails, and the error names all three ways to fix
   it: set the env var, write `api_key` in the profile, or pass
   `--api-key`.

With `api_key_env = ""` the endpoint needs no key: the profile's
`api_key` is used when present, otherwise the key is empty.

`api_key_env` holds the *name* of a variable, never the key itself. A
value that cannot be a name — a pasted `sk-…`, anything with a hyphen,
a dot or a space, or something far longer than a name — is refused when
the config is loaded, and the error describes only its shape: the value
is not repeated, because a secret that has just been written into a file
does not need printing into a terminal, a log and a transcript as well.
If that is what happened, rotate the key.

`api_key` is stored in plain text. Keep a config that carries keys at
`%USERPROFILE%\.aivora\config.toml` (or `~/.aivora/config.toml`) and do
not commit it: a project-level `aivora.toml` holding a key is one
`git add` away from leaking.

### Attribution headers

Two optional keys send attribution headers, which proxies such as
OpenRouter display in their dashboards. Both are omitted unless set:

```toml
[providers.openrouter]
base_url = "https://openrouter.ai/api/v1"
api_key_env = "OPENROUTER_API_KEY"
model = "<model-id>"
referer = "https://github.com/you/aivora-code"   # -> HTTP-Referer
title = "Aivora Code"                             # -> X-Title
```

### Retries

A request is re-sent with exponential backoff and jitter only for a
transient failure: a transport error, or HTTP `429`, `500`, `502`,
`503`, `504`. A `Retry-After` header wins over the computed delay,
capped at 30 seconds. `400`, `401`, `403`, `404` and `422` are never
retried, and neither is a header timeout. Retrying stops once streaming
has begun, so a reply is never replayed or duplicated. A proxy that
rejects `stream_options` with a `400` is asked again without it.

## Context window and compaction

The window a turn is sized against is chosen in tiers, and the first one
that answers wins:

1. **What you said** — `--context-window <TOKENS>`, `AIVORA_CONTEXT_WINDOW`,
   the project's `context_window` key, or `context_limit` on the profile in
   use. It always wins, even when it disagrees with the endpoint: a proxy can
   truncate below the window the model advertises, and only you know that.
2. **What the endpoint reports** — `GET {base_url}/models`, read for this
   model's `context_length` / `context_window` / `max_context_tokens` /
   `max_model_len`, on the entry or in its `metadata`. The request is skipped
   when tier 1 already answered, so a run that states a window pays nothing
   for this.
3. **What this build knows** — a short table of the model families Aivora
   meets (Claude, GPT, Gemini, DeepSeek, Qwen, Llama, Mistral and others),
   matched on a substring of the id so a dated or versioned id reads the same.
4. **128000 tokens, said out loud** — with a `warning:` on stderr naming the
   model, the number and every way to replace it. An assumption is the only
   tier that warns: the other three are facts.

```toml
# The same value written down instead of typed. Applies to every profile.
context_window = 64000

[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = "DEEPSEEK_API_KEY"
model = "deepseek-chat"
context_limit = 131072          # this profile's window, when you want to pin it
```

Both keys are numbers of tokens. A value of `0`, or one under 4096, is
rejected when the config is loaded: such a window cannot hold a system
prompt, the tool definitions and one exchange, so it is a typo rather
than a setting. Omit both to let the tiers decide.

With a window chosen, a turn compacts on its own:

- before a model request, when the estimated context plus a 16384-token
  reserve reaches the window (the notice says how many tokens it
  thinks the context holds);
- after a request the endpoint refused as too long: the conversation is
  compacted and the request is asked again, at most twice per turn —
  a summary can replace very little when the cut had to be narrow, and
  a third attempt would be guessing with your tokens.

Compaction replaces the older part of the conversation with one summary
the model writes, keeping the system prompt, the last ~20000 tokens and
the turn that is running. It never cuts between an assistant message
carrying tool calls and the results answering it, so the pairing a
strict endpoint requires survives. A turn may compact at most 8 times;
past that it fails with the provider's reason instead of looping.

The request that asks for the summary repeats the conversation's own
head — the same system prompt, the same tool schema, the same leading
messages — so the endpoint's prompt cache serves it instead of charging
for the conversation a second time. That is why a summary costs a
fraction of the conversation it replaces.

`/compact` runs the same path on demand — the TUI answers it, and the REPL has
no arm for it yet — and reports what it did. The summary is stored with the
transcript, so a resumed session continues from it and only the system prompt
is refreshed.

## Turn limits

```toml
max_rounds = 8   # optional; omit this key for a turn with no cap
```

A user turn keeps going as long as the model calls tools, then ends
when the model answers with no tool call — no round cap by default.
This is the shape of a reference turn loop, which counts rounds only to
number spans, never to stop.

Set `max_rounds` to opt into a bound: that many tool rounds run and
then one final call is made with no tools offered, so the model can
summarize instead of being cut off mid-task. A turn stopped that way
reports `max_rounds` (wire name `max_turn_requests`) and the surfaces
say so.

`max_rounds = 0` is rejected when the config is loaded: `0` is not a
cap, and omitting the key is how "no cap" is spelled.

## Sticky prompt

```toml
enable_sticky_prompt = false   # optional; the pin is on when this is absent
```

While the reader is scrolled up in the TUI, the user message that opens
the section at the top of the page is pinned on its first row, so the
answer in front of them cannot be read as the answer to some other
question. The pin lets go at the tail, and as soon as the opening
prompt's own text is back on screen: a prompt that can be read needs no
stand-in, and the pin never repeats a line the page is already showing.

The line is drawn over the transcript and never reflows it. No row
below the pin moves when it appears, so a scrollback position and the
text the reader was tracking stay where they were. A page shorter than
15 rows never pins at all, because there the pin would cover more of
the transcript than it explains.

Only the TUI draws the pin. `aivora run` and the other one-shot
surfaces print the transcript and exit, so one config file can carry
the key and still be scripted. `enable_sticky_prompt = false` turns the
pin off entirely.

This key is the one place where omitted does not mean the type's
default: the pin is on unless a file says otherwise, which is the
behaviour a reader expects without configuring anything. Writing
`true` is the same as omitting it, and only a written `false` changes
the page.

## Preferences

Four keys are preferences rather than endpoint settings: `language`,
`auto_update` and `co_author` at the top of the file, `max_output_tokens` on a
profile. An absent one is not a missing value but the default — the answer for a
reader who has never opened the file.

```toml
language = "en"           # en | vi; absent means English
auto_update = true        # absent means on
co_author = true          # absent means the trailer is written

[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
model = "deepseek-chat"
max_output_tokens = 8192  # absent means the endpoint's own default
```

| Key | Default | What it decides |
|---|---|---|
| `language` | `"en"` | The language every frame and every line is drawn in. `en` and `vi` are the two; an installation that has configured nothing has not chosen a language either, so English is what it speaks. |
| `auto_update` | on | Whether a start that finds a newer release replaces this installation with it by itself. Off, the start only names the release and installs nothing. The endpoint is asked at most once a day, and the environment is read last and wins: `AIVORA_NO_UPDATE_CHECK` set to anything but an empty string or `0` stops the check itself and installs nothing, whatever the file says. |
| `co_author` | on | Whether the commits the agent writes carry the co-author trailer, as the last paragraph of the message. Off, the rule is left out of the system prompt entirely, so the model is never told to write one. |
| `max_output_tokens` | absent | The most tokens one answer may hold, on the profile it is written under. It bounds what comes back, not what goes in — `context_limit` is the other half — and a written value wins over the endpoint. Absent means the endpoint's own default; `0` is refused where it is typed. |

Each of the three interface keys is `Option` in the file and resolved by a
method beside it, which is why omitting one changes nothing: only a key somebody
actually wrote can differ from the default.

`/settings` draws the same choices over the composer in the TUI — the three keys
above and the permission mode — and prints them as four lines in the REPL. A row
writes the config file first, then applies what the session can take at once; a
posture the running turn owns lands when that turn ends. `/lang en` / `/lang vi`
is the shortcut for the first row: it writes `language` and the interface
changes with the next line. `max_output_tokens` is the one of the four that is
not in that dock, because it belongs to a profile: `/model` states it in the
`out:` cell beside the window when a profile is added or edited, and emptying
that cell is how the cap is dropped.

## Tool execution

```toml
tool_execution = "parallel"   # or "sequential"; parallel is the default
```

The calls in one assistant message are always *prepared* one at a time
and in the model's order: validation, the gate, a hook block, the
approval prompt, the audit record and the session grant all happen in
that order. Two approvals are never in flight at once — a surface shows
one box, and the gate's grants are recorded one call at a time.

Only execution can overlap, and only for calls with no side effects:

- `"parallel"` (default): when every call in the batch is a read, a
  search or a listing, the allowed ones run together and their results
  are reported afterwards, in the order the model asked. A batch
  holding any write, edit, shell command or unknown tool runs
  sequentially instead, because a later call may read what an earlier
  one wrote.
- `"sequential"`: every call is prepared, run and reported before the
  next one is even asked about.

Every call is answered in both modes, cancel included: a cancelled
batch still reports a result for each remaining call, so the history
keeps its `tool_call`/`tool_result` pairing and the next request is
valid.

A tool also declares its own mode, and that declaration settles the
batch: `read_file`, `search_text`, `find_files`, `list_dir`, the six
file readers (`read_lines`, `read_start`, `read_end`, `read_numbered`,
`count_file`, `list_symbols`) and the fifteen day-3 readers say they may
run beside another call, while `write_file`, `edit_file`, `shell`, its
three job tools (`job_output`, `job_list`, `job_stop`), `update_todos`
and the six write tools (`make_dir`, `delete_path`,
`copy_path`, `move_path`, `stamp_path`, `write_many_files`) say they may
not, and a tool this build does not know is treated as effectful. The
declaration can never widen what the permission gate allows.

`job_output`, `job_list` and `job_stop` are `ToolKind::Bash` in the gate,
because they act on a process rather than on a file, and they change
nothing on disk. They carry no command for the read-only checker to
inspect, so `read-only` and `plan` refuse them by name; `ask` and
`accept-edits` ask, and `full-access` allows them.

## Tool set

```toml
toolset = "core"   # or "full"; core is the default
```

Which tools a run advertises. `core` is the reading, editing and searching
subset, and it is the default in every mode — a terminal session as much as
a `--print` run: `read_file`, `read_lines`, `write_file`, `edit_file`,
`shell`, `search_text`, `find_files`, `list_dir`, `update_todos`, and the
three job tools `job_output`, `job_list` and `job_stop`, twelve in all. The
plan is in the smallest set because the system prompt asks every run to keep
one, and a checklist is the one writing-shaped tool that changes nothing on
disk. `full` is every tool this build has, 38 of them, and it is opt-in:
`--toolset full`, or
`toolset = "full"` in the config. The flag also takes `--toolset core`, and
it wins over the config key.

The set decides two things that must agree, so both are read from one
place:

- the `definitions()` list sent with every request is that subset, with
  the same schemas the full surface sends — the two differ in how many
  tools are offered and in nothing else;
- a call to a tool outside it is refused as `unknown tool: <name>`, the
  same wording a name this build never had gets, and the refusal is
  answered as a failed result so the call/result pairing stays valid.

An unknown word is a usage error, not a fallback: a run that asked for
`full` and silently got `core` would produce numbers that look like a
comparison and are not one. `core` is the default because the measurement
says so: the 38 schemas cost 5,917 tokens — 58% of the ten thousand a
session carries when it opens, 4.6% of a 128k window (see `/context`) —
while the twelve `core` schemas cost about 2,000. `--toolset full` is the way
back to the whole surface for work that needs it. (`core` gained `job_stop` and
then `update_todos`, so its schemas grew by two; `/context` measures what the
run really sends.)

## MCP servers

A Model Context Protocol server extends the tool surface with tools this build did
not write. Each one lives in a `[mcp.servers.<id>]` table and is started with the
run; the tools it advertises are offered to the model beside the built-in ones,
under the name `mcp__<server>__<tool>`, and every call to one passes the same gate
as any other tool.

```toml
# A subprocess, spoken to over its stdin and stdout.
[mcp.servers.files]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]
env = { FILES_ROOT = "." }
timeout_secs = 30
enabled = true

# An endpoint, spoken to with JSON-RPC over HTTP.
[mcp.servers.docs]
url = "https://mcp.example.com/mcp"
headers = { "X-Workspace" = "${WORKSPACE_ID}" }
bearer_token_env = "DOCS_MCP_TOKEN"
```

| Key | Meaning |
|---|---|
| `command` | The program to run, for a stdio server. Exactly one of `command` and `url` belongs in a table: neither is a server with no way in, both is a table that was half-edited, and the loader refuses both cases by name. |
| `args` | Arguments for `command`. |
| `env` | Extra environment variables for the child process, as a table of strings. |
| `url` | The endpoint to POST to, for an HTTP server. |
| `headers` | Headers sent with every request. A value may hold `"${NAME}"`, filled in from the environment when the request is built. |
| `bearer_token_env` | The *name* of the environment variable holding the token. The value is read when the client connects and is never written anywhere; a value that cannot be a variable name is refused at load, because a secret written into a file must not be echoed back either. |
| `transport` | Optional, `"stdio"`, `"http"` or `"streamable-http"`. It has to agree with the shape of the table — the keys already say which one it is. |
| `enabled` | Whether the server is used. Absent means on; `enabled = false` keeps a table in the file unstarted. |
| `timeout_secs` | How long one request may take. Absent means the client's own budget; `0` is refused, because it is not a timeout. |

A server that fails to start is a `warning:` line on stderr and a server that is not
connected; it never fails the run. Its tools are simply not offered, and the servers
beside it keep their place.

### The `/mcp` command

`/mcp` lists every configured server — its id, its transport and its state — on both
surfaces: the TUI opens a dock over the composer, and the line REPL prints the same
table as text. The dock is a table of four columns: `[x]`/`[ ]` for the switch, the
id, `stdio`/`http`, and the state — `connected · N tools`, `disabled` or `error`.
Under the list, two rows say what the chosen server is doing: the failure message
for one whose last attempt failed, and otherwise the command or endpoint it uses
followed by the tools it offers.

| Key | What it does |
|---|---|
| `↑`/`↓`, `j`/`k` | Choose a server. |
| `Space` | Switch the chosen server on or off for this session: it is connected at once, or stopped and its tools taken off the surface. The config file is not touched. |
| `r` | List the chosen server's tools again, connecting it first if it is not connected. |
| `Enter` | Write the whole table down, atomically, and apply whatever the session had not taken yet. |
| `Esc` | Close the dock. |
| Wheel | Walk the list, as `↑`/`↓` do. |
| Click | Choose a row; a second click on the chosen row switches it; a click on the `[x]`/`[ ]` switches it at once; a click on a button of the foot is the key it names. |

`Space` is the session's, so a server can be tried off without editing a file the
user reviewed. `Enter` is what writes it down — and when a turn is running, the write
waits for that turn to end instead of being dropped: a turn that already sent its
request cannot take a new tool surface, so the switches land with the first request
that can carry them, before the queued next line opens a turn.

## Run budget

```toml
run_budget_ms = 240000   # optional; omit this key for no time budget
```

Wall-clock budget for one user turn, model calls, tool calls and a
pending approval all included, covering any follow-up turn that queued
work starts. Omitted means no budget, which is the default and the only
setting portable to every workload.

When the budget expires the turn is cancelled (in-flight tools see the
token), every tool call left without an answer is answered with
`run_budget timeout after {ms}ms`, and the turn ends as a failed turn
with that message. `run_budget_ms = 0` is rejected like
`max_rounds = 0`: omit the key instead.

## Permissions

```toml
[permissions]
mode = "ask"   # read-only | ask | accept-edits | full-access | plan

[permissions.rules]
"bash(git status*)" = "allow"
"write(~/secrets/*)" = "deny"
"read" = "allow"
```

Modes:

- `read-only` — reads and searches run; writes and shell commands are
  denied.
- `ask` (default) — reads run freely; everything else asks first.
- `accept-edits` — file edits inside the workspace run freely; edits
  outside the workspace root, `.git/` paths, and `.env*` files still
  ask.
- `full-access` — everything runs without asking. Throwaway
  directories only.
- `plan` — read-only investigation that ends with a plan instead of
  changes.

Rule keys are a tool name, optionally with an argument pattern in
parentheses matched against the call's main argument (command, path,
or search pattern). Decisions are `allow`, `ask`, or `deny`; when
several rules match, `deny` wins over `ask`, which wins over `allow`.
A `--permission-mode` flag overrides the configured mode, and
`--yes` approves every ask-tier call without prompting. The
catastrophic-command blocklist applies in every mode and cannot be
allowed by any rule.

## Project context, skills, and hooks

- Context files: `AGENTS.md`, `CLAUDE.md`, and `CLAUDE.local.md` are
  loaded from the agent directory and every ancestor of the working
  directory. `SYSTEM.md` replaces the system prompt;
  `APPEND_SYSTEM.md` extends it. `-c` / `--no-context-files` skips
  context files for one run.
- Skills: `SKILL.md` instruction packs discovered in
  `%USERPROFILE%\.aivora\skills`, `~/.agents/skills`,
  `<cwd>/.aivora/skills`, and `<cwd>/.agents/skills`, indexed in the
  system prompt. A directory whose name carries `.bak` is skipped, so a
  backup kept beside a skill cannot shadow it. The index names each root
  once and lists the skills of that root under it — the file is always
  `<root>/<slug>/SKILL.md` — with the description cut to 160 characters,
  and the file itself is read only when a task matches it.
- Hooks: JSON files in `%USERPROFILE%\.aivora\hooks\*.json` and
  `<cwd>/.aivora/hooks/*.json` can check, block, or annotate tool
  calls and results.

## Data locations

Aivora keeps its own files in a state directory: `AIVORA_HOME` when that
is set, otherwise `%USERPROFILE%\.aivora` on Windows and `~/.aivora`
elsewhere. What a *run produced* lives there, split per workspace, so a
`git status` stays clean and a read-only checkout still works.

| Data | Location |
|---|---|
| Sessions | `<state dir>/sessions.db` |
| A workspace's events | `<state dir>/workspaces/<key>/events.sqlite` |
| A workspace's audit log | `<state dir>/workspaces/<key>/audit/decisions.jsonl` |
| Command output cut at the budget | `<state dir>/spill/` |
| Global config | `<state dir>/config.toml` |
| Global skills and hooks | `<state dir>/skills`, `<state dir>/hooks` |

`<key>` is the workspace's directory name plus a hash of its full path,
so two checkouts of the same name do not share an event database.

What the *project* configured stays in the project and is reviewed with
it: `aivora.toml`, `.aivora/config.toml`, `.aivora/hooks` and
`.aivora/skills`.

A database an older build left at `.aivora/events.sqlite` inside a
workspace is moved into the state directory the next time that workspace
runs: it is copied, checked to hold at least as many events as the
original, and only then removed. If the copy cannot be made, nothing is
deleted and the sink keeps writing where the rows already are, so a
failed move never costs a session's history. The three searching tools —
`list_dir`, `find_files`, `search_text` — skip a `.aivora` directory
inside a workspace whether or not `hidden` is set, so a leftover one
never turns up as project content.

Telemetry and the audit log contain prompts and tool output. Off the
workspace they cannot be committed by accident; the one directory that
can still be inside a repository, the old in-workspace location a
failed move falls back to, keeps the `.gitignore` guard holding `*`.
