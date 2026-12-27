# Aivora Code — behavior parity checklist

This file measures one thing: how much of the reference behavior set
for a modern terminal coding agent Aivora Code reproduces, behavior by
behavior. It describes behaviors generically and judges them against
the code as written in this repository. "Done" means the behavior is
implemented in the shipped surface (CLI/binary), not only as a library
API; library-only pieces are marked partial and say so. The workspace
compiles and CI — format check, clippy with warnings denied, check and
tests on Windows and Linux — is green, so a `done` row is backed by
code that builds and passes its tests. Rows still flip to demonstrated
only when a milestone's pass criteria are actually run; see the status
section of `BUILD-PLAN.md`.

**Counts: 209 behaviors — 131 done, 30 partial, 48 missing.**

Status key: `done` = implemented in the user-facing surface,
`partial` = partly implemented or library-only, `missing` = not
implemented. "Closes" is the milestone that finishes the item
(M0 = 0.1.0, M1 = 0.2.0, M2 = 0.3.0; M3.5 is the protocol and async
backend gate, landed in 0.2.0 — see `BUILD-PLAN.md`). For done items
it is the milestone that delivered them.

## CLI flags and subcommands

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Interactive surface: full-screen TUI, line REPL as fallback | done | M0 | TUI when stdout is a terminal, REPL when it is redirected; streamed replies, gate prompts inline. |
| `--print <prompt>` one-shot turn, then exit | done | M0 | Empty prompt is a usage error. |
| `--output-format text\|json\|stream-json` | done | M0 | Requires `--print`. |
| `--cwd <dir>` working-directory selection | done | M0 | Validated; stored session cwd agrees run to run. |
| `--provider <id>` profile selection | done | M0 | Named profiles plus legacy single profile. |
| `--base-url` / `--api-key` / `--model` flags | done | M0 | Base URL and key also read from environment. |
| `--system-prompt` replace / `--append-system-prompt` append | done | M0 | Replace beats `SYSTEM.md`; append lands after context and skills. |
| `-c` / `--no-context-files` | done | M0 | Skips `AGENTS.md`/`CLAUDE.md` loading. |
| `--resume [id]` with unique-prefix matching | done | M0 | Ambiguous prefix is a usage error naming candidates. |
| Bare `--resume` session picker | done | M0 | Number or id/prefix; in print mode lists to stderr and exits 2. |
| `--continue` most recent session in directory | done | M0 | Errors when none exists. |
| `--permission-mode <mode>` | done | M0 | Five modes; flag beats config. |
| `--yes` approve asks without prompting | done | M0 | Deliberate divergence; see below. |
| `--debug` diagnostics to stderr | done | M0 | Paths, profile, mode, session, context files, skills/hooks counts. |
| `--help` / `--version` | done | M0 | Generated from the flag definitions. |
| `version` subcommand (bare number) | done | M0 | |
| `config` subcommand | partial | M1 | Prints config/agent/sessions/skills/hooks paths only; no get/set/edit. |
| `setup` subcommand: guided first-run wizard | done | M2 | Delivered in 0.3.2: `aivora setup` asks five questions — endpoint, key with the echo off, model from the endpoint's own listing, window — writes the profile through the config layer, and carries on into the screen it was started for. It opens by itself when there is no profile and nothing in the environment, and refuses under `--print` or without a terminal on both ends (`src/setup.rs`, `src/subcommand.rs`). |
| `uninstall` subcommand | done | M2 | Delivered in 0.3.2: `aivora uninstall` takes the install directory off the user `Path` as text, so every other segment survives byte for byte, and deletes the binary once the process holding it has exited, or hands the job to the setup executable's own `unins000.exe`. Config and sessions survive unless `--purge`, `--yes` answers the question, and `scripts/uninstall.ps1` does the same from a prompt (`src/uninstall.rs`, `src/subcommand.rs`). |
| `session list [--all] [--json]` | done | M0 | This directory by default; listing creates no database. |
| Session export/import/rename/delete subcommands | partial | M1 | Runtime library implements export/import/rename; no CLI surface, no delete anywhere. |
| Prompt from stdin / piped input | missing | M1 | `--print` takes an argument only. |
| `@file` mentions expanding into the prompt | missing | M2 | |
| `--max-turns` / `--max-tokens` / temperature flags | missing | M1 | An optional `max_rounds` cap exists in config; provider options exist but are unwired. |
| Allowed/disallowed tool list flags | missing | M2 | Rules can approximate this in config. |
| Extra workspace directories (`--add-dir` style) | missing | M3 | Single cwd; accept-edits root is the git root. |
| Verbose/quiet levels beyond `--debug` | partial | M1 | One diagnostics flag; no verbosity scale. |
| Shell completions generation | missing | M4 | |

## Print-mode output contract and exit codes

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Text format: final assistant text only on stdout | done | M0 | Notices and errors on stderr. |
| JSON format: one result object | done | M0 | Session, stop reason, text, usage, error, exit code. |
| Stream-json: one event envelope per line, result last | done | M0 | Events print as they happen. |
| Exit codes 0 completed / 1 failed-or-incomplete / 2 usage / 130 cancelled | done | M0 | Mirrored in the result object's `exit_code`. |
| Empty final response with no tool calls is a failure | done | M0 | Exit 1 with an explicit error. |
| Incomplete stops (token cap, refusal, round cap) exit non-zero | done | M0 | Stop reason names which. |
| Ctrl+C cancels the turn, exit 130 | done | M0 | Cancels the stream, a running tool and a pending approval; a second Ctrl+C exits, and print mode exits 130. |
| Ask-tier calls denied in print mode without opt-in | done | M0 | Deny reason names the flag/mode that would allow it. |
| Cost, duration, and turn count in the result object | missing | M1 | Usage tokens only. |
| Bidirectional stream-json input format | missing | M4 | Arrives with the daemon/wire work. |

## Protocol events

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Versioned envelope (`v`, session, seq, turn, origin) | done | M0 | Protocol version 1; additive changes keep it. |
| `turn_started` / `turn_ended` with stop reason | done | M0 | Agent emits turn number plus stop string. |
| `user_message` / `assistant_message` | done | M0 | |
| `message_started` / `message_chunk` / `message_ended` | done | M0 | One message id per provider call. |
| `thought_chunk` for reasoning, separate from text | done | M0 | |
| `tool_call` announcement with arguments, kind, status | done | M0 | Kind inferred from tool name; status `pending`. |
| Tool-call status transitions (in progress, completed, failed) | partial | M1 | Event type exists; the agent does not emit transitions. |
| `tool_gate` decision event | partial | M1 | Carries the decision string only; no layer, rule, or reason. |
| `tool_result` with ok/is_error, output, truncated preview | done | M0 | Preview capped at 512 chars with ellipsis. |
| `usage` event with input/output/cached tokens | partial | M1 | Reasoning tokens and non-sum totals are dropped on the wire. |
| `notice` events | partial | M1 | Continuation notices emit; hook and gate warnings go to stderr instead. |
| `plan` event with entries and statuses | partial | M1 | Event type exists; the `update_todos` tool does not emit it. |
| Unknown event types preserved verbatim (forward compatibility) | done | M0 | Unknown fields on known events ignored. |
| Replay origin and re-emitting a stored log | partial | M2 | Envelope supports `origin: replay`; no replay surface. |

## Permissions: modes, rules, blocklist, grants, records

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Five modes: read-only, ask, accept-edits, full-access, plan | done | M0 | Ask is the default. |
| Read-only mode: reads/searches free, writes denied | done | M0 | Unknown tools fail closed. |
| Read-only shell allowlist (inspecting commands, read-only git) | done | M0 | Redirection, substitution, assignments, `%VAR%` refused. |
| Accept-edits workspace boundary | done | M0 | Git root containing cwd; outside edits, `.git/`, `.env*` still ask. |
| Plan mode | partial | M2 | Read-only gate behavior plus a planning instruction; no plan presentation/approval flow. |
| Pattern rules `tool(pattern)` on the main argument | done | M0 | Glob with `*`, `?`, character classes. |
| Plain tool rules with specificity ordering | done | M0 | Exact name beats glob beats `*`, regardless of config order. |
| Precedence: pattern rules beat plain rules; deny > ask > allow | done | M0 | Among matching pattern rules. |
| Shell rules evaluated per segment | done | M0 | Allow requires every segment to match and no substitution. |
| Hard blocklist for catastrophic shell commands | done | M0 | Recursive root/home/system delete, format/mkfs/dd-to-device, fork bombs; applies in every mode, unwraps nested shell wrappers. Best-effort patterns, not a sandbox. |
| Session grants by group (file edits, bash, web) | done | M0 | "Always" answer at the prompt; persisted and restored on resume. |
| Approver prompt: once / always / refuse | done | M0 | Shows tool and arguments. |
| No-approver behavior (print mode) | done | M0 | Ask becomes a deny that explains how to allow it. |
| Decision records | partial | M1 | Gate records every decision in memory with layer, rule, mode, sanitized subject, and an argument hash; JSONL append API exists, but the binary does not persist records or expose an audit view. |
| Adding a rule from the approval prompt | missing | M3 | Grants cover the session; durable rules are config-only. |
| Layered permission config (user + project merge) | partial | M2 | One config file wins outright; no merging. |

## Sessions: storage, list, resume, export/import, lease

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| SQLite session store with append-only event log | done | M0 | Under the agent directory. |
| Message history persisted and restored on resume | done | M0 | System prompt refreshed each run. |
| Session list with title, cwd, model, timestamps, counts, turn state | done | M0 | Title from explicit name or first prompt. |
| Resume by exact id or unique prefix | done | M0 | Unknown id starts a fresh session under that id, with a warning. |
| Continue latest session in directory | done | M0 | |
| Lease: one driver process per session | done | M0 | Heartbeat every 20s; stale after 60s and reclaimable. |
| Interrupted-turn detection | done | M0 | Crash leaves `running`; next open flips to `interrupted` once unleased; resume warns, never auto-retries. |
| Resume restores model and permission grants | done | M0 | Flag/profile model still wins. |
| Export session to JSONL, import as a new session | partial | M1 | Library only; versioned header, grants and lease never exported. |
| Export Markdown transcript | partial | M1 | Library only; tool payloads clipped to 20 lines. |
| Rename session | partial | M1 | Library only. |
| Delete/archive session | missing | M1 | |
| Fork/branch/clone a session | missing | M4 | No entry-tree branching. |
| Full-text search over sessions | missing | M3 | |
| Transcript replay/view command | missing | M2 | Events are stored; nothing renders them back. |

## Config, context files, skills, hooks

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| TOML config with project-over-user locations | done | M0 | `<cwd>/aivora.toml`, `<cwd>/.aivora/config.toml`, agent-dir config; first found wins. Deliberate divergence. |
| Provider profiles with per-profile model and key env var | done | M0 | Empty key env var means a keyless local endpoint. |
| API key indirection (key never in config) | done | M0 | Config names the env var; flags/env supply the key. |
| `max_rounds` optional tool-round cap in config | done | M0 | Omitted = no cap, as loop runs. A set cap keeps one final tool-less call. |
| Context files: `AGENTS.md`, `CLAUDE.md`, `CLAUDE.local.md` | done | M0 | Agent dir first, then ancestors root-to-cwd; path/content dedupe. |
| `SYSTEM.md` replace and `APPEND_SYSTEM.md` append channels | done | M0 | Project and agent-dir variants. |
| Skills discovery (`SKILL.md` frontmatter index in prompt) | done | M0 | Global and project roots; closer root wins name clashes; `disable-model-invocation` honored. |
| Skill body loading | partial | M2 | Model reads the file with the read tool; no native invocation or arguments. |
| User-invoked skills as slash commands | missing | M2 | Disabled-for-model skills have no invocation surface yet. |
| JSON hooks on tool call and tool result | partial | M1 | Command or fixed-decision actions, tool glob match, timeout, exit-2 block; but tool-call hooks only fire for ask-tier calls. |
| Hook context injection | partial | M1 | `appendContext` queues into the next user turn, not mid-turn; steering carries what the user types, not what a hook appends. |
| Hook lifecycle events (session start/end, prompt submit, stop, compaction) | missing | M2 | Only tool call/result exist. |
| Hook matchers beyond tool name (arguments, paths) | missing | M2 | |
| Config scope merging and environment block | partial | M2 | Single winning file; no env injection from config. |
| Environment overrides for model/mode | partial | M1 | Base URL and key have env vars; model and mode do not. |

## Tools and truncation

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| `read_file` text files | done | M0 | Binary and non-UTF-8 files refused with guidance. |
| `read_file` line offset/limit ranges | missing | M1 | Whole file within budget, and `read_file` itself takes no range; `read_lines` is the narrowing path now, with `search_text`. |
| `write_file` whole file, creating parent folders | done | M0 | Reports created vs overwrote and byte count. |
| `edit_file` exact unique-match replacement | done | M0 | Ambiguous matches refused; whitespace-normalized fallback. |
| Multi-edit / patch tool | missing | M2 | One replacement per call. |
| `shell` execution, in process where it can be | done | M0 | A line the in-process runner can reproduce is answered without spawning anything; an external program, an unsupported construct or an unmodelled flag is handed to the real shell (cmd on Windows, sh elsewhere), behind the same gate and blocklist. Merged stdout+stderr, exit code, cwd, timeout default 120s max 600s: a timeout leaves the command running as a job instead of killing it. |
| Shell output spill to a temp file when truncated | done | M0 | Tail kept in context; retained output path named. |
| API-key environment variables scrubbed from shell commands | done | M0 | `*_API_KEY` removed from the child environment, and filtered from the environment the in-process runner reads on the path that spawns nothing. |
| Background/long-running shell tasks with poll and kill | done | M3 | A command that runs past its `timeoutMs` is no longer killed: it keeps running as a job, in its own process group, and `shell` answers with the output so far and the job id. `job_output` reads what it has written (with `sinceByte` to read on), `job_list` shows live and finished jobs, and `job_stop` ends one and waits until the group is gone. A job's output is capped at 64 KiB of tail in memory and one result stays inside the shared budget; cancelling the turn, or the run ending, stops every job it started. A line the in-process runner answers itself has no child process, so its timeout still fails with the same error. |
| `search_text` regex search with output modes | done | M0 | Content/files/count, glob filter, ignore-case, hidden opt-in; 500-result and 2,000-char line caps. |
| `find_files` path matching | done | M0 | Bare pattern matches basename at any depth. |
| `list_dir` directory listing | done | M0 | Directories first, file sizes shown. |
| `update_todos` plan tool | partial | M1 | Echoes the plan as text; not persisted, no plan event, no UI. |
| Shared output budget 16 KiB / 2,000 lines | done | M0 | Head kept for reads/search, tail for shell; truncation announced with a narrowing hint. |
| Hidden-file and `.gitignore` aware walking | partial | M2 | Deliberate subset of gitignore rules; a negation cannot resurrect a file under an excluded directory. |
| Argument validation before the gate | done | M0 | Malformed calls bounce to the model; user is never asked. |
| Diff rendering for edits | partial | M3 | Text report of replaced lines; no rendered diff view. |
| Image/PDF/binary file reading | missing | M3 | |
| Notebook editing | missing | M5+ | |
| Parallel tool execution | done | M3 | Read-only calls in one message run together after a sequential preflight; a batch holding any effectful call stays sequential, and results are always reported in call order. |
| Steering queue while a turn runs | done | M3 | A message typed mid-turn is folded into the running turn at its next round, `QueueMode::OneAtATime` (default) or `All`, through `AgentBackend::steer`; a session with no turn is refused with `Idle` rather than queued silently. Leftovers are dropped when the turn ends. |
| Follow-up queue (the next turn, not this one) | done | M3 | `ClientCommand::FollowUp` and `AgentBackend::follow_up` push onto the agent's follow-up queue; each queued message becomes its own turn after the running one ends, with its own `turn_started`. A cancelled, failed or budget-ended turn drops the queue and says so. |
| Pre-rename tool names still resolve as aliases | done | M1 | `read`, `write`, `edit`, `bash`, `grep`, `glob`, `ls` and `todo` are accepted for `read_file`, `write_file`, `edit_file`, `shell`, `search_text`, `find_files`, `list_dir` and `update_todos`. An alias reaches the same tool, and the gate decides it as the advertised name, so a stored session or an old transcript replays unchanged. An alias is never advertised, and the six readers were never released under another name, so they have none. |
| `read_lines` a file by line range, several ranges in one call | done | M1 | Prints `==> path:118-200 (of 300) <==` then `118: text`. An omitted `end` runs to the end of the file, an end past EOF is clamped, a start past EOF prints `(of 300, past EOF)` and no body, and one blank line separates consecutive chunks. The middle of a large file is read without a shell command or a throwaway script. |
| `read_start` / `read_end` a file's first or last lines | done | M1 | `lines` defaults to 10 and `0` is allowed; plain text, no line numbers. |
| `read_numbered` numbers every line for picking a range | done | M1 | `{:>6}	` before each line, so the numbers `read_lines` takes are read off the file instead of guessed. |
| `count_file` lines, words, bytes and characters | done | M1 | One line: `path: N lines, N words, N bytes, N chars`. Characters are Unicode scalars, so Vietnamese text has fewer chars than bytes, which is what shows the model a file's size. |
| `list_symbols` a file's definitions without reading all of it | done | M1 | `path:LINE: source line` with the source indentation kept; per-extension rules for Rust, Python, JS/TS, Go, C/C++, Lua and a column-0 fallback; `maxLines` defaults to 200 (`0` = all), a cut keeps the head and says `... [truncated at N lines — pass maxLines 0 for all]`, and a file with nothing to list answers `no declarations found in <path>`. |
| `file_info` a path's facts | done | M1 | One path's kind (file or directory), size and timestamps. It only reads: nothing about the path is changed. |
| `compare_files` two text files | done | M1 | Prints the lines that differ, keeping a few unchanged lines around each difference so the change has context. Neither file is written. |
| `sort_lines` a file's lines | done | M1 | Sorted, with reversed, de-duplicated, numeric and case-insensitive options, or `check` to report whether the file is already in order; the sorted text is printed, never written back. |
| `unique_lines` repeated lines | done | M1 | Repeats collapsed, optionally counted, case-insensitive, or only the repeated ones kept. Nothing is written back. |
| `select_columns` chosen fields | done | M1 | Prints only the chosen fields of every line, split on a delimiter or on white-space runs. |
| `translate_chars` characters mapped | done | M1 | Maps the characters in `from` to those in `to` on every line, or deletes them; the file keeps its own characters. |
| `query_json` one filter over a JSON document | done | M1 | Prints what one filter expression selects, the way a jq-style filter prints it. The supported subset is documented and anything outside it is refused with an error naming the construct, never answered by guesswork. |
| `process_fields` a field program over records | done | M1 | One `pattern { action }` program over the fields of every line, with `$0`…`$NF`, `NF`, `NR` and `BEGIN`/`END`. The subset is documented and a construct outside it is refused with an error naming it. |
| `convert_encoding` read in one encoding, print in another | done | M1 | A Latin-1 or UTF-16 file can be read as UTF-8: utf-8, utf-16le, utf-16be and latin1 both ways. The file keeps its own encoding. |
| `path_file_name` the last part of a path | done | M1 | A shell's basename, without touching the disk. |
| `path_dir_name` the directory a path sits in | done | M1 | A shell's dirname, without touching the disk. |
| `resolve_path` an absolute, normalised path | done | M1 | A shell's realpath, without touching the disk. |
| `dir_size` the bytes a directory tree holds | done | M1 | Adds up the bytes of a tree, hidden entries optional. |
| `find_program` where a command name would run from | done | M1 | The path a command name would resolve to; nothing is executed. |
| `hash_file` a file's digest | done | M1 | md5, sha1, sha256, sha384 or sha512; the file is never modified. |
| `make_dir` a directory | done | M1 | Creates one directory, or the chain with `parents`, reporting `mkdir: created directory 'P'` once per directory created, shallowest first, and `already exists` where `parents` meets one. Classified Write, so it runs alone and the gate decides. |
| `delete_path` a file or an empty directory | done | M1 | Reports `rm: removed 'P'`; a forced delete of a path that is not there answers nothing. An empty directory goes without `recursive`, one holding anything is refused with a sentence naming the flag. Classified Delete. |
| `copy_path` a file or tree | done | M1 | Reports `cp: 'FROM' -> 'TO'`, naming where the bytes really landed when the destination was an existing directory. An existing destination is refused unless `overwrite` is set. Classified Write. |
| `move_path` a file or tree | done | M1 | Reports `mv: renamed` when a rename did it and `mv: 'FROM' -> 'TO'` when the bytes were copied and the source removed; an existing destination needs `overwrite`. Classified Move. |
| `stamp_path` a modification time | done | M1 | Reports the `touch 'P'` line it performed, and nothing when `create` is false and the path is not there. Classified Write. |
| `write_many_files` one payload, several files | done | M1 | Writes the same content to every named file and reports that content once, however many files took it. Classified Write, one call at a time. |
| Twenty-five read-only tools: gate kind, parallel mode, bounded output | done | M1 | `read_file`, `search_text`, `find_files`, `list_dir`, the six readers and the fifteen day-3 readers are `ToolKind::Read`, so `read-only` and `plan` allow them, and `ExecutionMode::Parallel`, so one runs beside another read-only call (see Parallel tool execution, M3); output still passes the shared budget of 16 KiB / 2,000 lines with truncation announced in-band. The readers beyond those four run on the in-process core in `crates/aivora-exec` and keep their refusals: a file that is not valid UTF-8, a file that reads as binary, a missing file and bad arguments return an error to the model instead of a panic. The six write tools are the other side of that line: `make_dir`, `delete_path`, `copy_path`, `move_path`, `stamp_path` and `write_many_files` are classified Write, Delete or Move, run `ExecutionMode::Sequential`, and a `read-only` or `plan` mode refuses them before anything runs. |

## Streaming, reasoning, provider

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| SSE streaming of text deltas | done | M0 | REPL and stream-json render live; text/json print modes keep the assembled contract. |
| Reasoning/thinking deltas kept separate | done | M0 | Surfaced as thought chunks; echoed back on tool-call turns for endpoints that require it. |
| Tool-call fragment assembly | done | M0 | Interleaved calls, raw array preserved for echo-back. |
| Usage reporting including cached tokens | partial | M1 | Provider parses cached and reasoning tokens; protocol/result surfaces drop reasoning tokens. |
| Refusal handling | done | M0 | Refusal text surfaced instead of an empty reply. |
| Automatic continuation on output truncation | done | M0 | Up to 3 continuations, joined into one assistant message. |
| Header timeout | done | M0 | 120s default bound on waiting for response headers. |
| Stream idle timeout | missing | M1 | A started stream is bounded only by cancellation. |
| Retries with backoff on rate-limit/server errors | done | M1 | Transport errors and 429/500/502/503/504 are re-sent with exponential backoff and jitter, honoring `Retry-After`; 400/401/403/404/422 and header timeouts are never retried. |
| Model switching in session | done | M0 | `/model [id]` in the TUI and the REPL; persisted on the session. |
| Model listing/picker | missing | M2 | Model ids are typed, not enumerated. |
| Multimodal input (images) | missing | M3 | Text-only messages. |
| Native per-vendor provider APIs | missing | M5+ | Deliberate divergence: one OpenAI-compatible path. |
| Prompt-cache controls | missing | M5+ | Cached-token usage is reported; no cache directives sent. |

## Compaction and context management

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Manual `/compact` | done | M2 | In both the REPL and the TUI, on the same path an automatic compaction takes; it reports how many messages went, or why there was nothing to cut. |
| Automatic compaction near the context limit | done | M2 | Threshold check before each request using `profile.context_limit` (a window under 4096 is rejected) and the latest reported `usage.input_tokens` as the anchor; 16384-token reserve, ~20000 kept. |
| Recovery from a provider context-overflow error | done | M2 | A refusal that reads as too long compacts once and retries exactly once; quota, timeout and auth errors never trigger it. Bounded at 8 compactions per turn. |
| Context-usage display / token meter | done | M2 | The TUI footer measures the last request's reported usage against the profile's `context_limit` (`ctx <bar> 23k/131k`, narrowing to `ctx ▁ 18%` and `ctx ▁`). A run with no provider profile at all has no window and gets no gauge; a profile that omits `context_limit` reports the documented default of 131072, the same window compaction measures against. A click on the gauge opens `/context`, the panel that breaks the window into six parts — system prompt, tool definitions, skills, conversation, free space and the reserve — marking the auto-compact threshold the reserve puts it at, and the REPL prints the same breakdown as text. |
| Summarize-and-resume handoff | done | M2 | The summary is stored with the transcript (one message after the system prompt), so a resume continues from it and refreshes only `history[0]`. |
| Cutting never splits a tool call from its results | done | M2 | A cut lands only on a user message or a final assistant one; when no clean cut exists, older tool output is shortened in place and the pairing survives. |

## TUI, slash commands, keybindings, themes

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Full-screen TUI | done | M1 | Delivered in 0.2.0, ahead of the M3 scope it belongs to: live transcript, tool lines, usage footer, splash, approval popup. Default surface when stdout is a terminal. |
| Slash commands: help, model, lang, sessions, context, skills, mcp, plan, settings, compact, quit (and `exit`) | partial | M0 | Eleven of the twelve are answered in both surfaces; `/compact` is answered only by the TUI (`src/host.rs`), so the REPL's `/help` advertises a command `src/repl.rs` has no arm for and it falls through to the unknown-command line. One list (in `aivora-tui::commands`) drives the banner and both `/help` pages, and `every_advertised_command_has_a_handler_in_both_surfaces` compares the two surfaces' constant lists — which is why the gap survives. `/sessions`, `/context`, `/skills` and `/compact` landed in 0.3.0, `/mcp` and `/plan` in 0.3.2, `/lang` and `/settings` in 0.3.3. |
| Slash commands: clear/new, resume, export, config, permissions, cost | missing | M1 | None of these is in the registry: both surfaces answer the twelve names above and nothing else. |
| Multiline input, input history, completion | missing | M3 | Line-based stdin. |
| Keybindings (mode cycling, editor, interrupt) | partial | M3 | Ctrl+C cancels, F2 toggles mouse capture, Ctrl+E toggles tool groups, PgUp/PgDn/Ctrl+U/Ctrl+D/Shift+Arrows/Home/End scroll. No mode cycling and no external editor. |
| Themes and color schemes | missing | M3 | |
| Sessions page: folders, list, preview, search | done | M3 | `/sessions`, the footer link and `←` open a full-screen page: a folder column with each folder's own mark and count, a session list grouped under folder headers (the header pins while its group scrolls), names taken from the title or the first message, a preview with the store's facts and conversation, search, and the `s` / `.` / `c` / `g` filters with gone folders hidden by default. Mouse: click a folder to filter, click a session to preview, click again to open, wheel to scroll the preview, click a folded run of tool steps to open it, drag to copy the conversation. Keys: `a` archives into the drawer, `r` renames, `u` marks read or unread, `Space` folds a session's family (`+N`), `?` lists keys and marks. The preview names the session, says what it is doing, and prints `Branch` and `Tokens` when the store holds them. A switched-to session comes back with its stored conversation on screen, a family of sessions starts folded unless it holds the one being read, and every surface records tokens and branch. Divergence: no fork action yet, so `parent_id` is stored and drawn but nothing writes it. A replayed conversation is thinner than a live one — the store keeps messages, not a tool's verdict, a step's arguments or a turn's duration. |
| Prompt of the section pinned at the top while scrolled up | done | M3 | The user message that opens the section stays on the first row once its own text has left the screen, drawn over the page so nothing below it moves; a steering message joins it on a second row on a page of 24 rows or more, a page under 15 rows never pins, a click scrolls back to the message, and `enable_sticky_prompt = false` turns it off. |
| Markdown rendering, diff view, tool-call cards, spinner | partial | M3 | Headings, bold, inline code, fenced blocks and lists render (0.2.2), and a tool call shows the argument that matters with its result indented under it. No diff view, no bordered cards, no spinner. |
| External editor integration | missing | M4 | |
| Clipboard and image paste | missing | M4 | |

## Web tools

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Web search tool | missing | M2 | |
| Web fetch tool | missing | M2 | |
| Web permission group in the gate | partial | M2 | Classification and session grants exist; no web tools to govern yet. |

## MCP

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| MCP client over stdio | done | M2 | Delivered in 0.3.2: the manager opens the transport the config describes, runs `initialize` → `notifications/initialized` → `tools/list`, and answers `tools` and `call` afterwards (`crates/aivora-mcp/src/stdio.rs`, `protocol.rs`, `manager.rs`). The process starts the servers once the config is read and stops them on the way out (`src/mcp.rs`), and one server failing is that server's warning line — never a failed start-up. |
| MCP tools routed through the permission gate | done | M2 | Delivered in 0.3.2: a server's tools are offered as `mcp__<server>__<tool>`, a prefix no built-in name holds, and every call goes through the same gate as the built-ins — `mcp(<server>/<tool>)`, `mcp(<server>/*)`, `mcp(*)` or the mode's own answer — with no second path to a server (`crates/aivora-mcp/src/naming.rs`, the `mcp__srv__` tests in `crates/aivora-agent/src/lib.rs`, and the module doc of `src/mcp.rs`). |
| MCP over HTTP/SSE transports | done | M2 | Delivered in 0.3.2: streamable HTTP, one POST per JSON-RPC message, the answer read either as a JSON document or as an event stream; the `Mcp-Session-Id` a server opens is kept and sent with every request after it, and the bearer token is scrubbed from every error and every body a server echoed back (`crates/aivora-mcp/src/http.rs`). |
| MCP resources and prompts | missing | M4 | |
| Acting as an MCP server | missing | M5+ | |

## Sandbox

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| OS-level sandbox for shell commands | missing | M3 | The gate and blocklist are guardrails, not isolation. |
| Filesystem write confinement | missing | M3 | Beyond accept-edits asking; approved calls can write anywhere. |
| Network egress control | missing | M3 | |
| Credential scrubbing from shell environment | done | M0 | API-key variables removed; see Tools. |

## Daemon and wire protocol

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Background daemon owning sessions | missing | M4 | Each CLI process drives its session directly under a lease. |
| Socket/HTTP wire API over protocol events | missing | M4 | The versioned envelope is the intended wire shape. |
| Remote attach / multiple clients per session | missing | M4 | The lease currently forbids a second driver. |
| Embeddable library/SDK surface | partial | M4 | Crates are libraries, but with no stability promise or SDK docs. |

## Orchestration

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Subagent delegation | missing | M5 | Single agent until then. The `max_turns` cap only makes sense with subagents, so it stays an M5 item. |
| Parallel agents in isolated worktrees | missing | M5+ | |
| Agent teams / coordinator hierarchies | missing | M5+ | |
| Background tasks with completion notifications | missing | M4 | |

## Updater and distribution

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Release binaries / installer | done | M4 | Delivered in 0.3.1: a per-user Windows installer (`installer/aivora.iss`, published as `aivora-<tag>-x86_64-pc-windows-setup.exe`) with no administrator prompt and an uninstall that removes exactly its own `Path` entry, `scripts/install.ps1` for a machine with no installer to run, and `.github/workflows/release.yml` building both. `scripts/uninstall.ps1` followed in 0.3.2. |
| Self-update command | done | M4 | Delivered in 0.3.1: `aivora update` replaces the running executable, and `aivora update --check` only says whether a newer release exists. The release endpoint's latest tag is compared with the version compiled in, this platform's archive is downloaded and checked against the published digest, and only then does the `<exe>.old` rename dance swap the file — a digest that does not match touches nothing (`src/subcommand.rs`, `src/update.rs`). |
| New-version notice | done | M4 | Delivered in 0.3.3: the notice record in `src/update.rs` keeps the version it has named, so a release is named once per version, and the notice is drawn as a box in the banner column beside the `AIVORA CODE` cluster — under it on a narrow page, not at all narrower than that (`crates/aivora-tui/src/banner.rs`). The check itself, run beside the start rather than in front of it, arrived in 0.3.1. |

## Telemetry and usage

| Behavior | Status | Closes | Notes |
|---|---|---|---|
| Per-workspace event telemetry in SQLite | done | M0 | A per-workspace state directory, `<aivora_home>/workspaces/<key>/events.sqlite`, where `<key>` is the workspace's directory name plus a hash of its full path so two checkouts of one name do not share a database. Nothing a run produces is written inside the workspace, so `git status` stays clean. A database an older build left at `.aivora/events.sqlite` is adopted once — copied, checked to hold at least as many events as the original, and only then removed — and the `.gitignore` guard holding `*` stays on that old location for the fallback. Deliberate divergence. |
| Queryable projections (kind, tool, token columns) | done | M0 | Plain SQL over the events table. |
| Per-session usage summary | partial | M1 | Library query exists; no CLI surface. |
| Usage/cost command and in-session display | missing | M1 | |
| Cost estimation with a pricing table | missing | M2 | Token counts only. |
| Audit-log export | missing | M1 | Tied to decision-record persistence. |
| Remote telemetry / crash reporting | missing | M5+ | Deliberate divergence: local only. |

## Deliberate divergences

These are choices, not gaps. They stay even at full parity, and the
rows above that they affect are marked accordingly.

- **Windows-first.** Windows behavior wins ties: `cmd` shell dialect
  is a first-class citizen in the gate's command inspection, paths and
  config locations are documented Windows-first, and the primary build
  target is Windows. Other platforms build and run, second.
- **TOML config.** Configuration is TOML (`aivora.toml` /
  `config.toml`) with named provider profiles, rather than JSON
  settings files. Hooks remain JSON files.
- **Single OpenAI-compatible provider.** One provider path for every
  endpoint; per-vendor native APIs are out of scope. Anything that
  speaks the OpenAI-compatible shape — hosted APIs, routers, local
  servers — plugs in through a profile.
- **`--yes` flag.** A single explicit flag approves ask-tier calls in
  print mode (and implies full-access when no mode is configured),
  instead of requiring a mode change to run unattended.
- **Local telemetry.** Events are recorded in the workspace's own state
  directory, `<aivora_home>/workspaces/<key>/events.sqlite`, and nowhere
  else: no remote collection, no account. Nothing a run produces is
  written inside the project, and the one directory that can still be
  inside a repository — the old in-project location a failed move falls
  back to — keeps the `.gitignore` guard holding `*`.
- **`max_rounds` cap.** A user turn has no round cap by default: it
  runs as long as the model keeps calling tools, which is the shape the
  reference turn loop uses (`while has_more_tool_calls ||
  !pending_messages.is_empty()`, with no per-turn counter). Setting
  `max_rounds` in config opts into a bound: that many tool rounds,
  then one final tool-less call so the model summarizes instead of
  being cut off mid-task. A written `0` is rejected at load — omit the
  key for no cap.
- **Read-only file readers.** The line tools (`read_lines`,
  `read_start`, `read_end`, `read_numbered`, `count_file`,
  `list_symbols`) never write: each opens a file, reads it and returns
  text, and no code path in them writes one. A file is treated as binary
  when a NUL byte appears in its first 8 KiB — a heuristic, on purpose: a
  NUL past that window passes through, and input that is not valid UTF-8 is
  refused rather than decoded.
