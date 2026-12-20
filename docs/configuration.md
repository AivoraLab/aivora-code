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

```toml
[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = "DEEPSEEK_API_KEY"
model = "deepseek-chat"
context_limit = 131072          # tokens; the documented default is 131072
```

`context_limit` is the model's window in tokens, and it is what
compaction measures the conversation against. A value of `0`, or one
under 4096, is rejected when the config is loaded: such a window cannot
hold a system prompt, the tool definitions and one exchange, so it is a
typo rather than a setting. Omit the key for the default.

With a window known, a turn compacts on its own:

- before a model request, when the estimated context plus a 16384-token
  reserve reaches the window (the notice says how many tokens it
  thinks the context holds);
- after a request the endpoint refused as too long, once per turn: the
  conversation is compacted and the request is retried exactly once.

Compaction replaces the older part of the conversation with one summary
the model writes, keeping the system prompt, the last ~20000 tokens and
the turn that is running. It never cuts between an assistant message
carrying tool calls and the results answering it, so the pairing a
strict endpoint requires survives. A turn may compact at most 8 times;
past that it fails with the provider's reason instead of looping. With
no profile — flags or environment only — the window is unknown and
nothing is compacted automatically.

`/compact` runs the same path on demand, from the REPL or the TUI, and
reports what it did. The summary is stored with the transcript, so a
resumed session continues from it and only the system prompt is
refreshed.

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
batch: `read_file`, `search_text`, `find_files`, `list_dir` and the six
file readers (`read_lines`, `read_start`, `read_end`, `read_numbered`,
`count_file`, `list_symbols`) say they may run beside another call,
`write_file`, `edit_file`, `shell` and `update_todos` say they may not,
and a tool this build does not know is treated as effectful. The
declaration can never widen what the permission gate allows.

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
  system prompt.
- Hooks: JSON files in `%USERPROFILE%\.aivora\hooks\*.json` and
  `<cwd>/.aivora/hooks/*.json` can check, block, or annotate tool
  calls and results.

## Data locations

| Data | Location |
|---|---|
| Sessions and event log | `%USERPROFILE%\.aivora\sessions.db` (`~/.aivora/sessions.db` elsewhere) |
| Project telemetry | `.aivora/events.sqlite` in the working directory |

Telemetry contains prompts and tool output. Do not commit it; the
agent drops a `.aivora/.gitignore` guard when it creates the
directory.
