# Contributing to Aivora Code

Thanks for helping build Aivora Code. This guide covers the local
setup, the checks every change must pass, and the commit and pull
request conventions used in this repository.

## Development setup

You need a stable Rust toolchain via [rustup](https://rustup.rs),
including the `rustfmt` and `clippy` components:

```bash
rustup default stable
rustup component add rustfmt clippy
```

On Windows, also install the **Visual Studio Build Tools** with the
"C++ build tools" workload (MSVC compiler and Windows SDK). The
bundled SQLite used for session storage and telemetry is compiled
from C, so a C compiler must be present:

```powershell
winget install Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools
rustup default stable
rustup component add rustfmt clippy
```

Then clone the repository and build from its root:

```bash
cargo build
cargo run -- --help
```

The workspace is a set of small library crates plus the `aivora`
binary. Keep diffs small and, where possible, scoped to one crate at
a time, preserving the dependency direction described in the README.

## Checks (mirroring CI)

CI runs the same four commands on Windows and Ubuntu. Run them
locally before opening a pull request:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo check --all-targets
cargo test
```

All four must pass. A change is not ready while any of them fails on
either platform.

## Tests

`cargo test` runs two layers, and a terminal UI needs both:

- **Rendering tests** in `crates/aivora-tui` draw into a `TestBackend`
  and read the frame back, cell by cell. Fast and deterministic.
- **Surface tests** in `tests/tui_pty.rs` drive the real `aivora`
  binary in a Windows pseudo terminal: handshake, resize, exit. Slower,
  and every wait is bounded.

[docs/testing.md](docs/testing.md) covers what each layer can see, the
`insta` snapshot workflow, the Windows ConPTY rules that decide what
may be asserted, and what to do when the machine has no MSVC linker.
Read it before adding or changing a TUI test.

A behavior change needs a test that fails without it. Do not accept a
changed snapshot to make a red test green — read the diff first.

## Code style

- Format with `cargo fmt`; the formatted output is the style. Do not
  hand-format around it or add formatting-only churn to unrelated
  lines.
- Clippy runs with `-D warnings`: fix warnings instead of silencing
  them. An `#[allow(...)]` needs a comment explaining why the lint
  does not apply.
- Prefer small, explicit code over clever abstractions. Match the
  naming and error-handling style of the crate you are touching.
- Every tool call passes through the permission gate. Do not add a
  second path around it.
- Never commit API keys, other secrets, or `.aivora/` telemetry.

## Commit messages

Commits follow [Conventional Commits](https://www.conventionalcommits.org):

```
<type>(<scope>): <subject>

<body>

<footer>
```

- **Type** is one of: `feat`, `fix`, `docs`, `refactor`, `test`,
  `chore`, `ci`, `perf`.
- **Scope** is the crate name the change belongs to, without the
  `aivora-` prefix where one exists — for example
  `feat(gate): add pattern rules`. Omit the scope only for changes
  that genuinely span the whole workspace.
- **Subject** is imperative mood ("add", not "added" or "adds"),
  lowercase after the colon, no trailing period, and at most 72
  characters including the type and scope.
- **Body** explains *why* the change is needed and any trade-offs or
  behavior differences a reviewer should know about. The diff already
  shows what changed; the body should not just restate it. Wrap body
  lines at about 72 characters.
- **Breaking changes** are marked with a `!` after the type/scope
  (for example `feat(protocol)!: rename event envelope field`) and
  explained in a `BREAKING CHANGE:` footer describing what breaks and
  how callers should migrate.

Examples:

```
feat(gate): add pattern rules

Rules could only match whole tool names, so allowing a single safe
shell command meant allowing every shell command. Pattern rules let
a rule match the call's main argument, e.g. bash(git status*).
```

```
fix(runtime): keep session lease after resume

The lease row was released when a resumed session loaded its
history, so a second process could drive the same session.
```

```
docs: document print-mode exit codes
```

## Branches and pull requests

- Branch from the latest `main` with a short, descriptive name, for
  example `feat/gate-pattern-rules` or `fix/runtime-session-lease`.
- Keep each pull request to one logical change. Split unrelated
  cleanups into their own pull requests.
- CI must be green on both Windows and Ubuntu before merge. If a
  change behaves differently per platform (paths, shells, line
  endings), say so in the pull request and cover both cases.
- Behavior changes require tests. A bug fix should include a test
  that fails without the fix; a feature should include tests for the
  new behavior, including its failure modes.
- Implementation and tests are reviewed separately: tests should pin
  down the intended behavior on their own terms, not merely mirror
  the implementation, so a reviewer can judge each against the
  requirement rather than against the other.
- Update the docs (README, and `PARITY.md` where behavior parity is
  tracked) in the same pull request when behavior, flags, or output
  formats change.
- Fill in the pull request template: a summary of what and why, a
  test plan with the commands you ran, and any risks or follow-ups.

## License

Unless you explicitly state otherwise, any contribution you
intentionally submit for inclusion in this project is licensed
under the Apache License, Version 2.0, without any additional
terms or conditions. See `LICENSE`.
