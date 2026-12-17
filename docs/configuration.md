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
provider profiles so keys stay in the environment.

## Provider profiles

```toml
[providers.example]
base_url = "https://api.example.com/v1"
api_key_env = "AIVORA_API_KEY"   # env var holding the key; "" = no key needed
model = "<model-id>"
```

Select a profile with `--provider <id>`. The key itself is never
stored in the config file; the profile only names the environment
variable that holds it.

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
