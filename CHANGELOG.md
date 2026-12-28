# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- Dropping an MCP manager now lets a stdio child observe end-of-file and exit
  on its own, and still kills one that stays. Closing stdin and killing in the
  same breath could terminate the child before it saw the end of the pipe.

## [0.3.3] - 2026-12-26

Three rounds, in one release. The interface learns a second language and stops
speaking only the one it was written in; it keeps itself current without being
asked; and a long list of things that were wrong under the surface — a profile
switch that moved the label and not the endpoint, a child process whose children
survived it, a lease nobody held that still refused to be taken — are put right.
Under all three, the tools the model reaches for got cheaper: reading a project is
one call rather than a loop of shell lines, and on Windows a plain program is started
without a shell in front of it.

### Added

- Two languages, English by default. `language = "vi"` in the config, a first
  question in `aivora setup`, or `/lang vi` mid-session — the last of which is the
  only way to find out whether the Vietnamese fits a narrow frame without editing a
  file and starting again. Every user-facing surface speaks both: the banner, the
  composer's hints, the status row and the footer, `/help`, every dock, the
  plan, the permission question, the pages, the wizard, the updater, the uninstaller
  and the errors a reader meets most often.
- Updating itself, silently. On by default: the first run of a build that has the
  setting says so once and names both ways to stop it, and from there a background
  task asks once a day, downloads the archive, checks it against the published
  digests and swaps the executable in — beside the screen rather than before the
  first frame, and silent on every failure, of which there are many that should not
  become somebody's problem. With `auto_update = false` nothing is downloaded, and
  a release is named once per version instead.
- A commit written here names its co-author. `co_author = true`, the default, puts
  the trailer in the prompt with the words that have to be exact; `false` removes
  the paragraph and every mention of it.
- `max_output_tokens` per profile, so the answer's cap is stated where the window
  already was, and sent as the request's `max_tokens`. Both numbers are typed the
  same way — `300k`, `20k`, `1m`, `1.5m` — through one parser that refuses a zero,
  an overflow and a word, and says which value it refused.
- The `/model` form asks the endpoint for its model list by itself, half a second
  after the typing stops, once per endpoint rather than once per keystroke. The
  answer lands under the cells so an arrow can pick from it while typing still goes
  where it was going; `Ctrl+F` stays as the manual reload.
- One screen for the four choices that are the tool's rather than a provider's:
  `/settings` lists the language, self-updating, the commit co-author and the
  permission mode, changes any of them from the keyboard or the pointer, applies it
  to the session in front of you and writes it down. The language row changes the
  frame under itself, because the panel is drawn from the same table as the frame.
- The startup notice — self-updating is on, or a newer release exists — is a small
  framed box beside the `AIVORA CODE` cluster instead of a paragraph at the top of
  the conversation, taking the column a wide terminal already had. Too narrow for
  that column and it goes underneath; narrower still and it is not drawn at all.
- The list a slash opens in the composer takes the pointer: a click runs the row
  under it, the wheel walks a list longer than the frame, and a hand crossing a row
  takes that row's highlight, so the row `Enter` answers is the row the pointer is
  resting on — in a list scrolled past its first window too, because the row is
  measured against the box's top rule and its offset. It was the one surface of the
  frame a reader could move through only with two keys.
- Two reading tools answer more of the questions that used to cost a loop. `list_dir`
  takes `depth` — the levels below, indented — `dirsOnly`, and `summary`, which puts
  each directory's own file and directory counts beside its name; `find_files` takes
  `entryType` and `maxDepth`, so a file-only answer, or the top of a tree, is one
  call. A call that names none of them prints exactly the bytes it printed before,
  and a test holds it to the whole string rather than to a few lines of it.

### Changed

- The add/edit form is a two-column table now: the marker, the label, and the value
  in a column that does not move at any width, the row in use lit across to the
  frame's edge, and a foot that lists the keys. The key cell stars a pasted key —
  one star per character, so the caret still lands — and says which of the three
  things it holds. The two token cells share one row: `in: 300k · out: 20k`.
- A session-wide trust of one server's tools no longer trusts every server the file
  names. The grant is a set of server names, and a record written by the previous
  build still reads: an old `true` means what it meant at the time.
- On Windows a server's child is assigned to a job object that takes the whole tree
  with it, so a launcher's own children stop outliving the server they belonged to.
- `aivora uninstall` drives the newer shell when the machine has it, which is the
  same question the shell tool already asks.
- One rule decides whether a run is interactive — not a terminal, not interactive —
  so a REPL fed through a pipe is no longer asked a question by a prompt that told
  the model nobody could answer. The surface it draws on is still decided apart.
- Reading a project is the tools' work, and the prompt says so first. It reaches for
  the reading tools before any shell line, and stops teaching a directory listing and
  a text search as shell commands — naming them as the route is what sent the model
  there. Those tools now say they take a path either way and ask for no approval in
  the mode that asks, while the shell's own description says that it does wait, points
  at the working-directory argument instead of a `cd` in front of the command, and
  names the listing, counting and reading commands it should not be asked for.
- On Windows, a line that is one plain program starts the program itself instead of
  starting a shell to run it, which takes about a quarter of a second off every such
  call — a turn that runs five commands paid it five times. The saving is refused
  rather than guessed at: a character a shell would act on, a builtin, an alias, a
  word shaped like a cmdlet, or a batch script keeps the shell. An alias is a word the
  shell answers with a command of its own, so naming the program with its extension is
  how a reader says which of the two they mean. A program that resolves and then will
  not start falls back to the shell in silence, and arguments are split with the
  platform's quoting rules, so what the model wrote is what the program reads.
- The permission mode a session starts in is written to the configuration, the one
  preference that could only be changed by editing the file. The allow and deny lines
  beside it are untouched: a starting position is not the reader's standing rules.
- The pages speak both languages too, which leaves no surface in one language.

### Fixed

- Choosing another profile in `/model` moved the model and left the endpoint: the
  next request went to the old base URL with the old key. The whole endpoint moves
  now — URL, key, attribution headers — and a header the previous profile set is
  cleared.
- The bracket on the composer wrote the reasoning level into the profile the session
  had already left, because the surface was never told which row moved in. The
  binary now reports the running profile and its level whenever a switch actually
  moves the session, and a rename reports the new name.
- Closing a server's job object was written as `drop(…take())`, which drops a value
  with nothing to drop: the Windows build accepted it and the Linux one failed on the
  lint that says so.
- A helper only the Windows half of one process test calls was compiled and never used
  on Linux, where that half does not exist, so the lint that refuses dead code failed
  the build on the platform the behaviour is not written for. The helper is gated with
  the test that calls it, as the two beside it already were.
- A key pasted into the form's variable-name cell was written through and the file
  then failed to parse on the next start. The rule the loader applies is applied
  before writing, at the layer every writer goes through, and the form reads the
  cell three ways: empty, a legal name, or a key kept in the file.
- The form's model list asked the endpoint with that same cell read one way only, as
  the name of a variable, so a key pasted there was refused before the request left
  and no list ever arrived from an endpoint reached that way — which is how most
  people fill that cell in. The request reads the cell the way the write path does
  now, and a profile that keeps its key in the file still answers a list asked for
  from the form that opened on it.
- A published archive that carried two documents beside the executable could not be
  installed by the updater that had shipped with it. The archive holds one file
  again, and the reader finds the executable by name among entries, refusing none
  and refusing two.
- A model repeating a tool call with arguments the schema refuses was in a loop with
  nothing counting it. The repeat guard sees those answers now.
- A pasted block arrived as keys: every newline pressed Enter and the first line was
  sent. Bracketed paste is asked for while the screen runs, and a block lands in the
  composer as text.
- The control chords ran their action and then typed their letter, so `Ctrl+U`
  scrolled and inserted a `u`.
- The row above the composer was sized before the `todos x/y` summary was attached
  to it, so a session whose only news was its plan lost the row the jump chip needed
  and the chip vanished exactly when it was useful.
- Opening a session from the pages brought back its transcript and not its plan.
- A server whose child process died left every later call failing until the
  application was restarted; a call that finds its transport gone reconnects once.
- A line whose first word the in-process runner answers went to it whole, whatever
  followed the separator: `echo hi; cd ..` printed `hi`, the change of directory was
  silently nothing, and the session carried on believing it had moved — an answer that
  reads like a success is worse than a refusal. The name is checked in every segment
  now, split the way a shell splits a line.
- A lease named a process that had crashed still locked `--resume` out for sixty
  seconds. The holder is asked whether it is alive, and only a definite "gone" takes
  the lease over.
- The profile actually running was the one row `/model` did not list, whenever the
  file still had its legacy table beside the named ones.
- A failed tool reported the wrapper's sentence and dropped the cause behind it —
  the timeout, the HTTP status, the protocol error, the interrupted stream. The
  chain travels with it now, for tools and for the server that backed one.
- Two things were red only on one platform: a helper that exists for the console
  tests is compiled only with them, and an assertion in the uninstall tests spelled
  a path separator by hand. And the tests no longer read or write the state
  directory of whoever runs them — two of them had been, one of which wrote two
  profiles into a configuration that did not belong to it.

## [0.3.2] - 2026-12-25

Five rounds, in one release. The interface stops being a window onto the model and
becomes a place to work: it shows the plan, the skills, the servers, and how to get
back to the tail of what it said. Under that, the tool surface stops being a closed
list, and the pieces that had grown too large to read are broken up.

### Added

- Model Context Protocol (MCP), end to end: a `[mcp.servers.<id>]` table, a new
  `aivora-mcp` crate that speaks JSON-RPC 2.0 over a child process or over HTTP
  with either a JSON body or an event stream, and the server's tools offered to the
  model under their own namespaced names. One server failing is that server's
  warning and nothing else's; a session starts regardless. Every call is decided by
  the gate before it happens — `mcp(<server>/<tool>)`, `mcp(<server>/*)`, `mcp(*)`,
  or the mode's own answer — and there is no second path to a server.
- A `/mcp` dock in the table form the skills dock uses: the mark, the server, the
  transport and the state, two rows about the chosen one, a bar when the list is
  taller than the frame, and keys and presses that follow the same rules.
- The plan on screen: `≡ 2/5 · <step>` above the composer, opening on a press or
  `Ctrl+T` into a checklist that tells done, in hand and waiting apart. A session
  with no plan spends no row at all. `update_todos` joins the reduced set, which is
  twelve tools now, and the prompt asks for a plan on work with several steps while
  telling a one-line question not to bother.
- A first run that can be configured: `aivora setup` asks five questions — endpoint,
  key with the echo off, model from the endpoint's own listing, window — and writes
  the profile through the config layer, then carries on into the screen it was
  started for. It opens by itself when there is no profile and nothing in the
  environment, and refuses under `--print` or without a terminal.
- A way back out: `aivora uninstall` takes the install directory off the user `Path`
  and deletes the binary once the process holding it has exited, or hands the job to
  the installer's own uninstaller. Config and sessions survive; `--purge` removes
  them, `--yes` answers the question, and `scripts/uninstall.ps1` does the same from
  a prompt for a machine with no working command left.
- A chip that takes a reader back to the tail: `↓ Jump to bottom End`, pressable,
  shown only while the view is scrolled away from it and costing no row when it is
  not.
- `edit_file` takes `replace_all` and a list of edits applied as one decision — every
  one matched before anything is written, so a batch that cannot be completed leaves
  the file exactly as it was.

### Changed

- The two files that had grown past eight thousand lines are now the module lists
  they should have been: one module per responsibility on each side, with the public
  names and every snapshot left where they were.
- On Windows the shell call runs in PowerShell rather than the older command
  interpreter, which is what stopped quotes, pipes, `$_` and Vietnamese names from
  arriving mangled. `pwsh` is preferred when the machine has it and the prompt says
  which one is in use, so the `&&` it documents is the `&&` that will run. The
  command line reaches the shell as one encoded argument, and the POSIX runner no
  longer intercepts `find`, `cd` or `echo %CD%`.
- The skills dock is a table with columns that line up, a fixed two-row preview of
  the chosen description, and a scrollbar when the list outgrows the frame.
- Catching a turn that stopped too early moved into the turn loop every surface
  runs through, so the interactive ones have it too — and it now stays quiet when
  the turn ended by asking the reader a question, which is the one case where
  stopping is the right answer. Reading the same file twice with the same arguments
  is answered from the last answer, invalidated by anything that could have changed
  it.
- The one-line install is served at `https://aivoralab.tech/install.ps1`.
- The add/edit form lists its cells in the order a profile is filled in — id, base
  URL, key, model, then the limits row — so reading down the form is reading the
  sequence that fills it. An empty key cell no longer starts with a separator the
  label had already accounted for.
- `/context` and `/model` say their parts in the run's language: the six token
  regions, the unit that follows a count, the `Esc` foot, and the two form titles.
- The `/` list takes the mouse: a press on a row lands on that row and the release
  does exactly what `Enter` does there, and the wheel walks the list without moving
  the conversation behind it.

### Fixed

- The reduced tool set no longer points at tools it does not offer, and an unknown
  name is refused with the names the session does have rather than a bare sentence.
- `validate` refuses a name this build does not have instead of asserting that it
  cannot happen; a surface with tools of its own can reach that path, and a panic
  takes the session with it.
- `edit_file` says which nearby text it did not match, notices the line-number
  prefix that comes from pasting a numbered read back in, and keeps each line's own
  ending instead of rewriting the file to one convention.
- `search_text` searches a file it cannot decode lossily and reports the lines,
  rather than skipping it in silence; `target` and `node_modules` are skipped without
  needing a `.gitignore` to say so.
- `scripts/install.ps1` edits the user `Path` through the registry, so an entry
  another installer wrote as `%USERPROFILE%\...` stays a variable rather than being
  flattened into this account's absolute path.
- An update that died halfway leaves `<exe>.new` behind no longer: both leftovers
  are swept at the next start.
- Switching sessions in the screen keeps the reader: the new session's backend is
  told it is interactive, so a turn that asks a question is not answered on their
  behalf.
- A server switched on in the session and failing to connect keeps its error and the
  reason, instead of reporting the file's "off" back to the reader who just switched
  it on.

## [0.3.1] - 2026-12-24

A distribution release with a round of fixes behind it: this build can install
itself, and the panels that write the config keep what the config already was.

### Added

- `aivora update`, and `aivora update --check` for the reader who wants the
  answer before letting anything replace their executable. The update asks the
  release endpoint for the latest tag, compares it with the version compiled in,
  downloads this platform's archive, checks it against the checksum the release
  publishes, and only then replaces the running file. A digest that does not
  match touches nothing.
- The replacement is a rename dance, and that is why an update can work where a
  running executable cannot be written over: the current image moves aside to
  `<exe>.old`, the new one takes the path it left, and a failure puts the old one
  back. The next start removes the file left aside, the first moment it is unused.
- A check for a newer release that cannot slow a start: one task beside the app,
  a short timeout, the answer kept a day under the agent's directory, silence on
  every failure, and nothing at all under `AIVORA_NO_UPDATE_CHECK`. What is newer
  arrives as one line in the transcript, so the first frame is already on screen.
- `scripts/install.ps1` for a machine with no installer to run: one line fetches
  the release, verifies it against the checksums, places the executable under the
  user's own directory and appends that directory to the user's `Path` when it is
  not there. No elevation, nothing written outside the directories it owns.
- A per-user Windows installer (`installer/aivora.iss`, published as
  `aivora-<tag>-x86_64-pc-windows-setup.exe`): no administrator prompt, the same
  directory on `Path`, and an uninstall that removes exactly that entry while
  leaving every other segment of the value untouched.
- `job_stop` in the reduced tool set, now eleven tools. A shell call that outlives
  its timeout hands back a job id and keeps running, so the default surface could
  follow such a job and had no way to end it.

### Fixed

- A config written through a symlink is written through it, not over it: the
  destination is resolved first, so the link survives and the file it names gets
  the edit. The file's mode is kept across the write, and one created from
  nothing is born `0600` rather than left to the umask.
- The thinking level on the composer's border asked for the wrong row: it sent the
  model's name where a profile's id belongs, so the change could only land when
  the two happened to match. A run started with a model and no profile can change
  its level too — the session takes it and nothing is written.
- A skill switched mid-turn was lost: the rebuilt prompt reached the session, the
  runtime refused because a turn owned the history, and the refusal was dropped.
  It is kept as `pending_system_prompt` and delivered when that turn ends, before
  the next one opens.
- A profile id the file does not hold is a miss again, even when the config keeps
  the legacy provider table: the fallback answered every unknown name with those
  values, so an edit of a profile that never existed started from them.
- The context window is resolved in the order the reader set it: the flag, then
  the profile's override, then the global config key, then what this build knows
  about the model. Clearing an override falls back through those tiers instead of
  jumping to a guess.
- Text outside a console's legacy code page arrived as mojibake — the box glyphs,
  the arrows, every Vietnamese letter. Both of its pages are claimed for UTF-8 as
  the process starts and handed back when it ends, in every mode and not only the
  full screen.
- A message typed into a running turn is its own item: the `↳` the transcript
  gives it, a blank row clear of the block of steps it interrupted, and the same
  treatment in a stored session's preview as in the live page. The store keeps
  both kinds as an ordinary user message, so where a line landed is what tells
  them apart.

### Changed

- The banner is three short rows beside the mascot with a row of air above it,
  instead of a row per command and whatever spilled underneath.
- The running line carries two temperatures: what the turn is doing is warm, the
  clock and the words around the key recede, and the key is the one thing in
  blue. It keeps a row of air above it, so it no longer reads as the last line of
  the paragraph before it.
- The composer draws its two rules in a muted grey rather than the sea's cyan,
  closes on a cell of that rule so the border runs past its last label, and puts
  its marker in the first column — the same edge the rule and the footer start
  from.
- The footer says where you are in one muted tone, and its context gauge is a bar
  from the first frame: an unread window is a window with nothing spent, and the
  dash it used to draw said less while making the row change shape after the
  first answer.
- The tab this app runs in is named after it while it is running, and the shell's
  own title comes back when it leaves.
- Documentation caught up with the build: the output budget is the 16 KiB it has
  been, and the reduced set is the eleven tools it now holds.

### Build

- A tag publishes three files — the archive, the per-user installer, and one
  checksums file speaking for both — and a release whose installer does not build
  fails the job rather than shipping something its own update cannot install.

## [0.3.0] - 2026-12-24

A working session: the page names the question you are reading, the line at the
bottom says how full the model's window is, three docks read and change the run
without leaving it, and a message typed mid-turn waits its turn instead of being
folded into a turn whose end the reader cannot see. The prompt a session opens on
is less than half what it was.

### Added

- A Sessions page in the TUI, opened by `/sessions`, by the footer's
  `← sessions` or by `←` on an empty input: the 200 most recent stored sessions
  across every directory, each with the directory it belongs to
  with a count, what it is doing (`◉` here, `◐` in another Aivora process, `⊗`
  after a process died mid-turn, `○` otherwise) and the conversation of the row
  under the cursor, with search, folder filtering, a preview scroll, `n` for a
  new session and `Esc` to close. Opening, searching and previewing never touch
  the running turn — it keeps streaming behind the page, and closing the page
  shows everything it wrote. Opening another session while a turn runs is
  refused with a notice; so is a session another process holds a lease on.
- The Sessions page now carries each folder's own state mark before its count
  (`All ◐ 4`, `aivora-code ○ 2`), groups the list under a folder header under
  `All` — the header stays on the top row while its sessions scroll under it —
  and names a session by its title, else by the first line of its first message,
  else `Untitled session`, never by its id. The filter line above the list names
  four filters and the keys that toggle them: `s` activity or name, `.` archived,
  `c` this folder, `g` gone folders. A session whose directory is no longer on
  disk is hidden until `g` is on; nothing is deleted from the store.
- The page answers the mouse: a click on a folder filters the list, a click on a
  session selects it and loads its preview, a second click opens it, and the
  wheel scrolls the preview when it is over the preview.
- The preview opens with the session's name and a status line — `Đang chạy`,
  `Đang mở ở tiến trình Aivora khác`, `Lượt trước bị dừng`, `Không có gì mới` —
  and its conversation draws prompts with `>`, the answer plainly, and a run of
  tool steps as one summary row that a click opens and folds. A drag over the
  conversation selects and copies it.
- Every session row shows a status glyph first, and no row is ever left without
  a name: past the forty rows the list reads for a name, the row falls back to
  `Untitled session` rather than its id.
- The Sessions page adds full session management: `a` archives a session into
  the drawer and takes it back out, `r` renames it, `u` marks it read or
  unread, `Space` folds the group of sessions a session started (the folded row
  says `+N`), and `?` lists the keys and the marks. The store gained the columns
  behind them — `archived_at`, `read_at`, `branch`, `tokens_in`/`tokens_out`,
  `parent_id` — as additive migrations, so an old database still opens.
- The list's marks now run `◐ ◎ ◉ ⊗ ● ○`: a session with an unread turn is
  `●`, and the session the reader is in is `◎` while it waits for an answer.
- The preview shows `Branch` and `Tokens` when the store holds them, and leaves
  them out when it does not — an old session has no token count until one of its
  turns runs after the counters started.
- Switching to a session now shows its stored conversation instead of an empty
  page: the prompts, the answers, and each tool step with the answer it got.
- A session's unread mark is the reader's: a turn that ends while the Sessions
  page is open keeps its session `●` until that session is opened. Closing the
  page no longer clears it.
- A family of sessions starts folded, the way the reference page opens, except
  the family that holds the session being read, which starts open.
- A session's derived title is the first line of its first prompt, not the whole
  prompt joined onto one line.
- The REPL and `--print` now record a session's token counts and branch too, on
  the same helper the TUI uses, so a session driven outside the TUI has real
  numbers in the preview.
- A sticky prompt in the TUI: scrolled up, the user message that opens the
  section at the top stays on the first row, drawn over the page so nothing
  below it moves. It appears once the prompt's own text has left the screen,
  follows the section under the top edge, is cut to one row with `…`, and
  clicks back to the message it names. A steering message joins it on a second
  row on a page of 24 rows or more; a page under 15 rows never pins. Off with
  `enable_sticky_prompt = false`.
- The TUI's footer carries a `ctx` gauge: `ctx <bar> 23k/131k`, narrowing to
  `ctx ▁ 18%` and then `ctx ▁`. It measures the last request against the
  profile's `context_limit`; a run with no profile at all has no window to
  measure, and gets no gauge rather than a bar over a guessed limit.
- The footer opens with a `← sessions` link, and `/sessions` prints no line
  list any more: both open the page.
- A slash in an empty composer opens an autocomplete palette above the input,
  and the prompt marker becomes `/` while it is there. It lists every command
  from `aivora_tui::commands` — the list `/help` and the handlers are tested
  against — then every skill discovery found, each skill labelled `project` or
  `user` with its own description. Typing filters by name and summary, prefix
  matches first; `Up`/`Down` (and `Ctrl+P`/`Ctrl+N`) move the highlight, `Tab`
  types the entry, `Enter` runs a no-argument or fully typed command and types
  anything else, `Esc` closes the popup without touching the input or a running
  turn, and `Backspace` past the slash returns the composer to a prompt. The
  window scrolls with a thumb on its edge, and the popup is drawn over the
  bottom of the page so opening it never reflows the transcript.

- `--toolset full|core` and the `toolset` config key, for comparing a smaller
  advertised surface against the whole one. `full` is the default and is exactly
  today's surface; `core` advertises `read_file`, `read_lines`, `write_file`,
  `edit_file`, `shell`, `search_text`, `find_files`, `list_dir`, `job_output`
  and `job_list`, and refuses a call to anything else as `unknown tool`. The
  argument and result pairing is kept, so a refused call does not break the next
  request. `full` stays the default until there are numbers from `core`.
- Compaction: a conversation near the model's window is replaced by a summary
  the model writes, keeping the system prompt, the last ~20000 tokens and the
  running turn. A refusal that reads as too long compacts and retries once; a
  turn may compact at most 8 times before failing with the real reason.
- `/compact` in the REPL and the TUI, on the same path, reporting how many
  messages went or why there was nothing to cut. The summary is stored with
  the transcript, so a resume continues from it.
- `StopReason::RepeatLoop` (`repeat_loop` on the wire): the turn ended because
  the model kept making one identical tool call. It exits a print-mode run with
  code 1, like every other stop that is not a normal finish.
- `ClientCommand::FollowUp` and `AgentBackend::follow_up`: a message that
  becomes its own turn once the running one has ended, with its own
  `turn_started`. A cancelled, failed or budget-ended turn drops the queue and
  says so.
- Every tool declares an `ExecutionMode`: one `Sequential` call anywhere in a
  batch settles it, and an unknown tool counts as effectful.
- The tools now carry the names the model is offered: `read` is `read_file`,
  `write` is `write_file`, `edit` is `edit_file`, `bash` is `shell`, `grep`
  is `search_text`, `glob` is `find_files`, `ls` is `list_dir` and `todo` is
  `update_todos`. The eight old spellings still resolve as aliases, so a
  stored session or an old transcript replays unchanged: an alias reaches the
  same tool, and the gate classifies it the same way as the name it stands
  for. An alias is never advertised to the model.
- Six read-only readers, so part of a file no longer needs a shell command or
  a one-off script. `read_lines` takes one or more `{start, end}` ranges and
  prints `==> path:118-200 (of 300) <==` then `118: text`; an omitted `end`
  runs to the end of the file, an end past EOF is clamped, a start past EOF
  says `past EOF` and prints no body, and one blank line separates
  consecutive chunks. `read_start` and `read_end` take an optional `lines`
  (default 10, `0` allowed) and print plain text without numbers.
  `read_numbered` prefixes every line with `{:>6}	`, so the ranges
  `read_lines` wants can be read off the file. `count_file` prints one line,
  `path: N lines, N words, N bytes, N chars`, characters counted as Unicode
  scalars. `list_symbols` prints a source file's definitions as
  `path:LINE: source line` with the source's own indentation, from a
  per-extension table for Rust, Python, JS/TS, Go, C/C++, Lua and a column-0
  fallback, cutting at `maxLines` (default 200, `0` for all).
- All six are `ExecutionMode::Parallel` and read-only to the gate
  (`ToolKind::Read`), so `read-only` and `plan` modes allow them and one runs
  beside another read-only call; their output still passes the shared budget
  of 50,000 bytes or 2,000 lines with truncation announced in-band, and a
  missing file, a non-UTF-8 file, bad arguments or a file that reads as
  binary — a NUL byte in the first 8 KiB, the same heuristic `read_file` uses
  — come back as an error instead of a panic.
- None of the six has a write path: each opens a file, reads it and returns
  text, and the filesystem is otherwise never touched.
- The six read-only tools, and fifteen more, now run on an in-process core in
  `crates/aivora-exec` that this project implements itself: the file access
  with a verified cache, the decoding rules, the line kernels, the ranges, the
  symbol tables and the day-3 filters, paths, hashing, comparison and query
  modules live there, and `aivora-tools` is only the tool-facing wrapper over
  them. Nothing the model sees changes for the six: they keep their refusals,
  a file that is not valid UTF-8 and one that reads as binary, while the
  reading, decoding, windowing, counting and symbol rules come from the core.
- Fifteen more read-only tools, all served by that core: `file_info` (a path's
  kind, size and timestamps), `compare_files` (the lines that differ, with
  unchanged lines kept as context), `sort_lines` (sorted, reversed,
  de-duplicated, numeric or case-insensitive, or `check` for whether the file
  is already in order), `unique_lines` (repeats collapsed, optionally counted,
  ignoring case or keeping only the repeated ones), `select_columns` (chosen
  fields, split on a delimiter or white space), `translate_chars` (characters
  mapped or deleted line by line), `query_json` (one filter over a JSON
  document), `process_fields` (a small field program over each line),
  `convert_encoding` (read as one encoding, printed as another: utf-8,
  utf-16le, utf-16be, latin1), `path_file_name` (basename), `path_dir_name`
  (dirname), `resolve_path` (absolute, normalised), `dir_size` (bytes a tree
  holds), `find_program` (where a command name would run from, nothing
  executed) and `hash_file` (md5, sha1, sha256, sha384, sha512).
- `query_json` and `process_fields` implement documented subsets and refuse
  the rest: a filter or field construct outside the subset comes back as an
  error that names it, never as an answer guessed at.
- Six write tools, so the filesystem changes without a shell: `make_dir` (one
  `mkdir: created directory 'P'` per directory, shallowest first),
  `delete_path` (`rm: removed 'P'`, an empty directory without `recursive`),
  `copy_path` (`cp: 'FROM' -> 'TO'`) and `move_path` (`mv: renamed` when a
  rename did it, `mv: 'FROM' -> 'TO'` when the bytes were copied), both
  refusing an existing destination unless `overwrite` is set, `stamp_path`
  (`touch 'P'`) and `write_many_files` (one payload, its content reported once
  however many files took it). All six change the filesystem, are classified
  Write, Delete or Move, run `ExecutionMode::Sequential`, are refused outright
  by `read-only` and `plan` modes, and otherwise pass the gate like every other
  call.
- `shell` runs a common command line in process instead of starting a shell:
  the builtins, `;`, `&&`, `||` and pipelines, the four redirections, and the
  file commands answered by the kernels the read tools use — `cat`, `head`,
  `tail`, `wc`, `nl`, `sort`, `uniq`, `cut`, `tr`, `grep`, `ls`, `find`, `du`,
  `which`, `realpath`, `basename`, `dirname`, `awk`, `jq`, `iconv`, `stat`,
  `diff`, the checksum names, and the write kernel behind `mkdir`, `rm`, `cp`,
  `mv` and `touch`. Anything else — an external program, a construct outside
  the subset, a flag or a pattern it does not model, a pipe where a path is
  needed — is handed back and still goes the old way, behind the same gate and
  blocklist, with secret-looking variables filtered on both paths.
- `read_lines` on a file too large for the cache no longer holds it whole: it
  reads a block at a time and the decoder runs only as far as the highest line
  the request names, later blocks counted rather than decoded. Every byte is
  still read, because the banner's line count has to be exact; what the stream
  saves is the decoded text.
- A command that outlives its `shell` timeout is no longer killed. It keeps
  running as a background job and `shell` answers at once with the output it has
  written so far, the job's id and how to read more, so a long build, test run or
  server does not have to fit in one call. Jobs live in `crates/aivora-tools/src/jobs.rs`: a process-wide
  registry that starts the child in its own process group (a Job Object on
  Windows, created while the shell is still suspended, resumed after) and keeps a
  monitor thread as the only thing that kills or reaps it. Three tools read and
  end them — `job_output{id, sinceByte?}` (what it has written, its status and
  pid, and the offset to read on from), `job_list{}` (live and finished jobs,
  newest first) and `job_stop{id}` (ends the whole group and waits until it is
  gone, so nothing is orphaned). Each is `ToolKind::Bash` — it acts on a process,
  not on a file — and `ExecutionMode::Sequential`; since a job call carries no
  command for the read-only checker to inspect, `read-only` and `plan` refuse
  them by name while `ask` and `accept-edits` ask. A job keeps the last 64 KiB of
  its output and announces what it dropped, so a command that writes without end
  cannot grow the process; one read stays inside the shared 50,000-byte budget
  and names the `sinceByte` that continues it. Cancelling the turn, and the end
  of the run, stop every job the session started.
- `/context` opens a dock above the footer that says where the model's window
  went: `Context  43% (57k of 131k tokens)` on the title row, the mark
  `auto-compact at 87% ▼` above a bar cut into six parts — system prompt, tool
  definitions, skills, conversation, free space and the compaction buffer — and
  one legend row per part carrying its share and its token count. `Esc` closes
  it and leaves the page as it was. A panel with fewer rows to spend keeps the
  title, the mark and the bar and gives up the legend, so a short frame never
  shows a box with nothing in it.
- The auto-compact mark is the reserve the agent actually compacts with, not a
  fixed percentage: a session whose window is smaller than the default reserve
  lands on its own share of that window instead of the 87% a 131k window gives,
  and a conversation already past the mark says so rather than reading as a bar
  with room left. A window nobody resolved is not guessed at — no bar, no mark,
  and the title says the window is unknown — and a window smaller than what the
  conversation already holds leaves free space and the reserve at zero, so the
  bar reads full instead of stretching an overflow that is not there.
- The footer's `ctx` gauge is a link: a click on the gauge's own columns asks
  for `/context`, the way typing it does, and a click on the path beside it asks
  for nothing. A run with no window paints no gauge at all, so there is never a
  link over a blank.
- `/context` on the REPL prints the same breakdown as text: the title, the mark
  over a bar drawn in `█` for what is spent, `░` for the room before the
  threshold and `▒` for the reserve, then one row per part with its share and
  its count, and a closing line when the conversation is already past the
  auto-compact mark.
- The status row carries the run's own counts at its right end: `todos 3/7` when
  the session has a todo list, `2 jobs` while commands are still running in the
  background, and nothing at all when there is neither. Both are read — the list
  from the last `update_todos` the agent wrote, the jobs from the ones the run
  still holds — so an idle row is an empty row rather than a row of zeros.
- The `/model` dock, opened by `/model` with no argument or by a click on the
  model's name on the composer's border: a filtered list of the configured
  profiles, each row carrying its provider, its id and its window, with the
  running one marked and the selection band running the full width inside the
  frame. `Enter` applies a row and writes the choice to the config file, `s`
  applies it for this session only, `c` states the context window (`128k`, `1m`
  or a plain count, empty to drop the override, and the footer's gauge and
  `/context` follow at once), `t` walks the thinking level through
  off/low/medium/high, `a` adds a profile, `e` reopens the row under the cursor
  with every value already filled in, and `d` deletes after a second press and
  refuses the last profile the config holds, since deleting it would leave the
  file with nothing to run. Every write is one atomic rewrite of the config file
  — a temporary file beside it, then a replace — so the comments, the key order
  and every table the dock did not touch survive it, and renaming a profile
  moves its table instead of leaving a copy behind.
- `Ctrl+F` in the model form asks the endpoint for its own list: `GET
  <base_url>/models` at a base URL with or without `/v1`, authorised with the key
  the environment or the config holds, eight seconds at most, and the answer's ids
  fill the model cell — with the window the endpoint states, when it states one —
  behind a filter that narrows them as the reader types. The request runs off the
  drawing thread, so the dock keeps answering while it waits, and a slow endpoint,
  a missing key or a body that is not a listing comes back as one line saying
  which.
- The `/skills` dock (`/skills` in the TUI, a plain list in the REPL): every
  discovered pack with its source (`global` or `repo`), what its catalog line
  costs in tokens, a `●`/`○` mark for whether it rides in the prompt, and the
  running total in the title (`Skills · 12/47 bật (~380 tok)`). `Space` or a click
  on the mark turns one off, `Enter` writes the decision to the config file and
  `s` keeps it for this session only; either way the index, the `/context` numbers
  and the prompt of the session already running are rebuilt from the new switches,
  so the next turn in this session is the one the reader just chose.
- A planning posture reachable while the session runs. `Shift+Tab` turns the
  gate's posture, `/plan` toggles between `plan` and `ask`, and the label on the
  composer's border does both with a click. In `plan` the gate allows reads,
  searches and listings and refuses every write, edit, delete and state-changing
  command by name, and the system prompt carries a short instruction to
  investigate and propose a plan rather than change anything. The label is
  answered by the binary, not by the surface: a posture asked for while a turn
  owns the gate waits for that turn to end instead of being dropped, and the label
  only takes the new word once the gate really holds it.
- A queue for what is typed while a turn runs. `Enter` no longer folds the line
  into the running turn: it joins a FIFO drawn in a strip above the composer —
  `» Queued — Enter chèn ngay · Ctrl+C huỷ tin cuối`, then one `> message` per
  line — and the next line opens a turn of its own when the running one ends.
  `Enter` on an empty composer steers the head into the turn that is running,
  `Ctrl+C` spends the tail before it cancels anything, and a click on either
  button or on a queued line does the same; a message wider than the terminal is
  cut to one row at a character boundary and keeps one target over its ellipsis.

### Changed

- The model name and the approval mode moved off the footer and onto the top
  edge of the composer, where they still fit on a narrow terminal by dropping
  the model first. A `/model` switch now updates that line: it used to keep
  the model it started with. All three things on that edge answer a press, and
  each means its own thing: the name opens the panel, the bracket after it walks
  the thinking level, and the label turns the gate. Their cells come from the
  builder that drew them, so a cut name or a dropped bracket leaves no target
  over the cell beside it.
- A steering message is drawn as `↳` where a question is drawn as `>`, so the
  page shows where the conversation turned without calling a correction a new
  question.
- The footer no longer carries the session id or the session's token total;
  the gauge takes that room, and the Sessions page names a run.

A long session stops dying: the conversation is compacted when it approaches
the window or when the endpoint refuses it, and a message typed mid-turn now
has a queue for "after this turn" as well as "into this turn".

- The context window is chosen in tiers instead of coming only from the provider
  profile: `--context-window` / `AIVORA_CONTEXT_WINDOW`, then the config's
  `context_window`, then a window the profile declares, then the endpoint's
  `/models` listing, then a small table of known model families, then 128000
  tokens with a `warning:` on stderr saying it was assumed. The compaction
  threshold follows whatever was chosen. A user value always wins, even when it
  disagrees with the listing, because a proxy can truncate below the window the
  model advertises. `context_limit` on a profile is now `Option`: omitting it
  means "ask the tiers" rather than silently meaning 131072.
- The request that asks for a compaction summary repeats the previous request's
  head — same model, same tool schema, same leading messages — so the provider's
  prompt cache serves it instead of charging for the conversation again. An
  overflow that is still an overflow after one compaction is compacted and asked
  again, at most twice per turn.
- A command's output is capped at birth: about 16 KiB of head and tail, the whole
  of it spilled to a file under the state directory, and a size notice instead of
  bytes when the output is not text.
- `find_files` and `search_text` answer in bounded time: at most 500 paths or
  results, at most 200000 entries walked, the turn's cancel flag honoured, and a
  note whichever ceiling stopped the search. `list_dir` skips Aivora's own
  `.aivora` directory inside a workspace, as the two searching tools do, whatever
  `hidden` says.
- A `shell` call that runs out of time reports a job instead of an error: a
  command that would have failed with "timed out after N ms and the command was
  killed" now returns normally, with the partial output and the job id. A line
  that runs out of time while the in-process runner is still working hands back
  to the shell instead of failing, so a host slow enough to spend the budget
  before reaching a command still gets the job.
- `read_file` previews a file of 256 KiB or more instead of cutting it: the
  answer is under 4 KiB, holding the path, the size on disk, the line count, the
  first 40 and last 18 lines each cut to a short line, the number of lines not
  shown, and how to read them with `read_lines` or find them with `search_text`.
  Nothing is copied into the state directory on that path — the original is
  already on disk, and a duplicate would be two I/O passes for nothing.
- Every reading tool answers within 16 KiB, the same budget `shell` has, instead
  of 50 000 bytes: `read_file`, the line readers, `list_symbols`, the discovery
  tools and the job output. What did not fit is written to a file under the state
  directory and the notice names it, next to the instruction to read a range of it
  with `read_lines`. A line longer than 2000 characters is clipped, so a minified
  file cannot spend the whole budget on one line.
- `--print` offers the reduced tool set by default: with neither `--toolset` nor
  the config key set, a headless run advertises `core` and an interactive one
  keeps `full`. Both flags still override, in either direction.
- One tool call repeated with the same arguments and the same answer is stopped
  rather than repeated: the third answer carries a hint, the fifth attempt is
  refused without running, and the eighth ends the turn. A successful write, a
  different call in between, a new turn or a different answer clears the count.

- The banner, the TUI `/help` and the REPL `/help` read one command list
  (`aivora-tui::commands`), which now includes `/compact` and `/quit`; the
  banner wraps to the width it is given instead of clipping its tail. A test
  keeps every advertised command matched to a handler in both surfaces.
- `context_limit` (and the new `context_window`) is what compaction measures
  against, and a value under 4096 is rejected when the config is loaded.
- Aivora's own state moved out of the workspace: the event database, the audit
  log and the command-output spill files live under the state directory
  (`AIVORA_HOME`, else `~/.aivora`), in a folder per workspace, while project
  config, hooks and skills stay where they were. `aivora_home` follows
  `AIVORA_HOME` like the tools already did. A database an older build left at
  `.aivora/events.sqlite` inside a workspace is copied out, verified and only
  then removed; a copy that fails deletes nothing and keeps writing where the
  rows are, so a failed move never costs a session's history.
- The default tool set is `core`: a terminal session now advertises the ten
  reading, editing and searching tools, the same set a `--print` run gets,
  instead of all 38. The full surface's schemas cost 5,917 tokens — 58% of the
  ten thousand a session carries when it opens — against 1,907 for `core`, and
  `/context` shows both. Nothing is lost for a run that needs the whole
  surface: `--toolset full`, or `toolset = "full"` in the config, advertises
  every tool, and a name outside the chosen set is refused as
  unknown either way.
- The skills index names each root once and lists that root's skills under it,
  instead of repeating an absolute path on every line: the line says the file is
  `<root>/<slug>/SKILL.md`, and a skill kept somewhere else under its root keeps
  its own relative path. Each description is cut to 160 characters with `…`, and
  a directory whose name carries `.bak` is skipped, so a backup left beside a
  skill cannot shadow the real one. On the machine that prompted this, 48 skills
  went from 14,510 bytes of index to 6,038.
- Together those two changes took the prompt a session opens on from 10,265
  tokens to 4,137, measured with `/context` on the same machine before and after:
  the tool definitions fell from 5,917 to 1,907 and the skill index from 3,628 to
  1,510, while the system prompt itself did not move.
- The composer is two thin rules instead of a box: the sides closed it in on both
  flanks and read as a second panel beside a page that has none. The model and
  the approval mode stay on the top rule, and the typed text starts in the first
  column, which is the width the page above it uses too.
- The three docks wear one frame: four thin rules with a column of margin, the
  name in the accent colour inside the box rather than on its edge, an even gap
  between the filter line, the list and the foot, and a selection band that runs
  the full width inside the frame instead of stopping at the last glyph. They all
  borrow the composer's row and give it back on `Esc`.
- Every button a dock offers is a target, and so is every other place a pointer
  can mean something: the footer's `← sessions` and its `ctx` gauge, the pinned
  prompt over the top of the page, the folders, sessions and step rows of the
  Sessions page, the foot of `/context`, the two buttons and the rows of the
  queue, and the `Ctrl+C huỷ` on the running line. A pointer crossing the frame
  repaints only when it enters or leaves a target, so moving the mouse inside one
  of them costs nothing at all.
- `/context` docks across the whole row above the footer, borrowing the composer's
  slot while it is up and giving it back on `Esc`, so the bar is read at the
  terminal's full width instead of in a box in the middle of it.
- The six parts of the breakdown each have a colour of their own — blue for the
  system prompt, amber for the tool definitions, violet for the skills, green for
  the conversation, and a darker grey for the room left and a lighter one for the
  reserve — so the bar says which stretch is which without reading the legend,
  whose swatch is the colour of the stretch it names.

### Fixed

- The model form's `/models` fetch answered to the plain letter `f`, which meant
  that letter could not be typed into a profile id or a model name — `flash`,
  `fireworks`, an `accounts/...` path. It is `Ctrl+F` now, and the letter is a
  letter again in every cell of the form.
- Steering documentation claimed the feature was unimplemented in three places
  (`aivora-backend`, `aivora-protocol`, the `aivora-agent` module docs) while
  the runtime had been folding messages into running turns for a release.
- A provider failure or cancel mid-turn can no longer leave an assistant
  message whose tool calls have no results: the history is repaired before the
  turn reports the error.
- A skill whose `SKILL.md` writes its description as a YAML block
  (`description: >-` over several indented lines) reached the prompt as the
  literal string `>-`, which told the model nothing about the skill; the
  frontmatter parser now folds or keeps those lines as the header asks.

### Build

- CI runs `fmt`, `clippy`, `check` and `test` with `--workspace`, so a crate
  member's tests run on both operating systems instead of only the root
  package's.

## [0.2.4] - 2026-12-19

A reading pass: a turn folds to what it did, code is boxed instead of washed,
tables hold their columns, and a heading no longer prints its own markup.

### Added

- GFM tables render as a thin frame: `┌─┬─┐`, `│ … │`, `├─┼─┤`, `└─┴─┘`, full
  width, header row bold. Column widths come from the rendered cell text, so
  `**bold**` and a code span are measured without their markers; when the table
  does not fit, the widest column gives way first instead of the last one being
  crushed, and a long cell wraps inside its own column.
- Two test layers, documented in `docs/testing.md`: rendering tests read a
  `TestBackend` frame back cell by cell with `insta` baselines, and surface
  smoke tests in `tests/tui_pty.rs` drive the real binary through a ConPTY —
  it starts and paints, it serves `/help` and still answers after a resize, and
  it leaves on `/exit`.

### Changed

- A turn arrives folded: `▸ Đã chạy 1 lệnh, đã suy nghĩ · 7s` and nothing else
  until the reader clicks the summary. Its items stay folded inside it.
- A fenced block is a thin transparent frame. The background wash is gone, so
  the page shows through, and the language tags the top rule (`┌─ rust ─────┐`).
- A heading is bold and takes the palette's cyan, with a row of air above and
  below it, instead of an underline.

### Fixed

- A heading printed its own markup: a title that carried a code span showed the
  backticks around it, because the heading branch wrapped the raw string.
- `/help` said `q/Esc thoát` although `q` only leaves the splash; it now lists
  `Esc`, which is what the page does.

## [0.2.3] - 2026-12-18

A rebuilt terminal layout, and a provider fix for the tool-call markup that kept
leaking into it.

### Added

- The frame is four tiers: the transcript (with the banner inside it, so it
  scrolls away and a thin scrollbar appears only when the page overflows), a
  one-line status row above the composer, a composer that grows with what is
  typed up to 40% of the height, and a single footer line — cwd and branch on
  the left, model, mode and tokens on the right, session id at the edge. Keys
  moved into `/help`, where a reader looks for them.
- A turn renders as a tree. `▾ Đã chạy 2 lệnh, đã suy nghĩ` opens onto
  `│ ▾ Suy nghĩ`, `│ ▾ edit …` and `│ ▾ bash ls /nope`, each hanging its output
  under `│ │` / `│ └`, with `✗` on the first line of a failure. The group and
  every item fold on their own — by click or `Ctrl+E`.
- Drag a selection over the transcript and it is copied on release, through the
  platform's clipboard helper or OSC 52 when there is none. The selection is
  painted by the app because the app reports the mouse; `Shift+drag` still
  selects with the terminal's own highlight.
- Transient provider failures are retried: a transport error, or HTTP `429` /
  `500` / `502` / `503` / `504`, is re-sent with exponential backoff and jitter,
  honoring `Retry-After`. `400` / `401` / `403` / `404` / `422` are never
  retried, and neither is a header timeout.
- `referer` and `title` in a provider profile send `HTTP-Referer` and `X-Title`,
  for proxies that ask for attribution (OpenRouter).
- Provider-specific fields on a tool call survive the turn: Gemini's
  `extra_content.google.thought_signature` is kept on the call and echoed back
  on the assistant message instead of the next request failing with
  `400 Function call is missing a thought_signature`.

### Changed

- The composer border carries no path: the cwd and branch live in the footer, so
  the box is just a box.
- An approval request takes the composer's slot instead of a popup over the
  middle of the transcript.

### Fixed

- Tool-call markup is recovered whatever the endpoint calls it: `|DSML|` with
  one bar, `｜｜DSML｜｜` with the bar doubled and a space, or plain XML
  (`<tool_call><function=read><parameter=path>` with the value on its own line).
  A block that cannot be parsed is swallowed rather than printed.
- Cancelling a turn drops the in-flight provider request instead of waiting for
  the endpoint to answer, so Ctrl+C returns immediately even on a stream that
  has gone quiet.
- A proxy that rejects `stream_options` is asked again without it, instead of the
  turn failing on a field the spec calls optional.
- Runs of blank lines collapse to one, so a turn no longer opens holes between
  its parts, and the mouse asks for SGR reports on Windows, where crossterm's
  capture only sets the console mode.

## [0.2.2] - 2026-12-18

A display pass over the terminal UI, and one provider fix found while using it.

### Added

- Transcript scrollback: the mouse wheel (three lines a notch), PgUp/PgDn,
  Ctrl+U/Ctrl+D, Shift+Up/Down (or plain Up/Down while the input is empty),
  Home for the top and End for the tail. The view follows new output until
  the reader scrolls away, then holds its place, and the status line says
  which it is doing.
- Minimal Markdown in assistant replies: headings, `**bold**`, inline code,
  fenced blocks with a left bar, and lists. The markers are rendered rather
  than printed.

### Changed

- The transcript is a semantic model rendered at draw time and wrapped to
  the real terminal width, instead of pre-built lines that were cut off at
  the right edge. Continuations line up under their marker, the wrapped line
  count is what the scroll keys use, and a blank line separates each user
  turn from the reply that follows.
- Tool lines read as one line of intent: the argument that matters (command,
  pattern or path) instead of the raw JSON object. The result is indented
  under the call, keeps its first two lines and says `… (+N dòng)` for the
  rest, cut at a word boundary.
- One ocean palette across the transcript: bright user turns, ice-white
  replies, cyan tool names, muted reasoning, soft green and red results.

### Fixed

- Tool calls that a provider leaks as markup in `content` instead of a
  `tool_calls` array are recovered by `aivora-provider`, for streaming and
  non-streaming responses. Both separator spellings are accepted (the
  full-width bar and ASCII bars). Each `invoke` becomes a real call with a
  synthesized id and arguments built from its `parameter` children —
  `string="true"` stays a string, anything else is parsed as JSON — and
  `finish_reason` reports `tool_calls`, so the turn runs the tool loop as
  usual. The markup never reaches a surface; a truncated block salvages the
  invokes that did complete and is otherwise dropped.
- Tabs in streamed text pushed it past the measured width and broke the
  column alignment; they are expanded before wrapping.
- The tool marker ran into its tool name on terminals that draw the gear two
  columns wide.

## [0.2.1] - 2026-12-18

Streaming fixes for the terminal UI, found while using 0.2.0.

### Added

- Transcript scrollback: PgUp/PgDn move through the session, End returns
  to the live tail, and the status line shows how far back you are.

### Fixed

- Reasoning streamed as one line per fragment, so a thought arrived cut
  into a stack of short lines instead of one block. Reply and reasoning
  now share the same rule: consecutive deltas append to the block already
  open, and switching between them starts a new one.
- Reasoning deltas were trimmed one by one, which welded neighbouring
  words together once the fragments were joined.

## [0.2.0] - 2026-12-18

Closes the M3.5 protocol and async-backend gate: surfaces now drive the
core through one contract, a turn is one settled outcome, and cancelling
it no longer means dropping a future. Process, hook and storage handling
was hardened in the same pass. This is not M3: there is no OS-level
sandbox yet, so the milestone mapping in `BUILD-PLAN.md` still stands.

### Added

- Full-screen terminal UI (`aivora-tui`): live transcript with streamed
  text and reasoning, tool cards, a usage footer, a splash, slash
  commands, and an approval popup. Ctrl+C cancels a running turn and only
  leaves the app when idle; a second Ctrl+C always leaves.
- `aivora-backend`: the contract every surface drives — `prompt`,
  `subscribe`, `cancel`, `resolve_interaction`, `is_busy`, `steer`,
  `shutdown` — plus `Host`, turn handles and outcomes, and a cancellation
  token that wakes waiters instead of being polled. It depends on
  `aivora-protocol` only, so a daemon client can link it without the
  agent, the store or a UI.
- A provider profile can carry its own `api_key`, so several providers
  work with no environment variable at all. An env var named by
  `api_key_env` still wins when it is set and non-empty.
- `ClientCommand` and `ApprovalOutcome` serialize as internally tagged
  JSON, and `PromptRequest` carries the prompt payload, so the in-process
  path and a future wire client speak the same shapes.

### Changed

- Every surface — print, REPL and TUI — drives the core through
  `AgentBackend`. `aivora-runtime` owns the agent, transcript, recorder
  and hooks for a turn and publishes its events on a broadcast stream;
  no surface calls the agent directly any more.
- Approvals are asynchronous: the core emits `InteractionRequested`, the
  surface answers through `resolve_interaction`, and the turn keeps
  running (and cancellable) while the prompt is on screen.
- Stop reasons are typed. A turn that hits the tool-round cap now reports
  `max_turn_requests` instead of `max_rounds`, the protocol's canonical
  spelling; `max_rounds` is still accepted on read.
- Windows: a shell command starts suspended, is placed in a job object
  with `KILL_ON_JOB_CLOSE` before it runs an instruction, and is then
  resumed. A failure at any of those steps is reported rather than
  swallowed.
- Command hooks keep at most 64 KB per stream and drain the rest, run in
  their own process group or job object, are killed as a tree on timeout
  and on cancel, and no longer hold a Tokio worker while they run.
- The gate resolves paths against the session's cwd instead of the process
  cwd, including workspace-root discovery and the shell's
  cwd-shadowing check.
- A second event row for the same `(session, seq)` is now a conflict
  rather than a silent overwrite, and every failed store, telemetry or
  lease write is reported instead of dropped.
- Streaming reply deltas append to the block already on screen instead
  of opening one `●` line per fragment.

### Fixed

- Ctrl+C while an approval prompt was open did not cancel the turn.
- A cancelled turn could leave an assistant message whose tool calls had
  no results, which a strict provider rejects on the next request.
- `interaction_resolved` was emitted for tool calls that were never asked
  about, so request/response counting drifted.
- A hook command that printed without end could hang the CLI.
- A `bash` grandchild could escape the job and outlive a cancel on
  Windows.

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

[Unreleased]: https://github.com/AivoraLab/aivora-code/compare/v0.3.3...HEAD
[0.3.3]: https://github.com/AivoraLab/aivora-code/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/AivoraLab/aivora-code/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/AivoraLab/aivora-code/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/AivoraLab/aivora-code/compare/v0.2.4...v0.3.0
[0.2.4]: https://github.com/AivoraLab/aivora-code/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/AivoraLab/aivora-code/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/AivoraLab/aivora-code/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/AivoraLab/aivora-code/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/AivoraLab/aivora-code/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/AivoraLab/aivora-code/releases/tag/v0.1.0
