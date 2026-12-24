# Testing

Two layers, because a terminal UI has two failure modes that need
different tools. The rendering layer can be read back from memory and
is fast and deterministic; the surface — handshake, alternate screen,
resize, exit — only exists on a real console and has to be driven
through a pseudo terminal.

Read this before adding or changing a TUI test, and before touching
`tests/tui_pty.rs`.

| Layer | Lives in | Command | Sees | Cost |
|---|---|---|---|---|
| Rendering | `crates/aivora-tui` (`#[cfg(test)] mod stream_blocks`) | `cargo test -p aivora-tui` | the frame a `TestBackend` drew, cell by cell | milliseconds |
| Surface | `tests/tui_pty.rs` (root crate) | `cargo test --test tui_pty` | the grid a real ConPTY rendered from the running binary | seconds |

Both run under plain `cargo test`, which is what CI runs. Neither
layer calls a model, and no test in this repository needs an API key:
the only HTTP any suite makes goes to a stub server the test itself
starts on `127.0.0.1` (see `crates/aivora-provider/tests/provider.rs`).

## Layer 1 — rendering tests

The module builds an `App` by hand, draws it into a
`ratatui::backend::TestBackend`, and reads the frame back. Assertions
therefore judge the pixels, not the model that produced them.

Helpers, all inside that module:

| Helper | Gives you |
|---|---|
| `app()` | an empty `App` with every field at its default |
| `drawn(&mut app, w, h)` | the frame as `Vec<String>`, trailing spaces trimmed |
| `screen(&terminal)` | the same rows from a terminal you kept |
| `frame(&mut app, w, h)` | the `Terminal`, so styles can be read |
| `cell_at(&terminal, x, y)` | `(symbol, fg, bg, modifier)` of one cell |
| `find(&rows, needle)` | `(x, y)` of a needle, **column in chars, not bytes** |
| `text(&app, width)` | the transcript's lines, before drawing |
| `styled_rows(&app, width)` | the transcript's spans with their styles |

`text()` and `styled_rows()` inspect the model; `drawn()`, `screen()`
and `cell_at()` inspect what reached the buffer. Prefer the second
group when the question is "does a reader see this", and the first
when the question is "did the parser do the right thing".

### What the frame tests pin

| Test | Pins |
|---|---|
| `an_activity_group_reads_as_one_line_then_opens_under_a_bar` | a folded turn is one summary line carrying the count and the duration; opened, its children hang from a bar and the closing `└` sits on the last row that has text, never on a blank one |
| `a_long_thought_is_never_cut` | a 30-line reasoning block opens on its tail, its top stays reachable by scrolling, and no line is elided with `…` |
| `markdown_markers_never_reach_the_page` | bold, inline code and the three list forms lose their markers on a real frame, including across a wrap; `- `, `* ` and `+ ` become `•`, `1. ` keeps its number |
| `inline_code_is_cyan_and_never_highlighted` | inline code is `CYAN` on `Color::Reset`, read cell by cell; a code run inside bold keeps `Modifier::BOLD` |
| `a_finished_turn_stays_closed_until_it_is_clicked` | a finished turn is one line; one click on the summary opens the turn, and its items stay folded |
| `a_fenced_block_is_a_frame_with_nothing_painted_behind_it` | the fence draws `┌` / `│` / `└` across the width and no cell behind the code carries a background |
| `a_heading_is_bold_and_never_underlined` | a heading takes the accent colour and `BOLD`, with no underline, and keeps a row of air either side |
| `a_heading_parses_its_inline_markdown` | a code span inside a heading is parsed, so no backtick reaches the page |
| `a_gfm_table_keeps_its_frame_and_its_columns` | a table draws `┌` / `┬` / `┼` / `└` with every row's rails in the same columns, wrapped cells inside their own column, no raw `|`, no background, a bold header and cyan inline code |
| `the_prompt_pins_only_while_the_reader_is_scrolled_up` | scrolled up, the prompt that opens the section sits on the first row; at the tail nothing is pinned |
| `the_pin_follows_the_section_under_the_top_edge` | the pin changes to the prompt of the section at the top edge, and never names a prompt still on screen |
| `the_next_prompt_pushes_the_pin_out_of_the_way` | one row above the next prompt only the pin's rule is left, and on that row the prompt itself speaks |
| `a_short_page_never_pins` | a page of 13 rows keeps every row for the transcript |
| `a_long_prompt_is_one_row_and_says_it_was_cut` | the pin is one row ending in `…`, no character is torn in half, and the rule closes the pin off from the answer |
| `a_click_on_the_pin_scrolls_back_to_its_prompt` | a click scrolls to the prompt's own first row, where the pin is gone and the message is whole |
| `a_steered_message_is_marked_as_one` | a prompt steered into a running turn draws `↳` where a question draws `>` |
| `the_footer_leads_with_sessions_and_measures_the_window` | the footer opens with `← sessions`, carries the path and the branch, and closes with `ctx 23k/131k`; the session id and the token total are gone |
| `an_unknown_window_paints_no_gauge` | no `context_limit` in the profile means no gauge at all |
| `the_panel_draws_the_title_the_mark_and_the_six_parts` | `/context` draws the title's share, the `▼` the reserve puts on the bar, all six parts and `Esc close` |
| `an_unknown_window_panels_without_a_bar` | with no window the panel keeps the token counts it knows and draws neither a bar nor a mark |
| `the_panel_closes_on_esc_and_claims_no_key_before_it_opens` | `Esc` closes the panel, and no key is claimed while it is down |
| `a_click_on_the_gauge_asks_for_the_panel` | a click on the footer's `ctx` gauge asks for `/context` the way typing it does, and a click on the path beside it asks for nothing |
| `an_unknown_window_arms_no_gauge_link` | no window, no gauge, no link — a click where a gauge would have been opens nothing |
| `the_composer_names_the_model_and_the_mode` | the model and the approval mode sit on the composer's top rule |
| `the_composer_draws_two_rules_and_no_sides` | the composer is two thin rules with the text in the first column, and no box around it |
| `the_panel_docks_across_the_row_above_the_footer` | `/context` takes the composer's row at the full width of the terminal, and the composer stands down while it does |
| `the_status_row_sums_up_what_the_run_is_holding` | the status row carries `todos x/y` and the running job count on the right, and nothing when there is none |
| `the_plan_bar_counts_the_steps_and_names_the_one_in_hand` | the list the agent wrote is one row, `≡ 1/3 · <the step in hand>`, above the running line, and its target is only the cells its words were drawn on |
| `a_run_with_no_plan_spends_no_row_at_all` | a session with no list, and one whose list was emptied, draws the frame this tier drew before the bar existed, row for row |
| `a_press_on_the_bar_opens_the_checklist_and_a_second_folds_it` | the press prints the steps under the bar, the second press gives the rows back, and the frame returns to what it was |
| `the_control_key_opens_what_the_press_opens` | `Ctrl+T` makes the same trip as the press, and does nothing at all when the run holds no list |
| `the_three_states_of_the_checklist_read_apart_at_the_cell` | a done step ticks green, the step in hand carries the accent, and a waiting one is the quiet grey of what has not happened |
| `the_plan_sits_above_the_running_line_the_queue_and_the_chip` | the plan keeps the tier's first rows and the running line, the queue and the way back keep the order they had |
| `the_plan_bar_survives_a_narrow_terminal` | at 80, 40, 20, 12, 8 and 4 columns, no row leaves the frame and the target never points outside it |
| `the_sessions_page_opens_and_closes_over_the_conversation` | `/sessions` puts the page up and `Esc` takes it down with the conversation untouched |
| `a_turn_keeps_arriving_while_the_page_is_open` | a reply and a note written while the page is up are in the transcript once it closes |
| `the_page_takes_the_keys_it_is_open_for` | a `/` and a letter on the page are a search, and the composer never sees them |
| `opening_the_current_session_closes_the_page` | `Enter` on the row the reader came from closes the page instead of asking for a switch |
| `a_click_on_a_folder_filters_the_list` | a click on a folder row cuts the middle column to it, and `All` brings the list back |
| `a_second_click_on_the_selected_session_opens_it` | the first click selects, the second opens, and the current session's own row closes the page |
| `the_wheel_scrolls_what_is_under_it` | over the preview the wheel scrolls the conversation; over the list it moves the selection |
| `a_click_on_the_folded_steps_opens_and_folds_them` | clicking the summary row of a run of tool steps in the preview opens it, and clicking again folds it |
| `a_drag_over_the_conversation_copies_it` | a drag over the preview ends in a copy or says why not, and a drag over a column that is not the conversation selects nothing |
| `the_copied_text_matches_the_rows_the_frame_draws` | what a drag copies is what the frame shows, folded rows and indents included |
| `a_run_of_tool_steps_folds_and_the_click_opens_it` | three steps are one summary row, the click opens it, and a row that is not a fold does nothing |
| `a_call_and_its_result_count_as_one_step` | a step and its answer count once, so the summary does not double the work |
| `every_row_is_named_from_its_own_first_message` | 45 titleless sessions: none is blank, none is named by its id, and the store names them on the way in |
| `a_row_carries_the_read_archive_branch_token_and_parent_bits` | a row shows what the store holds, and a session that never reported tokens stays `None` rather than `0` |
| `the_page_archive_rename_and_read_reach_the_store_and_come_back_as_rows` | `a`, `r` and `u` write through and the list reflects it |
| `a_finished_turn_stores_its_tokens_and_the_branch_it_ran_on` | a turn's usage is summed into the session, and a detached head writes no branch |
| `a_child_is_drawn_under_its_parent_behind_a_branch_mark` | a session that names a parent is drawn `├` or `└` under it, and a name that points nowhere is not invented |
| `a_folded_group_says_how_many_rows_it_is_holding` | `Space` folds a family and the parent row says `+N` |
| `the_help_screen_lists_every_working_key_and_every_mark` | `?` lists the keys that work and the six marks, in their tones |
| `the_rename_field_takes_the_search_line_while_it_is_open` | `r` opens the field where the search line sits, with a caret |
| `an_unread_row_is_a_filled_circle_and_a_waiting_one_names_itself` | `●` for an unread session, `◎` for the one waiting on the reader |
| `the_preview_prints_the_stored_branch_and_token_pair` | `Branch` and `Tokens` appear when the store has them, and stay away when it does not |
| `a_renamed_tool_shows_the_same_argument_under_either_name` | `shell`/`bash` show the command and `search_text`/`grep`, `find_files`/`glob` show the pattern |
| `the_read_tools_show_the_path_they_were_given` | every read tool, new name and old, shows the path it was given |

The Sessions page has two more layers of its own. Its model
(`crates/aivora-tui/src/sessions.rs`) owns the folders, the search, the
selection and the preview contract with eleven tests that need no terminal; its
frame (`sessions_view.rs`) is read back from a `TestBackend` at 120, 80, 79, 60,
100, 99, 80, 79, 40 and 1 columns, with the degenerate frames that used to
panic. The binary's half — the store query, the preview flattening, the row
states, the date stamp and the clipping — is tested in `src/main.rs`'s
`mod tests`; the switch guards (the waiting notice, the lease refusal, the
lease release) are not, and are the first thing to cover next.

The pin's arithmetic is not a frame concern and does not live here: it is a
pure module (`sticky.rs`) with its own tests, which is where the row
arithmetic, the cell-width cut of a Vietnamese prompt and the reach of the
configuration flag are pinned. The frame tests above only prove the pin
reaches the screen.

`/context`'s numbers are the same kind of module. `context_panel.rs` owns the
six parts, the title, the threshold and the two forms of the bar — styled rows
for the TUI, plain rows for the REPL — and its tests take no terminal: the
cells always add up to the width they were given, the threshold's `▼` never
leaves the row it marks, the threshold follows a reserve that is clamped to the
window rather than one fixed percentage, and a window nobody resolved draws no
bar and no mark. The footer's two click targets are pinned the same way, in
`bottom_bar.rs`'s own tests, because the columns they report are what the
caller arms a rect from:
`the_sessions_hint_is_reported_only_while_it_is_painted`, and for the gauge
`the_gauge_reports_the_columns_it_paints_in_every_form` — 19, 9 and 5 columns
for `ctx ███ 23k/131k`, `ctx ▁ 18%` and `ctx ▁` — plus
`an_unknown_window_reports_no_columns_to_click` and
`the_gauge_never_reports_more_columns_than_the_row_has`. A count one cell off
would put the link on the path beside it, or leave the gauge's last cell dead.

A text snapshot cannot see colour, which is why the style assertions
read `cell_at` rather than the string. The model-side equivalents
already exist (`an_open_group_draws_a_bar_and_its_duration`,
`an_opened_thought_shows_every_line`, `markdown_loses_its_markers`,
`inline_code_colours_the_text_and_leaves_the_background_alone`); keep
new tests on the frame side or they duplicate those.

## Snapshots (insta)

Eight baselines live in `crates/aivora-tui/src/snapshots/`, named
after the module and the test:

```
aivora_tui__stream_blocks__activity_group_closed.snap
aivora_tui__stream_blocks__activity_group_open.snap
aivora_tui__stream_blocks__fence_frame.snap
aivora_tui__stream_blocks__gfm_table.snap
aivora_tui__stream_blocks__finished_turn_closed.snap
aivora_tui__stream_blocks__heading_air.snap
aivora_tui__stream_blocks__long_thought_uncut.snap
aivora_tui__stream_blocks__markdown_paragraph_and_list.snap
```

Workflow:

```bash
# 1. Write or change the test, then create the baseline.
INSTA_UPDATE=always cargo test -p aivora-tui

# 2. Read the .snap files. They are the review.
git diff crates/aivora-tui/src/snapshots/

# 3. Confirm it is now deterministic: no INSTA_UPDATE, no .snap.new.
cargo test -p aivora-tui
find crates/aivora-tui -name '*.snap.new'
```

Rules that keep snapshots from becoming noise:

- **A snapshot is only stable if the frame is.** `drawn()` draws at a
  fixed animation time (`t = 1.0`) and the test app is idle, so the
  pulse, the spinner and the shark are all frozen. Never snapshot a
  frame with `busy = true` or with `busy_since` set: those read
  `Instant::now()` and the output moves with the clock.
- **Durations are inserted, not measured.** `a.durations.insert(1,
  Duration::from_secs(7))` is what makes `· 7s` appear.
- **`INSTA_UPDATE` is a local convenience, never a fix.** In CI, insta
  writes no `.snap.new` when `CI` is set, so a mismatch fails with the
  diff in the log. Accepting a changed baseline without reading it
  turns the test into a rubber stamp.
- A `.snap.new` left behind means the frame drifted. That is the
  signal, not a file to delete.

## Layer 2 — the surface, in a real terminal

`tests/tui_pty.rs` spawns `env!("CARGO_BIN_EXE_aivora")` in a Windows
ConPTY through [`termlens`](https://crates.io/crates/termlens) and
asserts on the emulated grid.

Why this crate: `termlens` 0.11 drives `portable-pty` and `vt100` and
has **no ratatui or crossterm dependency**, so it cannot disturb the
workspace's `ratatui 0.30` / `crossterm 0.29` resolution, and it
exposes per-cell style. `microsoft/tui-test` was evaluated and
rejected: its Rust crate (`tui-test-rs`) needs Rust 1.90 and bundles a
hash-verified `conpty.dll` and `OpenConsole.exe`, which is the wrong
trade for three smoke tests.

### Isolation

Every test gets a `tempfile::TempDir` used four ways:

- `USERPROFILE`, `HOME`, `APPDATA`, `LOCALAPPDATA` so sessions, skills
  and hooks land there, not in the real `~/.aivora`;
- `current_dir`, so a run's state is keyed to a workspace of the test's
  own — and `AIVORA_HOME` where a test needs the state directory itself
  moved, as the tools' spill tests do;
- `--base-url http://127.0.0.1:9/v1`, an endpoint on the loopback
  interface that is **never called** because no test starts a turn;
- `--api-key` / `--model` flags, which beat any `AIVORA_*` variable
  inherited from the shell.

The rest of the environment is inherited on purpose: a Windows child
needs `SystemRoot` and friends to start at all. Do not add
`env_clear()` here.

### Budget and waits

- `STARTUP` is 8 seconds and bounds the **first** wait only. The child
  has to load config, open its store and draw once; under a full
  `cargo test --workspace`, with many test binaries loading at once,
  that has been measured past three seconds, on a grid that was still
  empty. Three seconds was the first value here and it flaked.
- `DEADLINE` is 2 seconds and bounds every wait after startup, where
  the UI answers itself. `STARTUP` plus three `DEADLINE`s still fits
  the 15 seconds a test may take.
- **No `sleep`.** Every wait names the state it wants: `wait_until_for`
  for text, `wait_stable_for` for "the picture stopped moving",
  `wait_exit_for` for the process.
- The window is 100×30 so the banner and the composer fit without
  wrapping; the resize test then drops to 80×24.

### The four tests

| Test | Proves |
|---|---|
| `tui_starts_and_renders_welcome` | the binary starts on a console, draws a two-dimensional frame (banner above composer), and the wordmark keeps its `CYAN` (`RGB 56, 214, 238`) through ConPTY's re-render |
| `tui_handles_slash_command_and_resize` | a slash command is served locally and written into the transcript; after a resize the app still answers, which is the only honest proof it survived |
| `tui_opens_the_palette_on_a_slash` | a `/` opens the autocomplete popup and `Esc` closes it without leaving the page |
| `tui_exits_cleanly` | `/exit` ends the process with a success status within the deadline |

### The splash is the first obstacle

A fresh run opens on an **eight second splash** (`SPLASH_MS` in
`aivora-tui`), not on the page. Two consequences:

1. `Enter` skips it; `q` or `Esc` quit from it. Tests call
   `skip_splash()` rather than waiting eight seconds.
2. The subtitle animates, so it is not an anchor. The splash's footer
   (`enter: skip`) is the stable text on that frame.

Skipping starts a 650 ms `coalesce` effect that dissolves the splash
into the page cell by cell. For that window the frame carries the
banner **and** scrambled cells (`IVOR  CODE`), so a wait on banner text
can match a frame that is not finished. `wait_stable_for(150 ms)` is
what makes the returned screen the settled one. The same trap applies
to anything new added here.

### Proving a resize

ConPTY applies `ResizePseudoConsole` on its own thread and repaints
from the **old** layout, so a predicate the pre-resize content already
satisfies passes on that repaint. `Screen::size()` is new at once and
proves nothing. The test therefore resizes and then asks the app
something (`/model`) and waits for the answer — text that can only
exist after the resize.

## Windows ConPTY: what may be asserted

ConPTY is not a passthrough: it renders the child's output into a
screen of its own and re-emits that.

- **Assert the grid, never raw ANSI bytes.** The byte stream is not
  stable, the grid is.
- **Do not use `wait_frame` / frame timing.** ConPTY closes a DEC 2026
  bracket before the content it wrapped, so no frame holds what was
  drawn. `termlens` documents this and its own ratatui fidelity test is
  Windows-ignored for it.
- **`wait_idle` can resolve on nothing** during ConPTY startup, because
  the pseudoconsole holds the child until its cursor-position handshake
  is answered. Wait for a known text first, then for quiet.
- **There is no EOF on Windows.** A wait after the app exits burns its
  whole deadline instead of failing fast; that is why every wait here
  is bounded.
- **Mouse modes, focus events, link ids and `Terminal::signal` are not
  observable** through ConPTY. Do not write a test that needs them.
- **A child needs `SystemRoot`.** Inherit the environment and redirect
  only the user-scoped variables.

## Toolchain: MSVC in CI, and what to do when it is missing

CI builds with the default MSVC host on `windows-latest` and
`ubuntu-latest`. On a machine without the Visual Studio C++ workload,
linking fails with

```
error: linking with `link.exe` failed
  = note: link: extra operand '...rcgu.o'
```

which is Git for Windows' `/usr/bin/link.exe` shadowing the MSVC
linker — and on such a machine there is no MSVC linker to shadow. The
GNU toolchain, which rustup installs alongside MSVC and which links
through MinGW, is the way to run the suite locally:

```bash
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu test --workspace
cargo +stable-x86_64-pc-windows-gnu clippy --workspace --all-targets -- -D warnings
cargo +stable-x86_64-pc-windows-gnu fmt --check
```

Consequences to keep in mind:

- A local run under GNU does **not** prove the MSVC build. CI is where
  that is decided.
- Tests must stay toolchain-neutral: no `#[cfg(build_env)]`, no
  MSVC-only flags. The only target gate in this suite is
  `#![cfg(windows)]`, because ConPTY is the transport.

## Adding a test

Layer 1:

1. Read `Entry`, `transcript_lines` and the helper you intend to reuse.
2. Build the case with `push_entry` / `push_streamed`, insert any
   duration by hand, and keep `busy = false`.
3. Draw at a fixed size (80×24 for the transcript, 100×30 for the whole
   frame) and assert on `drawn()` or `cell_at()`.
4. `INSTA_UPDATE=always cargo test -p aivora-tui`, read the `.snap`,
   then run again without it.
5. Check the assertion would fail if the behavior regressed; a
   snapshot alone does not say what matters.

Layer 2:

1. Reuse `App::start()` and `skip_splash()`. Do not hand-roll a spawn.
2. Name what you wait for. `DEADLINE` is the only timeout you pass.
3. Assert on cells and text. If you need a style, read
   `screen.cell(row, col).style()`.
4. After a resize, wait for something only the new layout can show.
5. Run `cargo test --test tui_pty` three times in a row before
   believing it. A test that passes once has proven nothing about a
   pseudo terminal.

## Turning the surface layer off

Layer 1 does not depend on `termlens`, `tempfile` or a console. If a
machine cannot open a ConPTY, removing `tests/tui_pty.rs` and the
`[dev-dependencies]` block from the root `Cargo.toml` leaves the
rendering layer, `cargo fmt`, `clippy` and the rest of the workspace
tests untouched. Say so in the pull request instead of leaving a test
that only passes sometimes.

## Traps worth remembering

- `screen()` trims trailing spaces, so a row that overflows ends with
  the scrollbar glyph. `row.ends_with("…")` breaks on a scrolled page;
  use `contains`.
- `find()` must convert a byte offset to a character column: the
  transcript is full of box drawing and Vietnamese, and both are
  multi-byte.
- `Esc`, `/quit` and `/exit` leave the page; `q` quits during the splash
  only. `/help` says exactly that now, but it did not before, so do not
  treat help text as the specification — read `run` in `aivora-tui`.
- `todo`-style plan output, the loading row and the prompt pulse all
  depend on time. Render them with `busy = false` or not at all.
