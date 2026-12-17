# Rune embedding (M2, do not do in M0)

Source: opencode-rune README "Embedding session-view in another Rune app" + research report 2026-11-28.

## 1. Pin a rev first, in a fresh clone
- Clone anomalyco/opencode-rune and anomalyco/rune, read `rust-toolchain.toml` + root `Cargo.toml` there.
- Pin ONLY revs on Rune's `dev` branch. Keep every rune dep + `[patch.crates-io]` (winit, parley_engine, wgpu-hal, accesskit_windows, accesskit_macos) on the SAME rev.
- Record the rev in this file before writing any embedder code. Do not float on `dev`.

## 2. Add git deps (rev must match your rune pin)
```toml
opencode-kit = { git = "https://github.com/anomalyco/opencode-rune", rev = "<rev>" }
session-view = { git = "https://github.com/anomalyco/opencode-rune", rev = "<rev>" }
```

## 3. Drive it per frame
- Hold `session_view::ViewState` on app state, call `view.setup(waker, headless)` in setup.
- Implement `session_view::TimelineHost` via `session_view::delegate_view_state!`.
- Each frame: `session_view::poll(s, now, tx)`.
- Render: `session_view::read_only(s, p, id, transcript)` or `session_view::timeline_area(s, p, id, transcript, pills, header)` + `session_view::overlays(s, p, cx)`.
- Build the `transcript` from `aivora-ui::Transcript` (this crate), not from opencode-kit directly in M2 read-only mode.

## 4. Verify headless first
```powershell
cargo run -p session-view --example read_only
```
Then your own host rendering your Transcript, checked with `--snap` + `--tree`. Live composer wiring (send/abort from UI to aivora-server SSE) is the M2 design spike, not traced in research.

## 5. What NOT to build in M2
Full apps/desktop fork, CEF browser-engine, Office previews, voice dictation, updater. Those are M3 or deferred.
