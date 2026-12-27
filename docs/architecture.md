# Architecture

Aivora Code is a Cargo workspace: twelve library crates plus the
`aivora` binary. The design rule is simple — each concern lives in
exactly one crate and dependencies point one way. Every surface (CLI,
REPL, TUI, print mode) drives the same `AgentBackend` contract, renders
the protocol envelopes it subscribes to, and answers approvals through
`resolve_interaction`; no surface calls the agent directly.

## Crate map

| Crate | Responsibility |
|---|---|
| `aivora-provider` | OpenAI-compatible model calls: SSE streaming, reasoning and tool-call fragment assembly, usage accounting. Knows nothing about tools, sessions, or UI. |
| `aivora-protocol` | Versioned event model and envelope shared by every surface, plus the print-mode result object and exit codes. |
| `aivora-backend` | The contract surfaces drive: `AgentBackend`, `Host`, turn handles and outcomes, backend errors, and the cancellation token that wakes waiters. Depends on `aivora-protocol` only. |
| `aivora-agent` | The turn loop: context assembly, continuation on truncation, tool dispatch through the gate, event emission. No UI. |
| `aivora-exec` | The in-process core the tools run on: file access with a verified cache, decoding, the line kernels, ranges, symbols, the day-3 filters, paths, hashing, comparison and query modules, the write operations, and the command runner that answers a common command line without spawning a shell. Depends on nothing in the workspace but `anyhow`. |
| `aivora-tools` | The thirty-eight tools (`read_file`, `write_file`, `edit_file`, `shell`, `job_output`, `job_list`, `job_stop`, `search_text`, `find_files`, `list_dir`, `update_todos`, the six readers `read_lines`, `read_start`, `read_end`, `read_numbered`, `count_file`, `list_symbols`, the fifteen day-3 readers `file_info`, `compare_files`, `sort_lines`, `unique_lines`, `select_columns`, `translate_chars`, `query_json`, `process_fields`, `convert_encoding`, `path_file_name`, `path_dir_name`, `resolve_path`, `dir_size`, `find_program`, `hash_file`, and the six write tools `make_dir`, `delete_path`, `copy_path`, `move_path`, `stamp_path`, `write_many_files`): definitions, argument validation, execution, shared output budget, and the job registry in `jobs.rs` that keeps a command past its `shell` timeout running. |
| `aivora-gate` | The single permission gate: modes, pattern/plain rules, catastrophic-command blocklist, session grants, decision records. |
| `aivora-runtime` | The host layer: owns the agent, transcript, recorder and hooks for a turn and publishes its events, plus durable SQLite sessions — append-only event log, message history, list/resume, process lease, export/import. |
| `aivora-telemetry` | SQLite event sink per workspace (in the state directory, never in the project) with queryable projections, usage summaries, and a verified one-time move of a database an older build left behind. |
| `aivora-config` | TOML config and provider profiles, context files, skills discovery, JSON hooks, and the `[mcp.servers.<id>]` tables — including the atomic `enabled` switch the panel writes without disturbing a comment. |
| `aivora-mcp` | An MCP client: `initialize` → `notifications/initialized` → `tools/list` over a stdio child or an HTTP endpoint, the tools a server advertises, and one short `error` per failed server. A bearer token is read from the environment when the connection opens and is never written into a log, an error or a stored transcript. |
| `aivora-tui` | The interactive surface: a transcript model rendered at draw time and wrapped to the real terminal width, scrollback, Markdown, an approval popup, slash commands and a usage footer. |
| `aivora` (binary) | CLI surface: flags, subcommands, TUI/REPL dispatch, print-mode output contract, wiring. |

## Dependency direction

```text
aivora (binary)
  ├── aivora-agent ──── aivora-provider
  │       ├──────────── aivora-tools ── aivora-exec
  │       ├──────────── aivora-gate
  │       ├──────────── aivora-backend ── aivora-protocol
  │       └──────────── aivora-protocol
  ├── aivora-runtime ── aivora-agent
  │       ├──────────── aivora-backend
  │       ├──────────── aivora-config
  │       ├──────────── aivora-provider
  │       ├──────────── aivora-protocol
  │       └──────────── aivora-telemetry ── aivora-protocol
  ├── aivora-mcp ────── aivora-config
  ├── aivora-tools ──── aivora-exec
  ├── aivora-backend ── aivora-protocol
  ├── aivora-telemetry ── aivora-protocol
  ├── aivora-provider
  ├── aivora-protocol
  ├── aivora-gate
  ├── aivora-tui
  └── aivora-config
```

The binary names all eleven of these directly: the process, not the turn
loop, is what starts the MCP servers and stops them on the way out, and it is
the only place that knows the run is over and the jobs it started must end.

`aivora-protocol` depends on nothing else in the workspace; it is the
shared vocabulary. `aivora-exec` is the core every tool runs on,
reads and writes alike, and it depends on nothing in the workspace but
`anyhow`. `aivora-backend` depends only on the protocol, so a daemon
client can link the contract without the agent, the store or a UI. The
provider never learns about tools or sessions, the agent never renders
UI, `aivora-runtime` owns the agent for a turn because it is the host
layer, `aivora-mcp` reads `aivora-config` for the shape of a
`[mcp.servers.<id>]` table and depends on nothing else in the workspace
but a test-only `aivora-tools`, `aivora-tui` depends on no crate in the
workspace at all — it draws envelopes and words, never the engine — and
the binary is the only place that wires everything together.

## How a turn flows

1. The binary loads config, context files, skills, and hooks, then
   hands the agent, transcript and recorder to `InProcessBackend`.
2. A surface calls `prompt()` and subscribes to the update stream. The
   backend starts the turn, and the agent assembles context and calls
   the provider, publishing text and reasoning deltas as envelopes
   (stored by the recorder, broadcast to every subscriber).
3. Before that request, the agent compares its estimate of the context
   (the latest reported `usage.input_tokens` plus what was appended
   since, tool definitions included) with the profile's window. Near
   the reserve it compacts first; if the endpoint refuses a request as
   too long, it compacts and retries once. A cut never lands between an
   assistant message carrying tool calls and the results answering it,
   and never inside the turn that is running.
4. When the model requests a tool, the call goes through the gate.
   The gate checks the active mode, configured rules, session grants,
   and the blocklist, and records its decision. There is no second
   path to execution.
5. Approved tools run in `aivora-tools`; results are bounded by the
   shared output budget and returned to the model. The loop repeats
   for as long as the model keeps calling tools: no round cap unless
   `max_rounds` is configured, and then that many rounds plus one final
   call with no tools offered.
6. A message typed while the turn runs has two destinations, and they
   differ in timing: steering is folded into the turn at its next round,
   while a follow-up becomes its own turn — with its own
   `turn_started` — once this one has answered. A turn that is
   cancelled, fails or runs out of budget runs no follow-up and says
   what it dropped.
7. Every event is appended to the session event log and mirrored into
   project telemetry by the recorder, so a session can be resumed,
   listed, or inspected with plain SQL. A write that fails is reported,
   never swallowed.
8. A cancel is a token, not a dropped future: the turn ends on its own
   terms, emits `turn_ended { cancelled }`, and answers any tool call it
   never ran so the transcript stays valid for the next request.

## Invariants

- Every tool call passes the gate. No exceptions, no bypass flag
  inside the engine; `--yes` and permission modes only change how the
  gate decides.
- API keys come from the environment or config references, never from
  source, and are redacted from error paths.
- Tool output is bounded (16 KiB / 2,000 lines) with truncation
  announced in-band, so a runaway command cannot flood the context.
- Sessions are durable by default; interrupting a turn leaves a
  resumable history rather than a corrupt one.
- The transcript is always a valid request: every `tool_call` has its
  `tool_result`, whether the turn answered, was cancelled, ran out of
  budget, failed on the provider, or was compacted mid-flight.
