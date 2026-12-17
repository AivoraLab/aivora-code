# Architecture

Aivora Code is a Cargo workspace: eight library crates plus the
`aivora` binary. The design rule is simple — each concern lives in
exactly one crate, dependencies point one way, and every surface
(CLI, REPL, print mode) only renders protocol events.

## Crate map

| Crate | Responsibility |
|---|---|
| `aivora-provider` | OpenAI-compatible model calls: SSE streaming, reasoning and tool-call fragment assembly, usage accounting. Knows nothing about tools, sessions, or UI. |
| `aivora-protocol` | Versioned event model and envelope shared by every surface, plus the print-mode result object and exit codes. |
| `aivora-agent` | The turn loop: context assembly, continuation on truncation, tool dispatch through the gate, event emission. No UI. |
| `aivora-tools` | The eight tools (`read`, `write`, `edit`, `bash`, `grep`, `glob`, `ls`, `todo`): definitions, argument validation, execution, shared output budget. |
| `aivora-gate` | The single permission gate: modes, pattern/plain rules, catastrophic-command blocklist, session grants, decision records. |
| `aivora-runtime` | Durable SQLite sessions: append-only event log, message history, list/resume, process lease, export/import. |
| `aivora-telemetry` | Project-local SQLite event sink (`.aivora/events.sqlite`) with queryable projections and usage summaries. |
| `aivora-config` | TOML config and provider profiles, context files, skills discovery, JSON hooks. |
| `aivora` (binary) | CLI surface: flags, subcommands, REPL, print-mode output contract, wiring. |

## Dependency direction

```text
aivora (binary)
  ├── aivora-agent ──── aivora-provider
  │       ├──────────── aivora-tools
  │       ├──────────── aivora-gate
  │       └──────────── aivora-protocol
  ├── aivora-runtime ── aivora-protocol
  ├── aivora-telemetry ─ aivora-protocol
  └── aivora-config
```

`aivora-protocol` depends on nothing else in the workspace; it is the
shared vocabulary. The provider never learns about tools or sessions,
the agent never renders UI, and the binary is the only place that
wires everything together.

## How a turn flows

1. The binary loads config, context files, skills, and hooks, then
   hands the agent a prompt and a session.
2. The agent assembles context and calls the provider, streaming
   text and reasoning deltas back as protocol events.
3. When the model requests a tool, the call goes through the gate.
   The gate checks the active mode, configured rules, session grants,
   and the blocklist, and records its decision. There is no second
   path to execution.
4. Approved tools run in `aivora-tools`; results are bounded by the
   shared output budget and returned to the model. The loop repeats
   up to the configured round limit.
5. Every event is appended to the session event log in
   `aivora-runtime` and mirrored into project telemetry, so a session
   can be resumed, listed, or inspected with plain SQL.

## Invariants

- Every tool call passes the gate. No exceptions, no bypass flag
  inside the engine; `--yes` and permission modes only change how the
  gate decides.
- API keys come from the environment or config references, never from
  source, and are redacted from error paths.
- Tool output is bounded (50 KB / 2,000 lines) with truncation
  announced in-band, so a runaway command cannot flood the context.
- Sessions are durable by default; interrupting a turn leaves a
  resumable history rather than a corrupt one.
