## Summary

<!-- What does this change do, and why? Link any related issue. -->

## Test plan

<!-- Commands run and their results, plus any manual checks. -->

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo check --all-targets`
- [ ] `cargo test`
- [ ] New or updated tests cover the behavior change (or no behavior changed)

## Risk

<!-- What could break, who is affected, and how would we notice or roll back? -->

- [ ] Windows behavior considered (paths, shells, line endings) alongside Ubuntu
- [ ] Docs updated if behavior, flags, or output formats changed
- [ ] `PARITY.md` updated if tracked behavior parity changed
- [ ] No secrets, API keys, or `.aivora/` telemetry included
