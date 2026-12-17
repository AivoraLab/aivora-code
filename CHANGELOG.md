# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-17

First release.

### Added

- Interactive terminal REPL and scriptable print mode (`--print`) with
  `text`, `json`, and `stream-json` output formats and stable exit
  codes (0 completed, 1 failed, 2 usage error, 130 cancelled).
- OpenAI-compatible provider path with SSE streaming: text and
  reasoning deltas stream separately, tool-call fragments are assembled
  as they arrive, and replies cut off by the output limit continue
  automatically.
- Eight tools: `read`, `write`, `edit`, `bash`, `grep`, `glob`, `ls`,
  and `todo`, with a shared output budget (50 KB / 2,000 lines) and
  truncation announced in-band.
- A single permission gate in front of every tool call: five modes
  (`read-only`, `ask`, `accept-edits`, `full-access`, `plan`),
  pattern rules, session grants, decision records, and a hard
  blocklist for catastrophic shell commands.
- Durable SQLite sessions with an append-only event log: resume by id
  or unique prefix, continue the most recent session, list sessions,
  and a lease that keeps two processes off the same session.
- Project context files (`AGENTS.md`, `CLAUDE.md`, `CLAUDE.local.md`),
  `SYSTEM.md` / `APPEND_SYSTEM.md` prompt control, skill discovery
  from `SKILL.md` packs, and JSON hooks around tool calls.
- TOML configuration with named provider profiles; API keys stay in
  environment variables.
- Project-local telemetry in `.aivora/events.sqlite`, queryable with
  plain SQL. Nothing is sent anywhere else.
- Windows-first build; CI runs format, clippy, check, and tests on
  Windows and Ubuntu for every push.

[Unreleased]: https://github.com/AivoraLab/aivora-code/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/AivoraLab/aivora-code/releases/tag/v0.1.0
