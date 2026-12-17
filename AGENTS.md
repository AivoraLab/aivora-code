# Aivora Code — AGENTS.md

## What this is
Rust coding agent, from scratch. Crate split:
provider / protocol / agent / tools / gate / runtime / telemetry.

## Working rules
- Small diffs. One crate at a time. Dependency direction in BUILD-PLAN.md.
- M0 first: compile on Windows, read/edit a real file via DeepSeek.
- `cargo check` before `cargo run`. `cargo run` must do a real task.
- Every tool call passes aivora-gate. No second path.
- Max 3 tool rounds per user turn (configurable, default 3).
- Provider is OpenAI-compatible only. Base URL/key from env or config,
  never hardcoded, never committed.
- Never commit `.aivora/` telemetry.
- parked/ is the old Rune/server direction: do not build or mix it in.
