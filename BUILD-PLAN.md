# Aivora Code — build plan

Decided 2026-12-17: a clean crate split, all code written from
scratch. Windows-first, single agent in v1, one OpenAI-compatible
provider path (any endpoint speaking that shape plugs in through
config or environment).

Guiding principle: the harness carries the hard parts — validation,
permissions, context, persistence — and the model decides inside a
narrow frame, so weak or free models still work.

## Parity target

The target is **100% feature and behavior parity** with the reference
behavior set for a modern terminal coding agent, measured item by item
in [`PARITY.md`](PARITY.md): every user-facing behavior is listed there
as done, partial, or missing, with the milestone that closes it.
Parity is about behavior, not code: the implementation is entirely our
own, and deliberate divergences (Windows-first, TOML config, a single
OpenAI-compatible provider, `--yes`, telemetry kept out of the tree, the
`max_rounds` cap) are recorded in `PARITY.md` instead of being silently
absorbed. A milestone is not done because its code exists; it is done
when its pass criteria below are demonstrated and the matching
`PARITY.md` rows flip.

## Architecture

Cargo workspace, twelve library crates plus the `aivora` binary. The
release version and edition live once in the workspace `Cargo.toml`;
member crates inherit both.

| Crate | Responsibility |
|---|---|
| `aivora-provider` | Model calls over OpenAI-compatible SSE streaming: text/reasoning/tool-call deltas, assembled response, usage, finish reasons. Knows nothing about tools, sessions, or UI. |
| `aivora-protocol` | Versioned event model (turn/message/thought/tool/usage/notice/plan) in an envelope with session, sequence, turn, and origin; print-mode result object and exit codes. Unknown events round-trip verbatim. |
| `aivora-agent` | The turn loop: history, continuation when a reply is truncated, sequential tool dispatch through the gate, protocol event emission. No UI. |
| `aivora-exec` | The in-process core the tools run on: file access with a verified cache, decoding, the line kernels, ranges, symbols, the day-3 filters, paths, hashing, comparison and query modules, the write operations, and the command runner that answers a common command line without spawning a shell. Depends on nothing in the workspace but `anyhow`. |
| `aivora-tools` | The thirty-eight tools (`read_file`, `write_file`, `edit_file`, `shell`, `job_output`, `job_list`, `job_stop`, `search_text`, `find_files`, `list_dir`, `update_todos`, the six readers `read_lines`, `read_start`, `read_end`, `read_numbered`, `count_file`, `list_symbols`, the fifteen day-3 readers `file_info`, `compare_files`, `sort_lines`, `unique_lines`, `select_columns`, `translate_chars`, `query_json`, `process_fields`, `convert_encoding`, `path_file_name`, `path_dir_name`, `resolve_path`, `dir_size`, `find_program`, `hash_file`, and the six write tools `make_dir`, `delete_path`, `copy_path`, `move_path`, `stamp_path`, `write_many_files`): definitions, argument validation, execution, 16 KiB / 2,000-line output budget, and the job registry in `jobs.rs` that keeps a command past its `shell` timeout running. |
| `aivora-gate` | The single permission gate every tool call passes: five modes, pattern and plain rules, catastrophic-command blocklist, session grants, decision records. |
| `aivora-backend` | The in-process contract a surface drives: `AgentBackend` (`prompt`, `subscribe`, `cancel`, `resolve_interaction`), `Host`, turn handles and outcomes, and the wake-on-cancel token. Depends on the protocol only, so a daemon client links it without the agent or the store. |
| `aivora-runtime` | The host layer: owns the agent, transcript and recorder for a turn and runs it, plus durable SQLite sessions under the agent directory — append-only event log, message history, list/prefix-resume, lease, JSONL export/import, Markdown export. |
| `aivora-telemetry` | The event sink of one workspace, at `<aivora_home>/workspaces/<key>/events.sqlite` in the state directory rather than in the tree: every protocol event, queryable projections, per-session usage summaries, and the one-time adoption of an older build's in-project `.aivora/events.sqlite`. |
| `aivora-config` | TOML config and provider profiles, context files (`AGENTS.md` / `CLAUDE.md` ancestor walk, `SYSTEM.md` / `APPEND_SYSTEM.md`), skills discovery, JSON hooks, and the per-workspace state directory the sessions, events and audit log live in. |
| `aivora-mcp` | An MCP client: one handshake (`initialize` → `notifications/initialized` → `tools/list`) over a child process's pipes or over HTTP with a JSON body or an event stream, then the tools a server advertises under names qualified so a call routes back to the server and tool it came from. Takes the shape of a `[mcp.servers.<id>]` table from `aivora-config`; a bearer token is read from the environment and never written anywhere, and one server's failure is one warning line. |
| `aivora-tui` | The full-screen surface: the intro scene and mascot, transcript, composer, running line and footer, and the docks (`/mcp`, `/model`, `/context`, skills, sessions, settings, the language), in English or Vietnamese. Depends on nothing in the workspace — it draws the events it is handed and asks the binary for everything else over channels. |
| `aivora` (binary) | CLI surface only: flags, subcommands, REPL with slash commands, print-mode output contract, wiring context/skills/hooks into a turn, and the two things that outlive a session — starting the MCP servers at start-up, and stopping them and the background jobs a run left behind on the way out. |

Dependency direction is one-way, no cycles:

```
aivora (bin) ──> aivora-agent ──> aivora-provider
      │               ├──────────> aivora-tools ──> aivora-exec
      │               ├──────────> aivora-gate
      │               ├──────────> aivora-backend ──> aivora-protocol
      │               └──────────> aivora-protocol
      ├──────────> aivora-runtime ──> aivora-agent
      │                    ├────────> aivora-backend
      │                    ├────────> aivora-config
      │                    ├────────> aivora-provider
      │                    ├────────> aivora-protocol
      │                    └────────> aivora-telemetry ──> aivora-protocol
      ├──────────> aivora-backend
      ├──────────> aivora-provider
      ├──────────> aivora-protocol
      ├──────────> aivora-gate
      ├──────────> aivora-tools
      ├──────────> aivora-telemetry ──> aivora-protocol
      ├──────────> aivora-mcp ──> aivora-config
      ├──────────> aivora-tui
      └──────────> aivora-config
```

`aivora-protocol` is wire types only and depends on nothing else in the
workspace. `aivora-backend` sits directly on it and holds the trait a
surface drives, so a daemon client can link both without the agent, the
store or a UI. `aivora-tools` sits on `aivora-exec`, which depends on
nothing in the workspace but `anyhow`; `aivora-exec`, `aivora-gate`,
`aivora-config` and `aivora-tui` are leaves. `aivora-mcp` sits on
`aivora-config`, for the shape of a server table and the environment
placeholder in a header, and on nothing else in the workspace — its one
edge to `aivora-tools` is a dev-dependency the tests read and a release
does not build. `aivora-runtime` is the host layer and owns the agent
for the length of a turn, which is why it depends on `aivora-agent`.
Surfaces never touch the agent: they drive `AgentBackend`, render the
envelopes they subscribe to, and answer `InteractionRequested` through
`resolve_interaction`. No tool runs except through the gate in
`aivora-agent`.

## Milestones

Version mapping: **M0 = 0.1.0, M1 = 0.2.0, M2 = 0.3.0**, then 0.x
releases per milestone until **1.0.0**, which is cut only when the
agent is stable enough for daily use and the `PARITY.md` checklist is
closed apart from recorded divergences.

Released so far: 0.1.0 is M0, 0.2.0 is M1, 0.3.0 is M2, and 0.3.1,
0.3.2 and 0.3.3 are the tail of M2 — distribution first, then the MCP
client — shipped while M3, M4 and M5 are still open.

- **M0 — first real run (0.1.0).** Scope in code: streaming provider
  with reasoning and usage, versioned protocol events and the print
  result object, agent loop with continuation on truncation, the original
  eight tools with the shared output budget, the gate (five modes, pattern
  rules, blocklist, session grants, decision records), SQLite sessions
  with list/continue/prefix-resume/lease/export-import, per-workspace
  telemetry, TOML config with provider profiles, context files, skills
  discovery, JSON hooks, and the CLI (REPL with slash commands,
  `--print` in text/json/stream-json, `--permission-mode`,
  `--resume`/`--continue`, `session list`, `config`, `version`).
  Pass: CI is green on Windows and Linux; on a Windows machine,
  `cargo check` passes and the REPL reads and edits a real file through
  a live endpoint in a throwaway directory, asking the gate before
  write/edit/bash; `--print` in all three formats and
  `--resume`/`--continue` behave as documented.
- **M1 — CLI completeness and auditability (0.2.0).** Close the
  partial rows M0 leaves behind: session export/import/rename/delete
  as CLI subcommands, decision records persisted and auditable from
  the CLI, `tool_gate` events carrying layer/rule/reason, plan events
  emitted by the `update_todos` tool, tool-call status transitions, hooks
  observing every tool call (not only ask-tier), hook context injected
  mid-turn, usage/cost reporting in the result object and a usage
  command, provider retries with backoff and a stream idle timeout,
  `read_file` line ranges. Pass: each item demonstrated end to end, not
  just present as a library API.
- **M2 — context and extensibility (0.3.0).** Compaction (manual
  `/compact` and automatic near the configured context limit, with a
  context-usage display), web search/fetch tools behind the gate, an
  MCP client (stdio first, HTTP too) whose tools pass the same gate —
  it landed early, in 0.3.2, ahead of the other items here — native
  skill invocation (including user-invoked skills), wider hook
  lifecycle events and matchers, config scope merging. Pass: a long
  session survives compaction without losing the thread; a web task
  and an MCP-backed task complete through the gate.
- **M3 — TUI and sandbox.** Full-screen terminal UI replacing the
  line REPL for daily use: slash-command completion, keybindings,
  themes, markdown and diff rendering, tool-call cards; an OS-level
  sandbox for shell commands with filesystem and network controls;
  background shell tasks; parallel tool execution and steering where
  the surface needs them. Pass: daily work happens in the TUI; a
  sandboxed command demonstrably cannot write outside its allowance.
- **M3.5 — Protocol & Async Backend Gate (0.2.0).** Landed, ahead of
  M3: `ClientCommand` (prompt/cancel/approval/steer) and
  `InteractionRequested`/`InteractionResolved` live in
  `crates/aivora-protocol`; the `AgentBackend: Send + Sync` trait lives
  in `crates/aivora-backend`, which is the layer M4 swaps. `Agent`
  carries a `CancellationToken` covering the stream, tool execution and
  a pending approval, and takes an explicit per-session `cwd` — nothing
  in the tree calls `set_current_dir`. REPL and TUI drive the core only
  through `InProcessBackend`, so the surfaces do not change when the
  backend does. Pass: a turn cancelled through `AgentBackend` stops
  mid-stream, mid-tool and while an approval is pending, and no crate
  in the tree calls `set_current_dir`.
- **M4 — daemon, wire protocol, distribution.** A background daemon
  owning sessions, a socket/HTTP wire API over the same protocol
  events (including bidirectional stream-json input and remote
  attach), background tasks with notifications, shell completions.
  Distribution is already out ahead of the daemon: release binaries,
  the self-updater and the new-version notice landed in 0.3.1 and
  0.3.3. Pass: a second client attaches to a running session; an
  installed binary updates itself.
- **M5 — orchestration and verification.** Subagent delegation,
  parallel agents in isolated worktrees, and an automated verification
  loop that only reports done with evidence (tests run, output shown).
  Pass: a delegated task completes in isolation and merges back with
  its verification evidence attached. 1.0.0 follows when this is
  daily-use stable.

## Non-goals for v1

- One agent per session in v1; orchestration arrives at M5, not
  before.
- No HTTP server surface in v1; the CLI and print mode are the
  interfaces until the M4 daemon.
- One provider path: OpenAI-compatible endpoints only, selected by
  profile. No per-vendor native APIs in v1.
- Windows is the primary target; other platforms build and run, but
  Windows behavior wins ties.
- Telemetry stays local: every event a run produces lands in the
  workspace's state directory, one database a workspace at
  `<aivora_home>/workspaces/<key>/events.sqlite`, outside the tree. An
  older build's in-project `.aivora/events.sqlite` is adopted there
  once, and that directory keeps the `.gitignore` guard for the one
  case a move fails. No remote collection, and prompts and tool output
  are never committed.

## Honest status

The code compiles. CI (`.github/workflows/ci.yml`) runs on every push,
on `windows-latest` and `ubuntu-latest`: `cargo fmt --check`, clippy
with `-D warnings`, `check --workspace --all-targets`, and
`test --workspace` — `--workspace` on every step, because without it
cargo would run only the root package and a member crate's tests would
never run at all. That makes the earlier "written but never compiled"
status and its advice to send compile logs back both obsolete — run
`cargo check` locally instead.

CI is not claimed to be green here, and no branch's run is named: the
`feat/m3.5-protocol-gate` branch this file used to point at is far
behind main, so a run on it would say nothing about this tree. The
Linux job had been red on a dead-code lint over a Windows-only test
helper in `crates/aivora-mcp/tests/stdio.rs` — a helper only the
Windows grandchild test calls, so on Linux it was compiled and never
used, and clippy's `-D warnings` made that fatal. `is_running` and
`grandchild_pid` already carried `#[cfg(windows)]`; `launching_config`,
added with that test in `83e5d82`, did not, so that one function failed
the job. This round gates it, and a Linux build now compiles none of the
three. The Linux job cannot be run on this machine; the answer arrives
from the workflow on the next push.

What is still unproven is per-milestone demonstration. A `PARITY.md`
row reads `done` because the behavior exists in the shipped surface and
its code builds and passes its tests, not because the pass criteria
above have been run end to end. Treat a milestone as complete only when
those criteria are demonstrated and the matching rows flip.
