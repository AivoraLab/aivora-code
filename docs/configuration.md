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

## Turn limits

```toml
max_rounds = 3
```

`max_rounds` caps how many tool rounds one user turn may take before
the agent stops and reports back. The default is 3.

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
