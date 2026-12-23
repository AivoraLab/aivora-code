# Aivora Code — AGENTS.md

## What this is
Rust coding agent, from scratch. Crate split:
provider / protocol / agent / tools / gate / runtime / telemetry / config /
backend / tui.

## Working rules
- Small diffs. One crate at a time. Dependency direction in BUILD-PLAN.md.
- M0 first: compile on Windows, read/edit a real file via DeepSeek.
- `cargo check` before `cargo run`. `cargo run` must do a real task.
- Every tool call passes aivora-gate. No second path.
- Tool calls of one message: preflight (gate, approval, audit, grant) is
  always sequential and in call order; only read-only calls may execute in
  parallel, and results are reported in call order.
- A user turn runs until the model answers without tool calls — no cap by
  default, the same shape as soketlabs/loop. `max_rounds` in config is an
  optional cap: set it and that many tool rounds run, then one final call
  without tools; omit it and the turn is unbounded.
- Provider is OpenAI-compatible only. Base URL/key from env or config,
  never hardcoded, never committed.
- Never commit `.aivora/` telemetry.
