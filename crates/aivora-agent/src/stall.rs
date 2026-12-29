//! Noticing a turn that stopped before the work was done, and nudging it on.
//!
//! A model can end a turn with the task half finished in ways that read as
//! finished: it asks the user a question, it ends on a command whose own status
//! was a failure, it writes a file and never runs it once. Nothing in the turn
//! loop used to object, so the answer sat there with the work still open.
//!
//! The check lives in this crate and not in a surface's driver because the turn
//! loop is what every surface shares: print mode, the line REPL and the full
//! screen get the same answer without three copies of it.
//!
//! A nudge is one more user turn carrying [`STALL_NUDGE`]. Two budgets cap it,
//! and between them they are the whole difference between a nudge and a loop:
//!
//! * [`MAX_STALL_NUDGES`] for a turn that asked, gave up, or ended on a failed
//!   command or write, and [`MAX_STALL_NUDGES_CEILING`] as the most any caller
//!   may ask for;
//! * [`MAX_UNVERIFIED_NUDGES`] for the one reason that is about proof rather
//!   than about words: a turn that changed a file and ran no check afterwards.
//!   When those are spent the run ends as it stands, with a notice saying the
//!   work was left unverified — a reader who is told that can judge the answer,
//!   and a model asked a fourth time is not going to check anything.
//!
//! Both budgets belong to the session and not to the request: built per request
//! they would start again at zero every time the user typed, which is how a
//! model that never checks its work gets nudged for ever. So [`StallNudge`] is
//! built once, by the session, and retuned when the request changes. A surface
//! driver that keeps a nudge loop of its own on top of this one spends the
//! budget twice, so the loop here is meant to be the only one.
//!
//! Four rules keep a turn that did its job from being nudged at all, because an
//! extra model call for finished work spends the user's tokens on nothing:
//!
//! * only a call that actually ran counts. A write the gate refused, or one a
//!   hook blocked, is a decision somebody already made — pushing the model past
//!   it would be worse than the early stop this module exists to fix;
//! * a write followed by "done" is a stall only when the request asked for the
//!   work to be checked ([`asks_for_verification`]), because a request to change
//!   something and stop was never a request to run anything;
//! * a check is a command that checks ([`is_check_command`]), not any command a
//!   `shell` call happens to run, and it only counts when it ran after the last
//!   write and its own exit was zero. `ls`, `cat` and `git status` prove nothing
//!   about an edit, `cargo test || true` reports the `true`, and a check from
//!   before the edit is a fact about the old file;
//! * a turn whose writes are all documentation is not asked for a check at all
//!   (`is_documentation`). There is no test for a README: `.md`, `.txt` and
//!   `.rst` files, and anything under a `docs` directory, are read rather than
//!   run. The reading is per file — one file that is not documentation in the
//!   same turn puts this rule back for that turn.
//!
//! A fifth rule is not about the turn but about who is reading it. A question at
//! the end of an answer is a stall only when nobody can answer it: in a run
//! somebody is typing into, the model asking before it deletes a branch is the
//! turn working, and nudging it says the opposite. So the nudge is told which
//! kind of run it belongs to ([`StallNudge::with_interactive`]), and only the
//! question half of a turn's closing words is excused — a turn that gives up, or
//! changes a file and stops without checking it, is nudged in both kinds of run.

use aivora_gate::{classify_tool, split_segments_for, ShellKind, ToolKind};

/// How many times one run is nudged on. Two: enough to pick up a turn that
/// stopped to ask and the one after it that stopped without checking, not enough
/// to keep a model in a loop it cannot leave.
pub const MAX_STALL_NUDGES: usize = 2;

/// The ceiling on what a caller may ask for. Four: a run that has been nudged
/// four times is not stalled any more, it is being kept alive by the budget, and
/// a caller asking for more than this is asking for a loop. The request is
/// clamped rather than obeyed, so no setting can turn this into one.
pub const MAX_STALL_NUDGES_CEILING: usize = 4;

/// How many times one session is nudged on for a turn that changed a file and
/// never ran a check after it. Three, on its own budget and not folded into
/// [`MAX_STALL_NUDGES`], because it answers a different question: that one asks
/// whether the turn said something it should not have stopped at, this one
/// whether the work was ever proved. Three tries is enough for a model to run
/// the check the nudge names; a fourth is a loop with a bill attached, so the
/// run ends there and a notice says the work is unverified.
pub const MAX_UNVERIFIED_NUDGES: usize = 3;

/// Why a turn that changed a file and ran no check afterwards is worth one more.
/// A constant because [`StallNudge`] has to recognise it to spend the right
/// budget: it is the one reason that can run out before the run does.
const UNVERIFIED: &str =
    "the request asked for a check, and no check has passed since the last write";

/// What a nudged turn is started with: one user message saying what a turn that
/// stopped short left open, and that the decision belongs to the model.
///
/// Its words are the same for every surface, and they mean something different
/// in each: a run nobody is watching reads "take the decision that is still open
/// yourself" as the only way forward, while a run with a reader would rather be
/// asked. That is why a question does not earn this nudge in an interactive run
/// (see [`StallNudge::with_interactive`]) but does in a headless one: the text
/// can be shared, the decision to send it cannot.
pub const STALL_NUDGE: &str =
    "Continue: this turn ended with the task unfinished. Take the decision that is still \
    open yourself instead of asking for it, keep going, and finish the work. If you changed \
    files, run the command that proves they work and report what it actually printed. Stop \
    only when the task is done or every reasonable approach has been tried, and say what you \
    tried.";

/// One-word markers of a turn that left the decision to whoever is reading: an
/// offer of a choice, a question about how to proceed, a request for the missing
/// detail, a permission the model will not grant itself.
///
/// In a run driven from a script every one of these is a stall, and the nudge
/// exists to say nobody is coming. In a run with a reader they are the turn
/// asking the one question that has an answer.
const ASK_MARKERS: [&str; 13] = [
    "would you like me to",
    "should i ",
    "shall i ",
    "let me know",
    "please confirm",
    "please clarify",
    "need more information",
    "need more detail",
    "requires your approval",
    "needs your decision",
    "policy change",
    "up to you",
    "waiting for",
];

/// One-word markers of a turn that stopped because it could not go on: a
/// refusal, not a question.
///
/// These stay a stall in both kinds of run. A reader can answer "which crate did
/// you mean" in one line; nobody can answer "I cannot proceed" without knowing
/// what the model would have needed, and a nudge asking it to try is the only
/// reply that moves the work.
const GIVE_UP_MARKERS: [&str; 4] = [
    "i cannot proceed",
    "i can't proceed",
    "unable to proceed",
    "i cannot continue",
];

/// Words in a request that ask for the work to be checked afterwards. A request
/// without one is a request to change something and stop, which is exactly the
/// turn that must not be nudged: it was never asked to run anything.
///
/// The Vietnamese entries are what the same instruction looks like in the user's
/// own language, and each is matched as a whole word so `kiểm tra` cannot be
/// found inside a longer one.
const VERIFICATION_WORDS: [&str; 11] = [
    "test",
    "tests",
    "build",
    "run",
    "verify",
    "check",
    "lint",
    "chạy",
    "kiểm tra",
    "thử",
    "biên dịch",
];

/// Whether `request` asks for the work to be checked: a word that names running
/// something, anywhere in it.
pub fn asks_for_verification(request: &str) -> bool {
    let lowered = request.to_lowercase();
    VERIFICATION_WORDS
        .iter()
        .any(|word| contains_word(&lowered, word))
}

/// Whether `text` holds `word` as a word of its own: `run` is one in "run the
/// tests" and not one in "truncated", and `kiểm tra` is one in a Vietnamese
/// sentence because the space inside it is part of the word.
fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let after = text[index + word.len()..].chars().next();
        let joins = |character: char| character.is_alphanumeric() || character == '_';
        !before.is_some_and(joins) && !after.is_some_and(joins)
    })
}

/// One tool call of a turn, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallRecord {
    name: String,
    outcome: CallOutcome,
    /// The command line a `shell` call ran, when the caller had one to give.
    /// The status alone cannot say whether what ran was a check: `ls` and
    /// `cargo test` both exit zero.
    command: Option<String>,
    /// The files a write call named, when the caller had them to give. The
    /// status alone cannot say what a write changed, and a README is not a file
    /// a command can prove: see `is_documentation`.
    ///
    /// A call that wrote nothing has none, and so does a write whose arguments
    /// do not name its files — a patch, a copy or a move. A file nobody named is
    /// not
    /// documentation, because calling it prose would exempt work nobody looked
    /// at, so [`TurnSignals::wrote_without_verifying`] falls back to asking for a
    /// check.
    paths: Option<Vec<String>>,
}

impl CallRecord {
    /// Whether this call was a real check and its own exit was zero: the only
    /// thing a turn can show that a change works.
    fn check_passed(&self) -> bool {
        self.outcome == CallOutcome::Passed && self.command.as_deref().is_some_and(is_check_command)
    }

    /// Whether every file this call wrote is documentation: prose, which no
    /// command proves.
    fn wrote_only_documentation(&self) -> bool {
        self.paths.as_deref().is_some_and(|paths| {
            !paths.is_empty() && paths.iter().all(|path| is_documentation(path))
        })
    }
}

/// How a call ended, as far as a nudge is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallOutcome {
    /// Answered, and nothing in the answer says it failed.
    Passed,
    /// A command whose own status was not success, or one that ran out of time.
    Failed,
}

/// What one turn left behind, as far as the nudge cares: its final text and the
/// calls it actually ran, in call order.
///
/// A call that was refused, blocked or cut off never reaches this record: the
/// turn is judged on what it did, not on what it was not allowed to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnSignals {
    text: String,
    calls: Vec<CallRecord>,
    /// The request the *run* was started with, not the nudge that may have
    /// replaced it: a nudge says "run the command that proves it works", and
    /// reading that back would make every turn look like it asked for a check.
    asked_for_verification: bool,
}

impl TurnSignals {
    /// Signals for a run started by `request`, with nothing observed yet.
    pub fn for_request(request: &str) -> Self {
        Self {
            asked_for_verification: asks_for_verification(request),
            ..Self::default()
        }
    }

    /// Signals for the turn after this one, in the same run.
    ///
    /// The request is not re-read, so a follow-up turn carries the flag of the
    /// request the run began with; a turn driven by [`STALL_NUDGE`] therefore
    /// cannot make itself look like a request for a check.
    pub fn next_turn(&self) -> Self {
        Self {
            asked_for_verification: self.asked_for_verification,
            ..Self::default()
        }
    }

    /// Note the text the turn ended with. The last call wins, which is what the
    /// surface shows.
    pub fn note_text(&mut self, text: &str) {
        self.text = text.to_string();
    }

    /// Note one call the turn actually ran, with what it answered.
    ///
    /// `command` is the line a `shell` call ran, and `None` for everything
    /// else. A command nobody recorded is not a check: the gate reads it to
    /// decide whether the work was proved at all, and guessing from the exit
    /// code is the mistake this module exists to stop making.
    ///
    /// `paths` is the same for a write: the files it named, and `None` for
    /// everything else. A write nobody recorded that way is not documentation,
    /// so the turn is asked for a check like any other — the safe direction, and
    /// the one a caller that knows nothing about writes gets.
    pub fn note_call(
        &mut self,
        name: &str,
        ok: bool,
        output: &str,
        command: Option<&str>,
        paths: Option<&[String]>,
    ) {
        self.calls.push(CallRecord {
            name: name.to_string(),
            outcome: outcome_of_result(name, ok, output),
            command: command.map(str::to_string),
            paths: paths.map(<[String]>::to_vec),
        });
    }

    /// Whether the final text asks whoever is reading something: a question at
    /// the end, or one of the ways a turn offers a choice instead of making it.
    ///
    /// Only the end of an answer is a question. A `?` in the middle of a
    /// sentence is prose — `is_ok?` is a name — and a turn that answered and
    /// then explained itself has asked nothing.
    pub fn asks_the_reader(&self) -> bool {
        let text = self.text.trim();
        if text.is_empty() {
            return false;
        }
        if text.ends_with('?') {
            return true;
        }
        let lowered = text.to_lowercase();
        ASK_MARKERS.iter().any(|marker| lowered.contains(marker))
    }

    /// Whether the final text is the turn saying it cannot go on.
    ///
    /// Kept apart from [`Self::asks_the_reader`] because the two are answered
    /// differently when somebody is reading: a question is a turn that worked,
    /// and a refusal is a turn that stopped.
    pub fn gives_up(&self) -> bool {
        let text = self.text.trim();
        if text.is_empty() {
            return false;
        }
        let lowered = text.to_lowercase();
        GIVE_UP_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
    }

    /// Whether the final text leaves a decision to somebody else: a question, or
    /// the claim that it cannot go on.
    pub fn asks_or_gives_up(&self) -> bool {
        self.asks_the_reader() || self.gives_up()
    }

    /// Whether the last command the turn ran failed and nothing ran after it.
    ///
    /// A command that failed is the clearest sign of a turn that stopped on a
    /// problem rather than finishing: the failure is right there in the output
    /// the model read, and a turn that ends there has left the fix undone.
    pub fn last_command_failed(&self) -> bool {
        let Some(index) = self
            .calls
            .iter()
            .rposition(|call| is_verification_call(&call.name))
        else {
            return false;
        };
        self.calls[index].outcome == CallOutcome::Failed
    }

    /// Whether the last write the turn ran failed and nothing succeeded after it.
    pub fn last_write_failed(&self) -> bool {
        let Some(index) = self
            .calls
            .iter()
            .rposition(|call| is_write_tool(&call.name))
        else {
            return false;
        };
        // Only the last write counts: a failure the turn then fixed is a turn
        // that worked, and it is not worth another model call to say so.
        self.calls[index].outcome == CallOutcome::Failed
    }

    /// Whether the turn changed something on disk and never showed that the
    /// change works: no check ran after the last write that succeeded, or none
    /// of the checks that ran exited zero.
    ///
    /// Four things are what makes this mean something:
    ///
    /// * only a write that actually happened starts the clock. A refused or
    ///   failed write left nothing to check, and [`Self::last_write_failed`]
    ///   is the reason that covers it;
    /// * only a command that checks counts — see [`is_check_command`]. `ls`,
    ///   `cat`, `git status` and `curl` read; they do not prove;
    /// * the check has to be later than the write and has to have exited zero,
    ///   so a green run from before the edit and a `cargo test || true` after it
    ///   are both silence;
    /// * a turn whose writes are all documentation never reaches this question:
    ///   there is no test for a README, so `wrote_only_documentation`
    ///   settles it first.
    pub fn wrote_without_verifying(&self) -> bool {
        if self.wrote_only_documentation() {
            return false;
        }
        let Some(last_write) = self
            .calls
            .iter()
            .rposition(|call| is_write_tool(&call.name) && call.outcome == CallOutcome::Passed)
        else {
            return false;
        };
        match self.calls.iter().rposition(CallRecord::check_passed) {
            Some(last_check) => last_check < last_write,
            None => true,
        }
    }

    /// Whether every file the turn wrote is documentation, so that a check is a
    /// question nobody asked: there is no test for a README.
    ///
    /// The reading is per file and not per turn. One file that is not
    /// documentation puts the ordinary rule back for the whole turn, so a turn
    /// that wrote a guide beside a module is asked for a check like any other;
    /// and a write whose files nobody recorded is not documentation either, so
    /// the answer fails towards asking rather than towards silence.
    fn wrote_only_documentation(&self) -> bool {
        let mut wrote = false;
        for call in &self.calls {
            if !is_write_tool(&call.name) || call.outcome != CallOutcome::Passed {
                continue;
            }
            if !call.wrote_only_documentation() {
                return false;
            }
            wrote = true;
        }
        wrote
    }

    /// Why this turn is worth one more, or `None` when it finished.
    ///
    /// The reasons are all signs of a turn that stopped with something open. The
    /// first is not, when `interactive`: a turn that ended by asking the reader
    /// something is a turn that ended where it should, because the answer it
    /// wants is one keystroke away and no model call can produce it. A turn that
    /// gives up is a stall in both kinds of run — nobody can answer a refusal —
    /// and so is the last reason, which also requires that the request asked for
    /// a check, so a turn told to write a file and stop is left alone.
    pub fn needs_another_turn(&self, interactive: bool) -> Option<&'static str> {
        if self.asks_the_reader() && !interactive {
            return Some("the turn asked the user something, and the run has to answer it itself");
        }
        if self.gives_up() {
            return Some("the turn said it could not go on, and left the work where it stopped");
        }
        if self.last_command_failed() {
            return Some("the turn's last command exited non-zero, and nothing ran after it");
        }
        if self.last_write_failed() {
            return Some("the turn's last write failed, and nothing was written after it");
        }
        if self.asked_for_verification && self.wrote_without_verifying() {
            return Some(UNVERIFIED);
        }
        None
    }
}

/// How one tool result reads: a command's own status is the truth for `shell`,
/// and everything else has to be taken at its `ok`.
fn outcome_of_result(name: &str, ok: bool, output: &str) -> CallOutcome {
    if is_verification_call(name) {
        if shell_timed_out(output) {
            return CallOutcome::Failed;
        }
        if let Some(code) = shell_exit_code(output) {
            return if code == 0 {
                CallOutcome::Passed
            } else {
                CallOutcome::Failed
            };
        }
    }
    if ok {
        CallOutcome::Passed
    } else {
        CallOutcome::Failed
    }
}

/// The status a `shell` result ends with, when it carries one.
fn shell_exit_code(output: &str) -> Option<i32> {
    let tail = output.trim_end();
    let start = tail.rfind("[exit ")?;
    let rest = tail[start + "[exit ".len()..].strip_suffix(']')?;
    rest.trim().parse().ok()
}

/// Whether a `shell` result is the notice a command that outlived its timeout
/// leaves behind. Such a command is still running, which is not a check that
/// passed.
fn shell_timed_out(output: &str) -> bool {
    output.trim_start().starts_with("[timeout after ")
}

/// Whether a call changes something on disk. The gate's classification is used
/// rather than a list here, so an alias or a tool added later is judged the same
/// way the gate judges it.
fn is_write_tool(name: &str) -> bool {
    matches!(
        classify_tool(name),
        ToolKind::Write | ToolKind::Delete | ToolKind::Move
    )
}

/// Whether a call runs a command at all. `shell` is the only tool that does, so
/// it is the only call whose status is a command's — whether that command was a
/// check is [`is_check_command`]'s question, not this one's.
fn is_verification_call(name: &str) -> bool {
    matches!(classify_tool(name), ToolKind::Bash)
}

// ---------------------------------------------------------------------------
// What counts as documentation
// ---------------------------------------------------------------------------

/// Whether `path` is documentation: a `.md`, `.txt` or `.rst` file, or a file
/// under a `docs` directory.
///
/// Documentation is the one kind of work no command proves. A README is read,
/// `cargo test` says nothing about it, and a turn that was asked to run a check
/// and only wrote one finished where it stopped.
///
/// Three readings are deliberate:
///
/// * the extension is matched without case, because `README.MD` is the same file
///   as `README.md` on the file system that wrote it;
/// * the directory is read per component, so `docs/guide.md` and
///   `crates/aivora-agent/docs/notes.rs` are both documentation while `doc` and
///   `documentation` are neither — a word is not a directory name;
/// * a file *named* `docs` has no directory component called `docs`, so the path
///   `docs` is code as far as this rule reads, and so is `src/docs`.
fn is_documentation(path: &str) -> bool {
    // Both separators: a path from a Windows tool and one from a POSIX one name
    // the same file here, and the gate runs on both.
    let normalised = path.trim().replace('\\', "/");
    let mut parts: Vec<&str> = normalised
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    // A path that ends in a separator names a directory, so every component of it
    // is a directory and there is no file name to read an extension from.
    let file = if normalised.ends_with('/') {
        None
    } else {
        parts.pop()
    };
    if parts.iter().any(|part| part.eq_ignore_ascii_case("docs")) {
        return true;
    }
    let Some(file) = file else {
        return false;
    };
    let Some((_, extension)) = file.rsplit_once('.') else {
        return false;
    };
    matches!(extension.to_lowercase().as_str(), "md" | "txt" | "rst")
}

// ---------------------------------------------------------------------------
// What counts as a check
// ---------------------------------------------------------------------------

/// The commands that prove the work works: a program and the argument prefix
/// that makes it a check. Adding one is one line.
///
/// The list is deliberately short and about checking, not about running. A
/// command that *changes* something is not on it even when it exits zero —
/// `cargo fmt` rewrites the files, `cargo run` runs the app, `make` builds
/// whatever the first target is — and neither is a command that only reads.
/// An empty prefix is a checker with no subcommand, so `pytest` and `eslint` are
/// the program alone while `cargo` needs `test` beside it.
const CHECKS: &[(&str, &[&str])] = &[
    ("cargo", &["test"]),
    ("cargo", &["nextest", "run"]),
    ("cargo", &["check"]),
    ("cargo", &["clippy"]),
    ("cargo", &["build"]),
    // `cargo fmt` rewrites the files; only the check form is proof.
    ("cargo", &["fmt", "--check"]),
    ("pytest", &[]),
    ("python", &["-m", "pytest"]),
    ("python", &["-m", "mypy"]),
    ("python", &["-m", "ruff"]),
    ("python", &["-m", "unittest"]),
    ("python3", &["-m", "pytest"]),
    ("python3", &["-m", "mypy"]),
    ("npm", &["test"]),
    // A project script: whatever the repository decided is its check, and `*` is
    // "one more word", so a bare `npm run` — which prints the list and exits zero
    // — is not one.
    ("npm", &["run", "*"]),
    ("npx", &["tsc"]),
    ("tsc", &[]),
    ("go", &["test"]),
    ("go", &["build"]),
    ("go", &["vet"]),
    ("dotnet", &["test"]),
    ("dotnet", &["build"]),
    ("mvn", &["test"]),
    ("gradle", &["test"]),
    ("gradlew", &["test"]),
    ("make", &["test"]),
    ("ruff", &["check"]),
    ("ruff", &["format", "--check"]),
    ("eslint", &[]),
    ("mypy", &[]),
];

/// Whether `line` is a check whose own exit status the tool's `[exit N]` is.
///
/// Two things have to be true, and neither is about the exit code, which is the
/// reason a green `ls` and a green `cargo test || true` used to look alike:
///
/// * the last command the line runs has to be a known checker in a known form,
///   because that is the status the shell reports. Everything the separated
///   forms do — `cargo test || true`, `cargo test; echo done`, `cargo test;
///   exit 0` — puts something that cannot check at the end of the line, and
///   `cargo test | tail -20` puts a pipeline there whose status is `tail`'s;
/// * the exception is a pipeline under `pipefail`, where the shell does report
///   the first stage's failure. Then the first stage may be the checker: the
///   line said plainly that it wanted every stage's status.
///
/// The line is read as both shells read it, so a command that is a check under
/// one dialect and not the other is not proof under either.
fn is_check_command(line: &str) -> bool {
    let line = without_descriptor_redirects(line);
    check_under(&line, ShellKind::Sh) && check_under(&line, ShellKind::Cmd)
}

/// `line` with the `&` of a file-descriptor redirection taken out: `2>&1` reads
/// as `2>1`, and `&>log` as `>log`.
///
/// The gate's splitter splits on `&` because a `&` ends a command, and a
/// descriptor is the one place the two are different things: `cargo test 2>&1`
/// is one command whose status is the tests', not a `cargo test` followed by a
/// `1`. Only an `&` beside a `>` goes, so `&&`, a background `&` and everything
/// a pipeline is made of are left exactly as they were.
fn without_descriptor_redirects(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let descriptor = c == '&'
            && !matches!(chars.peek(), Some('&'))
            && (out.ends_with('>') || matches!(chars.peek(), Some('>')));
        if !descriptor {
            out.push(c);
        }
    }
    out
}

/// [`is_check_command`] for one dialect.
fn check_under(line: &str, kind: ShellKind) -> bool {
    let (start, group) = last_group(line, kind);
    match group.as_slice() {
        // Nothing to run, or a line that could not be read back out of itself.
        [] => false,
        // One command: its own status is the line's.
        [only] => segment_is_check(only),
        // A pipeline: `tail`'s status is the line's, unless pipefail was turned
        // on before it, in which case the check's own failure still shows.
        [first, ..] => sets_pipefail_before(line, start, kind) && segment_is_check(first),
    }
}

/// How two segments of one line are joined, or how the last one is left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Break {
    /// `|`: the statuses of the two are one pipeline, reported by the last.
    Pipe,
    /// `;`, `&&`, `||`, `&` or a newline: the second command's status replaces
    /// the first one's, and a trailing `&` or `|` leaves no status at all.
    Chain,
    /// Nothing follows: the segment's own status is the line's.
    End,
}

/// The segments of `line` for `kind`, each with the break after it.
///
/// The gate owns the hard half — where a separator is hidden by quoting — so
/// nothing here parses a command line a second time: this asks the gate's own
/// splitter for the segments and then finds each one in the line to see what
/// separated it from the next. The splitter only trims and drops empty
/// segments, so every one of them is a slice of the line, in order.
fn segments_with_breaks(line: &str, kind: ShellKind) -> Vec<(String, Break)> {
    let segments = split_segments_for(line, kind);
    let mut spans: Vec<(usize, usize, String)> = Vec::with_capacity(segments.len());
    let mut cursor = 0;
    for segment in segments {
        let Some(offset) = line[cursor..].find(segment.as_str()) else {
            // Unreachable for a splitter that only trims; an unreadable line is
            // not proof of anything.
            return Vec::new();
        };
        let start = cursor + offset;
        let end = start + segment.len();
        spans.push((start, end, segment));
        cursor = end;
    }
    let mut parts = Vec::with_capacity(spans.len());
    for (index, (_, end, segment)) in spans.iter().enumerate() {
        let brk = match spans.get(index + 1) {
            Some((next_start, _, _)) => break_between(&line[*end..*next_start]),
            None => trailing_break(&line[*end..]),
        };
        parts.push((segment.clone(), brk));
    }
    parts
}

/// How two segments are joined, read from what the splitter left between them:
/// separators and whitespace, nothing else.
fn break_between(gap: &str) -> Break {
    if gap.contains('|') && !gap.contains("||") {
        Break::Pipe
    } else {
        Break::Chain
    }
}

/// What follows the last segment. `;` and a newline leave the status alone —
/// nothing ran after the command — while a bare `&` or an unfinished `|` hands
/// the line to the background, and what the shell reports then is not the
/// command's.
fn trailing_break(tail: &str) -> Break {
    let backgrounded = (tail.contains('&') && !tail.contains("&&"))
        || (tail.contains('|') && !tail.contains("||"));
    if backgrounded {
        Break::Chain
    } else {
        Break::End
    }
}

/// The last group of pipe-joined segments of `line`, with the index of the first
/// of them: the commands whose status the line's own exit code ends up being.
fn last_group(line: &str, kind: ShellKind) -> (usize, Vec<String>) {
    let parts = segments_with_breaks(line, kind);
    let mut start = 0;
    for (index, (_, brk)) in parts.iter().enumerate() {
        if *brk == Break::Chain {
            start = index + 1;
        }
    }
    let group = parts[start..].iter().map(|(one, _)| one.clone()).collect();
    (start, group)
}

/// Whether the line turned on `pipefail` before the segment at `before`.
fn sets_pipefail_before(line: &str, before: usize, kind: ShellKind) -> bool {
    split_segments_for(line, kind)
        .iter()
        .take(before)
        .any(|segment| sets_pipefail(segment))
}

/// Whether one segment is the shell being told to report a pipeline's first
/// stage too: `set -o pipefail`, `set -euo pipefail`, `bash -o pipefail -c ...`.
fn sets_pipefail(segment: &str) -> bool {
    let words = words_of(segment);
    let Some(program) = words.first() else {
        return false;
    };
    let program = program_name(program);
    let shell = ["set", "bash", "sh", "zsh", "dash"].contains(&program.as_str());
    shell && words.iter().any(|word| word == "pipefail")
}

/// Whether one segment runs a check: a known checker and a known form, after any
/// `NAME=value` the shell was handed for it.
fn segment_is_check(segment: &str) -> bool {
    let words = words_of(segment);
    let mut words = words.iter().skip_while(|word| is_env_assignment(word));
    let Some(program) = words.next() else {
        return false;
    };
    let program = program_name(program);
    let mut arguments: Vec<String> = words.map(|word| word.to_lowercase()).collect();
    // A rustup toolchain override sits between the program and its subcommand:
    // `cargo +stable test` runs the check with the toolchain the lockfile says.
    if let Some((first, rest)) = arguments.split_first() {
        if first.starts_with('+') {
            arguments = rest.to_vec();
        }
    }
    CHECKS
        .iter()
        .any(|(name, prefix)| *name == program && matches_prefix(prefix, &arguments))
}

/// Whether `arguments` begins with `prefix`, where a `*` in the prefix means the
/// form needs at least one more word there (`npm run <script>`) and then accepts
/// anything.
fn matches_prefix(prefix: &[&str], arguments: &[String]) -> bool {
    for (index, want) in prefix.iter().enumerate() {
        if *want == "*" {
            return arguments.len() > index;
        }
        match arguments.get(index) {
            Some(got) if got == want => {}
            _ => return false,
        }
    }
    true
}

/// The words of one segment, with the quotes around a word dropped: enough to
/// name a program and the first of its arguments, which is all a check is read
/// for. Quoting inside a segment is the gate's business, not this one's.
fn words_of(segment: &str) -> Vec<String> {
    segment
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c| c == '"' || c == '\'' || c == '`')
                .to_string()
        })
        .filter(|word| !word.is_empty())
        .collect()
}

/// The program a word names: the bare name a `PATH` lookup would use, so
/// `./node_modules/.bin/tsc` and `tsc` are one checker, and so is the `cargo.exe`
/// a Windows shell would run.
fn program_name(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            return stem.to_string();
        }
    }
    name
}

/// Whether `word` is `NAME=value` in front of the program: a variable set for one
/// command, not the command itself.
fn is_env_assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// The nudge budgets of one session, why the last nudge was spent, and whether
/// the session has somebody reading it.
///
/// It is built once by the session and not once per request: a budget that
/// restarted every time the user typed is a budget that never runs out, and a
/// model that keeps ending turns without checking its work would be nudged for
/// as long as somebody kept typing. Two counters, because the two questions are
/// different — see [`MAX_STALL_NUDGES`] and [`MAX_UNVERIFIED_NUDGES`].
#[derive(Debug)]
pub struct StallNudge {
    /// How many nudges this session may spend on the reasons that are about what
    /// the turn said.
    max: usize,
    used: usize,
    /// The nudges spent asking for a check that proves the work, and how many
    /// there are.
    unverified_used: usize,
    unverified_max: usize,
    /// Whether the notice that the unverified-work budget is spent has been
    /// shown. It is shown once: a reader told once that the answer is unchecked
    /// has been told, and repeating it every turn is noise.
    notified: bool,
    reason: Option<&'static str>,
    /// Whether a person is reading this session as it goes and can type back,
    /// which is what makes a question at the end of a turn an answer rather than
    /// a stop. False by default: a caller that says nothing gets the behaviour a
    /// session nobody is watching needs, because a nudge spent on a finished
    /// interactive turn costs a model call, while a nudge withheld from a
    /// headless one leaves the work unfinished for good.
    interactive: bool,
}

/// How many nudges for an unproved change `max` allows: none when the caller
/// turned the mechanism off with `0`, [`MAX_UNVERIFIED_NUDGES`] otherwise, and
/// never more than the ceiling.
fn unverified_cap(max: usize) -> usize {
    if max == 0 {
        0
    } else {
        MAX_UNVERIFIED_NUDGES.min(MAX_STALL_NUDGES_CEILING)
    }
}

impl StallNudge {
    /// A budget of `max` nudges, at most [`MAX_STALL_NUDGES_CEILING`]. Zero turns
    /// the mechanism off, which is what a surface that would rather end a turn
    /// where the model ended it passes.
    pub fn new(max: usize) -> Self {
        let max = max.min(MAX_STALL_NUDGES_CEILING);
        Self {
            max,
            used: 0,
            unverified_used: 0,
            unverified_max: unverified_cap(max),
            notified: false,
            reason: None,
            interactive: false,
        }
    }

    /// Retune the budget for a session that already exists, keeping what it has
    /// spent: a surface sets [`Agent::stall_nudges`](crate::Agent::stall_nudges)
    /// after the agent is built, and a reset here would hand out a second budget
    /// for the same session.
    pub fn set_max(&mut self, max: usize) {
        self.max = max.min(MAX_STALL_NUDGES_CEILING);
        self.unverified_max = unverified_cap(self.max);
    }

    /// Say whether this session has a reader, for the one rule that depends on
    /// it: a turn that ends by asking the reader is not nudged.
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// [`Self::with_interactive`] for a session that already exists.
    pub fn set_interactive(&mut self, interactive: bool) {
        self.interactive = interactive;
    }

    /// Whether this run has somebody reading it.
    pub fn interactive(&self) -> bool {
        self.interactive
    }

    /// The message for the next turn, or `None` when this session is done.
    ///
    /// Only an ordinarily finished turn is worth continuing; the caller checks
    /// that before asking, so a failed, cancelled or capped turn never spends a
    /// nudge. Which budget the nudge comes out of is the reason's business: a
    /// turn that changed a file and proved nothing draws on the unverified-work
    /// budget, which is its own number and cannot be refilled by the user typing.
    pub fn next_message(&mut self, signals: &TurnSignals) -> Option<&'static str> {
        self.reason = None;
        let reason = signals.needs_another_turn(self.interactive)?;
        if reason == UNVERIFIED {
            if self.unverified_used >= self.unverified_max {
                return None;
            }
            self.unverified_used += 1;
        } else {
            if self.used >= self.max {
                return None;
            }
            self.used += 1;
        }
        self.reason = Some(reason);
        Some(STALL_NUDGE)
    }

    /// What a surface shows when the run ends because the nudges for a passing
    /// check are spent and the work is still unproved, or `None` when there is
    /// nothing to say.
    ///
    /// It is said once per session and it names the count, because the reader of
    /// an answer that was never checked is owed the fact rather than a turn that
    /// only looks finished. Nothing else ends a session this way: a turn that
    /// asked, gave up or failed is a different reason with a different budget.
    pub fn unverified_notice(&mut self, signals: &TurnSignals) -> Option<String> {
        if self.notified || self.unverified_max == 0 {
            return None;
        }
        if signals.needs_another_turn(self.interactive) != Some(UNVERIFIED) {
            return None;
        }
        if self.unverified_used < self.unverified_max {
            return None;
        }
        self.notified = true;
        Some(format!(
            "ending the run with the work unverified: {} of {} nudges asking for a check are \
             spent, so this turn ends without a passing check of anything it changed",
            self.unverified_used, self.unverified_max
        ))
    }

    /// Why the run is continuing, for the notice a surface shows.
    pub fn reason(&self) -> &'static str {
        self.reason.unwrap_or("")
    }

    /// How many nudges this session has spent, of either kind.
    pub fn used(&self) -> usize {
        self.used + self.unverified_used
    }

    /// How many nudges of the kind that is running this session may spend: the
    /// budget [`Self::reason`] draws on, and the run's own before a reason is
    /// known.
    pub fn max(&self) -> usize {
        match self.reason {
            Some(reason) if reason == UNVERIFIED => self.unverified_max,
            _ => self.max,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turn that ends by asking, with one call that ran.
    fn asking_turn() -> TurnSignals {
        let mut signals = TurnSignals::for_request("add the flag");
        signals.note_call("read_file", true, "the file", None, None);
        signals.note_text("Would you like me to run the tests?");
        signals
    }

    /// A turn that changed a file and ran the command that proves it.
    fn verified_turn() -> TurnSignals {
        let mut signals = TurnSignals::for_request("add the flag and run the tests");
        signals.note_call(
            "write_file",
            true,
            "wrote 12 bytes to src/lib.rs",
            None,
            None,
        );
        signals.note_call(
            "shell",
            true,
            "test result: ok\n[exit 0]\n",
            Some("cargo test"),
            None,
        );
        signals.note_text("Added the flag; `cargo test` printed 'test result: ok'.");
        signals
    }

    #[test]
    fn a_turn_that_asked_a_question_is_nudged_once() {
        let signals = asking_turn();
        assert!(signals.asks_or_gives_up());
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert_eq!(nudge.used(), 0, "nothing is spent before the turn ends");
        assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE));
        assert_eq!(nudge.used(), 1);
        assert!(nudge.reason().contains("asked the user"));
    }

    #[test]
    fn the_nudge_budget_ends_the_run_instead_of_looping() {
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        // A model that stalls every single time: the run still ends.
        let mut spent = 0;
        for _ in 0..10 {
            if nudge.next_message(&asking_turn()).is_none() {
                break;
            }
            spent += 1;
        }
        assert_eq!(spent, MAX_STALL_NUDGES, "the cap is the cap");
        assert!(
            nudge.next_message(&asking_turn()).is_none(),
            "past the cap the run keeps the answer it has"
        );
        assert_eq!(nudge.used(), MAX_STALL_NUDGES);

        // One counter for one run: a turn that stopped for another reason does
        // not get its own budget.
        let mut failed = TurnSignals::for_request("run the tests");
        failed.note_call(
            "shell",
            true,
            "error[E0308]
[exit 101]
",
            Some("cargo test"),
            None,
        );
        failed.note_text("The build printed an error.");
        assert!(
            failed.needs_another_turn(false).is_some(),
            "the reason is real"
        );
        assert!(
            nudge.next_message(&failed).is_none(),
            "and the budget is still spent"
        );
    }

    #[test]
    fn a_turn_that_finished_normally_is_not_nudged() {
        let signals = verified_turn();
        assert!(!signals.asks_or_gives_up());
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert!(nudge.next_message(&signals).is_none());
        assert_eq!(nudge.used(), 0, "a finished turn spends nothing");

        // A request that asked for nothing to be checked, satisfied by writing
        // a file and saying so, is a finished turn too.
        let mut quiet = TurnSignals::for_request("rename the module");
        quiet.note_call("edit_file", true, "patched", None, None);
        quiet.note_text("Renamed it.");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert!(nudge.next_message(&quiet).is_none());
        assert_eq!(nudge.used(), 0, "nothing was spent");
        assert_eq!(
            nudge.reason(),
            "",
            "no stale reason outlives a finished turn"
        );
    }

    #[test]
    fn the_phrases_that_hand_the_decision_back_are_recognised() {
        // Each of these is a turn that stopped to ask in its own words rather
        // than with a question mark, which is the half of the list a test on
        // `?` alone would never touch.
        for text in [
            "I cannot proceed without the schema dump.",
            "Applying that rule requires your approval.",
            "This needs your decision before I go on.",
            "Rewriting the module is a policy change.",
            "The next step is up to you.",
            "Waiting for your answer on the layout.",
            "Let me know which crate you meant.",
        ] {
            let mut signals = TurnSignals::for_request("go");
            signals.note_text(text);
            assert!(signals.asks_or_gives_up(), "{text}");
            assert_eq!(
                StallNudge::new(MAX_STALL_NUDGES).next_message(&signals),
                Some(STALL_NUDGE),
                "{text}"
            );
        }

        // A finished answer says none of them, whatever it quotes.
        let mut done = TurnSignals::for_request("go");
        done.note_text("Renamed `is_ok?` to `is_ok` and the tests pass.");
        assert!(!done.asks_or_gives_up());
    }

    #[test]
    fn a_question_mark_inside_the_answer_is_not_a_question_to_the_user() {
        // The turn ran the check it was asked for and answered: a `?` in the
        // middle of that is prose, and only the end of an answer is a question.
        let mut signals = TurnSignals::for_request("rename it and run the tests");
        signals.note_call("edit_file", true, "edited", None, None);
        signals.note_call(
            "shell",
            true,
            "test result: ok
[exit 0]
",
            Some("cargo test"),
            None,
        );
        signals.note_text("Renamed `is_ok?` to `is_ok` and the tests pass.");
        assert!(StallNudge::new(MAX_STALL_NUDGES)
            .next_message(&signals)
            .is_none());
    }

    #[test]
    fn a_budget_of_zero_turns_the_mechanism_off() {
        let mut nudge = StallNudge::new(0);
        assert!(nudge.next_message(&asking_turn()).is_none());
        assert_eq!(nudge.used(), 0);
    }

    #[test]
    fn no_budget_a_caller_asks_for_can_make_this_a_loop() {
        let mut nudge = StallNudge::new(usize::MAX);
        assert_eq!(nudge.max(), MAX_STALL_NUDGES_CEILING);
        let mut spent = 0;
        while nudge.next_message(&asking_turn()).is_some() {
            spent += 1;
            assert!(spent <= MAX_STALL_NUDGES_CEILING, "the ceiling holds");
        }
        assert_eq!(spent, MAX_STALL_NUDGES_CEILING);
    }

    #[test]
    fn a_command_that_exited_non_zero_at_the_end_asks_for_another_turn() {
        let mut signals = TurnSignals::for_request("run the tests");
        signals.note_call("write_file", true, "wrote 4 bytes", None, None);
        signals.note_call(
            "shell",
            true,
            "error[E0308]: mismatched types\n[exit 101]\n",
            Some("cargo test"),
            None,
        );
        signals.note_text("The build printed an error.");
        assert!(signals.last_command_failed());
        assert!(signals.needs_another_turn(false).is_some());

        // The same command, one that passed, is an answer.
        let mut passing = TurnSignals::for_request("run the tests");
        passing.note_call("write_file", true, "wrote 4 bytes", None, None);
        passing.note_call(
            "shell",
            true,
            "test result: ok\n[exit 0]\n",
            Some("cargo test"),
            None,
        );
        passing.note_text("The tests pass.");
        assert!(passing.needs_another_turn(false).is_none());

        // A failure the turn then fixed is a turn that worked: no nudge.
        let mut fixed = TurnSignals::for_request("run the tests");
        fixed.note_call(
            "shell",
            true,
            "error[E0308]
[exit 101]
",
            Some("cargo test"),
            None,
        );
        fixed.note_call(
            "shell",
            true,
            "test result: ok
[exit 0]
",
            Some("cargo test"),
            None,
        );
        fixed.note_text("Fixed the type and the tests pass.");
        assert!(
            !fixed.last_command_failed(),
            "the last command is what counts"
        );
        assert!(fixed.needs_another_turn(false).is_none());
    }

    #[test]
    fn a_command_that_outlived_its_timeout_is_not_a_check_that_passed() {
        let mut signals = TurnSignals::for_request("run the tests");
        signals.note_call(
            "shell",
            true,
            "[timeout after 120s] the command is still running as job 3",
            Some("cargo test"),
            None,
        );
        signals.note_text("Started the tests.");
        assert!(signals.last_command_failed());
    }

    #[test]
    fn a_write_and_stop_is_a_stall_only_when_the_request_asked_for_a_check() {
        let mut checked = TurnSignals::for_request("fix the parser and run the tests");
        checked.note_call("write_file", true, "wrote 9 bytes", None, None);
        checked.note_text("Fixed it.");
        assert!(checked.wrote_without_verifying());
        assert!(checked.needs_another_turn(false).is_some());

        let mut unchecked = TurnSignals::for_request("fix the parser");
        unchecked.note_call("write_file", true, "wrote 9 bytes", None, None);
        unchecked.note_text("Fixed it.");
        assert!(unchecked.wrote_without_verifying());
        assert!(
            unchecked.needs_another_turn(false).is_none(),
            "nothing asked for a command to run"
        );
    }

    #[test]
    fn a_write_that_failed_last_is_a_stall_until_something_is_written_after_it() {
        let mut failed = TurnSignals::for_request("change the header");
        failed.note_call(
            "write_file",
            false,
            "tool error: permission denied",
            None,
            None,
        );
        failed.note_text("I could not write the file.");
        assert!(failed.last_write_failed());

        let mut fixed = TurnSignals::for_request("change the header");
        fixed.note_call(
            "write_file",
            false,
            "tool error: permission denied",
            None,
            None,
        );
        fixed.note_call("write_file", true, "wrote 20 bytes", None, None);
        fixed.note_text("Wrote it with the other tool.");
        assert!(!fixed.last_write_failed(), "the last write is what counts");
    }

    #[test]
    fn the_next_turn_keeps_the_request_that_started_the_run() {
        // The nudge names running a command; judging it would make every nudged
        // turn look like it had been asked for a check.
        let request = TurnSignals::for_request("tidy the comments");
        assert!(!request.asked_for_verification);
        let nudged = request.next_turn();
        assert!(
            !nudged.asked_for_verification,
            "the nudge's own words are not the request"
        );
        assert!(!nudged.asks_or_gives_up(), "a fresh turn has no text yet");

        let asked = TurnSignals::for_request("change it and check it still builds");
        assert!(asked.next_turn().asked_for_verification);
    }

    #[test]
    fn verification_words_are_matched_as_words() {
        for request in [
            "run the tests",
            "please verify this",
            "check the output",
            "lint the crate",
            "chạy thử đi",
            "kiểm tra giúp tôi",
            "biên dịch lại nhé",
        ] {
            assert!(asks_for_verification(request), "{request}");
        }
        for request in [
            "rename the module",
            "truncated output please",
            "the sprint plan",
            "reading the file",
        ] {
            assert!(!asks_for_verification(request), "{request}");
        }
    }

    // -----------------------------------------------------------------
    // Who is reading the turn
    // -----------------------------------------------------------------

    #[test]
    fn a_question_to_a_reader_who_can_answer_it_is_not_a_stall() {
        // Somebody is at the keyboard: the turn ended by asking them the one
        // thing only they can answer, so it ended where it should.
        let signals = asking_turn();
        assert!(signals.asks_the_reader(), "there is a question in it");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
        assert!(nudge.interactive());
        assert_eq!(nudge.next_message(&signals), None);
        assert_eq!(nudge.used(), 0, "a turn that asked spends nothing");
        assert_eq!(nudge.reason(), "", "and leaves no reason behind");

        // The same turn, in a run nobody is watching, is the stall the nudge
        // exists for: there is nobody to answer it, so the run must.
        let mut headless = StallNudge::new(MAX_STALL_NUDGES);
        assert!(!headless.interactive(), "the default is a deaf run");
        assert_eq!(headless.next_message(&signals), Some(STALL_NUDGE));
        assert_eq!(headless.used(), 1);
        assert!(headless.reason().contains("asked the user"));
    }

    #[test]
    fn an_interactive_turn_that_stopped_another_way_is_still_nudged() {
        // A reader does not excuse a turn that changed a file, was asked to run
        // the check, and stopped: nobody can answer that one, and the work is
        // open where the write left it.
        let mut signals = TurnSignals::for_request("fix the parser and run the tests");
        signals.note_call("write_file", true, "wrote 9 bytes", None, None);
        signals.note_text("Fixed it.");
        assert!(!signals.asks_the_reader(), "no question in it");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
        assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE));
        assert!(nudge.reason().contains("asked for a check"));

        // A command that failed and nothing ran after it is the same: an answer
        // the model already has, and did not act on.
        let mut failed = TurnSignals::for_request("run the tests");
        failed.note_call(
            "shell",
            false,
            "error[E0308]\n[exit 101]\n",
            Some("cargo test"),
            None,
        );
        failed.note_text("The build printed an error.");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
        assert_eq!(nudge.next_message(&failed), Some(STALL_NUDGE));
    }

    #[test]
    fn a_turn_that_gave_up_is_nudged_even_with_a_reader() {
        // A refusal is not a question: nobody can answer "I cannot proceed",
        // because it never said what it would have needed. So the reader does
        // not excuse it.
        for text in [
            "I cannot proceed without the schema dump.",
            "Unable to proceed: the file is gone.",
            "I cannot continue until the schema is restored.",
        ] {
            let mut signals = TurnSignals::for_request("finish it");
            signals.note_text(text);
            assert!(signals.gives_up(), "{text}");
            assert!(!signals.asks_the_reader(), "{text}");
            let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
            assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE), "{text}");
        }
    }

    #[test]
    fn a_turn_that_offered_a_choice_is_a_question_to_a_reader() {
        // The offer of a choice, the request for a missing detail and the
        // permission the model will not grant itself are all the same thing in
        // an interactive run: the reader decides, and the run waits.
        for text in [
            "Would you like me to delete the branch?",
            "Let me know which crate you meant.",
            "This needs your decision before I go on.",
            "Applying that rule requires your approval.",
        ] {
            let mut signals = TurnSignals::for_request("go");
            signals.note_text(text);
            assert!(signals.asks_the_reader(), "{text}");
            let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
            assert_eq!(nudge.next_message(&signals), None, "{text}");
            // And in a headless run the same words are still a stall.
            assert_eq!(
                StallNudge::new(MAX_STALL_NUDGES).next_message(&signals),
                Some(STALL_NUDGE),
                "{text}"
            );
        }
    }

    #[test]
    fn a_question_and_a_refusal_are_told_apart() {
        let mut asked = TurnSignals::for_request("go");
        asked.note_text("Would you like me to run the tests?");
        assert!(asked.asks_the_reader());
        assert!(!asked.gives_up());

        let mut refused = TurnSignals::for_request("go");
        refused.note_text("I cannot proceed: the schema dump is missing.");
        assert!(!refused.asks_the_reader());
        assert!(refused.gives_up());

        // Both are the old union, which is what a headless run is judged by.
        assert!(asked.asks_or_gives_up());
        assert!(refused.asks_or_gives_up());
    }

    // -----------------------------------------------------------------
    // A check proves the work; a command does not
    // -----------------------------------------------------------------

    /// A turn with one edit in it, for the request that asked for a check.
    fn edited() -> TurnSignals {
        let mut signals = TurnSignals::for_request("fix the parser and run the tests");
        signals.note_call("edit_file", true, "patched src/parser.rs", None, None);
        signals
    }

    /// A turn that edited a file and then ran `command`, reading the status the
    /// shell tool would have printed.
    fn edited_then(command: &str, exit: i32) -> TurnSignals {
        let mut signals = edited();
        signals.note_call(
            "shell",
            true,
            &format!("some output\n[exit {exit}]\n"),
            Some(command),
            None,
        );
        signals.note_text("Fixed it.");
        signals
    }

    /// Case 1, the one that was wrong: `ls` is a command that ran, and it
    /// proved nothing about the edit.
    #[test]
    fn an_edit_then_a_read_only_command_is_still_unverified() {
        for command in [
            "ls",
            "ls -la src",
            "dir",
            "cat src/parser.rs",
            "type Cargo.toml",
            "git status",
            "git diff",
            "echo done",
            "grep -rn todo src",
            "curl -s https://example.invalid/health",
        ] {
            let signals = edited_then(command, 0);
            assert!(
                signals.wrote_without_verifying(),
                "`{command}` proves nothing about the edit"
            );
            assert_eq!(
                signals.needs_another_turn(false),
                Some(UNVERIFIED),
                "`{command}` is not a check, so the work is unproven"
            );
        }
    }

    /// Case 2: a real checker, in a form that checks, run after the edit and
    /// exiting zero. The work is verified.
    #[test]
    fn an_edit_then_a_passing_check_is_verified() {
        for command in [
            "cargo test",
            "cargo test --workspace --all-features",
            "cargo nextest run",
            "cargo check",
            "cargo clippy -- -D warnings",
            "cargo build --release",
            "cargo fmt --check",
            "cargo +stable test --quiet",
            "RUST_LOG=debug cargo test",
            "./target/debug/cargo test",
            "pytest -q",
            "pytest",
            "python -m pytest tests/ -x",
            "npm test",
            "npm run build",
            "npx tsc --noEmit",
            "tsc --noEmit",
            "go test ./...",
            "go build ./cmd/aivora",
            "go vet ./...",
            "dotnet test",
            "dotnet build -c Release",
            "mvn test",
            "gradle test",
            "./gradlew test",
            "make test",
            "ruff check .",
            "eslint src",
            "mypy aivora",
            // A descriptor is not a second command: `2>&1` is one `cargo test`.
            "cargo test 2>&1",
            "cargo clippy &> clippy.log",
            "cargo check 2>build.log",
            // A check run from the crate it belongs to, after a `cd`.
            "cd crates/aivora-agent && cargo test",
            // A pipeline is the checker's status only when the line asked for
            // every stage's.
            "set -o pipefail; cargo test | tail -20",
            "set -euo pipefail; cargo clippy | tail -5",
        ] {
            let signals = edited_then(command, 0);
            assert!(
                !signals.wrote_without_verifying(),
                "`{command}` is a check that passed"
            );
            assert_eq!(signals.needs_another_turn(false), None, "`{command}`");
        }

        // The same line with a non-zero status is not proof either.
        assert!(edited_then("cargo test", 101).wrote_without_verifying());
    }

    /// Case 3: a check whose status the line threw away proves nothing, because
    /// what exited zero was `true`, `echo`, `exit` or `tail`, not the checker.
    #[test]
    fn an_edit_then_a_check_whose_status_was_swallowed_is_unverified() {
        for command in [
            "cargo test || true",
            "cargo test || :",
            "cargo test || exit 0",
            "cargo test; echo done",
            "cargo test; exit 0",
            "cargo test && echo ok",
            "cargo test | tail -20",
            "cargo test | tee /tmp/test.log",
            "cargo test | grep -q 'test result: ok'",
            "cargo test 2>&1 | tail -20",
            "pytest || echo failed",
            "npm test &",
            // `set -o pipefail` after the pipeline cannot rescue it: it was not
            // on when the pipeline ran.
            "cargo test | tail -20; set -o pipefail",
        ] {
            let signals = edited_then(command, 0);
            assert!(
                signals.wrote_without_verifying(),
                "`{command}` reports a status that is not the checker's"
            );
        }
    }

    /// Case 4: a check from before the last edit is a fact about the old file.
    #[test]
    fn a_check_that_ran_before_the_last_edit_does_not_count() {
        let mut stale = TurnSignals::for_request("fix the parser and run the tests");
        stale.note_call(
            "shell",
            true,
            "test result: ok\n[exit 0]\n",
            Some("cargo test"),
            None,
        );
        stale.note_call("edit_file", true, "patched", None, None);
        stale.note_text("Fixed it.");
        assert!(
            stale.wrote_without_verifying(),
            "the check is older than the edit"
        );
        assert_eq!(stale.needs_another_turn(false), Some(UNVERIFIED));

        // A command that reads the tree after the edit is still not a check: the
        // edit is what needs proving, not the file listing.
        let mut listed = TurnSignals::for_request("fix the parser and run the tests");
        listed.note_call(
            "shell",
            true,
            "test result: ok\n[exit 0]\n",
            Some("cargo test"),
            None,
        );
        listed.note_call("edit_file", true, "patched", None, None);
        listed.note_call("shell", true, "src\n[exit 0]\n", Some("ls"), None);
        listed.note_text("Fixed it.");
        assert!(listed.wrote_without_verifying());

        // A check that ran after the edit closes it out, in the same order.
        let mut fresh = TurnSignals::for_request("fix the parser and run the tests");
        fresh.note_call("edit_file", true, "patched", None, None);
        fresh.note_call(
            "shell",
            true,
            "test result: ok\n[exit 0]\n",
            Some("cargo test"),
            None,
        );
        fresh.note_text("Fixed it.");
        assert!(!fresh.wrote_without_verifying());
    }

    /// Case 5: a turn that changed no file has nothing to prove, whatever it ran
    /// and whatever it left out. It is never nudged for a check, and never spends
    /// the budget kept for one.
    #[test]
    fn a_turn_that_changed_nothing_is_never_nudged_for_verification() {
        let mut signals = TurnSignals::for_request("run the tests and tell me what fails");
        signals.note_call("read_file", true, "the file", None, None);
        signals.note_call("shell", true, "src\n[exit 0]\n", Some("ls"), None);
        signals.note_call(
            "shell",
            true,
            "3 passed\n[exit 0]\n",
            Some("pytest -q"),
            None,
        );
        signals.note_text("The tests live in src/tests.");
        assert!(!signals.wrote_without_verifying(), "nothing was written");
        assert_eq!(signals.needs_another_turn(false), None);

        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert_eq!(nudge.next_message(&signals), None);
        assert_eq!(nudge.used(), 0, "no budget is spent on a turn with no edit");
        assert_eq!(nudge.unverified_notice(&signals), None);

        // A write the gate refused changed nothing either, and is the other
        // reason's business: it must not spend the verification budget, or three
        // refusals would use up what a real edit needs.
        let mut refused = TurnSignals::for_request("fix the parser and run the tests");
        refused.note_call(
            "write_file",
            false,
            "tool error: permission denied",
            None,
            None,
        );
        refused.note_text("I could not write the file.");
        assert!(!refused.wrote_without_verifying());
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert_eq!(
            nudge.next_message(&refused),
            Some(STALL_NUDGE),
            "a failed write is still a nudge"
        );
        assert_ne!(nudge.reason(), UNVERIFIED, "and it is not this reason");
        assert_eq!(nudge.unverified_notice(&refused), None);
    }

    /// Case 6: three asks for a check, then the run is allowed to end, and the
    /// reader is told once that the work was never checked.
    #[test]
    fn a_session_is_nudged_three_times_for_an_unchecked_edit_and_then_says_so() {
        assert_eq!(
            MAX_UNVERIFIED_NUDGES, 3,
            "a session gets three asks, not one and not thirty"
        );
        let unverified = edited_then("ls", 0);
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        for round in 1..=MAX_UNVERIFIED_NUDGES {
            assert_eq!(
                nudge.next_message(&unverified),
                Some(STALL_NUDGE),
                "nudge {round}"
            );
            assert_eq!(nudge.reason(), UNVERIFIED);
            assert_eq!(nudge.max(), MAX_UNVERIFIED_NUDGES, "the count it names");
        }
        assert_eq!(nudge.used(), MAX_UNVERIFIED_NUDGES);
        assert_eq!(
            nudge.next_message(&unverified),
            None,
            "the fourth stop is allowed"
        );

        let notice = nudge
            .unverified_notice(&unverified)
            .expect("the reader is told the work was unchecked");
        assert!(notice.contains("unverified"), "{notice}");
        assert!(notice.contains("3 of 3"), "the count is named: {notice}");
        assert!(
            notice.contains("without a passing check"),
            "it says plainly what happened: {notice}"
        );
        assert_eq!(
            nudge.unverified_notice(&unverified),
            None,
            "and it is said once, not once a turn"
        );

        // The budget belongs to the session: a later request in the same one
        // finds it spent, so a model that never checks cannot outlast the cap by
        // waiting for the user to type.
        let mut later = TurnSignals::for_request("now fix the other parser test and run the tests");
        later.note_call("edit_file", true, "patched", None, None);
        later.note_call("shell", true, "src\n[exit 0]\n", Some("ls"), None);
        later.note_text("Fixed the other one.");
        assert_eq!(later.needs_another_turn(false), Some(UNVERIFIED));
        assert_eq!(nudge.next_message(&later), None, "the session is spent");
        assert_eq!(nudge.unverified_notice(&later), None, "and it was said");
    }

    // -----------------------------------------------------------------
    // A turn that only wrote documentation
    // -----------------------------------------------------------------

    /// A turn that wrote each of `paths`, in that order, and then stopped: a
    /// request that asked for a check, and nothing run after the writes.
    fn wrote_paths(paths: &[&str]) -> TurnSignals {
        let mut signals = TurnSignals::for_request("write the guide and run the tests");
        for path in paths {
            signals.note_call(
                "write_file",
                true,
                "wrote the file",
                None,
                Some(&[path.to_string()]),
            );
        }
        signals.note_text("Wrote it.");
        signals
    }

    /// A turn that wrote a README has no test to run, so it is not asked for one,
    /// and it spends none of the asks kept for a turn that changed code.
    #[test]
    fn a_turn_that_wrote_only_a_readme_is_not_nudged_for_a_check() {
        let signals = wrote_paths(&["README.md"]);
        assert!(
            !signals.wrote_without_verifying(),
            "there is no test for a README"
        );
        assert_eq!(signals.needs_another_turn(false), None);

        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert_eq!(
            nudge.next_message(&signals),
            None,
            "prose is not asked for a check"
        );
        assert_eq!(nudge.used(), 0, "and it spends no budget");
        assert_eq!(nudge.unverified_notice(&signals), None);

        // Two of them are the same turn twice: still not asked.
        assert_eq!(
            wrote_paths(&["README.md", "CONTRIBUTING.txt"]).needs_another_turn(false),
            None
        );
    }

    /// The rule is read per file and not per turn: a README beside a module is a
    /// turn that changed code, so the old rule is back for it.
    #[test]
    fn a_turn_that_wrote_a_readme_and_then_code_is_nudged() {
        let signals = wrote_paths(&["README.md", "src/lib.rs"]);
        assert!(
            signals.wrote_without_verifying(),
            "the module has a test, and none ran"
        );
        assert_eq!(signals.needs_another_turn(false), Some(UNVERIFIED));

        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE));
        assert_eq!(nudge.reason(), UNVERIFIED);

        // A check after the last write closes it out, README and all.
        let mut checked = wrote_paths(&["README.md", "src/lib.rs"]);
        checked.note_call(
            "shell",
            true,
            "test result: ok\n[exit 0]\n",
            Some("cargo test"),
            None,
        );
        checked
            .note_text("Wrote the guide and the module; `cargo test` printed 'test result: ok'.");
        assert!(!checked.wrote_without_verifying());
    }

    /// What documentation is, read from the path: `docs/x.md` counts twice over,
    /// by its directory and by its extension, while a file *named* `docs` counts
    /// by neither.
    #[test]
    fn documentation_is_read_per_file_from_its_path() {
        for path in [
            "README.md",
            "README.MD",
            "docs/x.md",
            "crates/aivora-agent/docs/notes.rs",
            "../docs/guide.rst",
            "notes.txt",
            "manual.RST",
            "docs/",
            "crates\\aivora-agent\\README.md",
        ] {
            assert!(is_documentation(path), "`{path}` is documentation");
            assert!(
                !wrote_paths(&[path]).wrote_without_verifying(),
                "`{path}` is documentation"
            );
            assert_eq!(
                wrote_paths(&[path]).needs_another_turn(false),
                None,
                "`{path}` is documentation"
            );
        }
        for path in [
            "src/lib.rs",
            // A file named `docs` has no directory component, so nothing about it
            // is documentation. The same goes for a word that only starts with
            // one: a `doc` directory is not a `docs` one.
            "docs",
            "src/docs",
            "doc/notes.rs",
            "documentation/notes.rs",
            "README",
            "notes.markdown",
        ] {
            assert!(!is_documentation(path), "`{path}` is not documentation");
            assert!(
                wrote_paths(&[path]).wrote_without_verifying(),
                "`{path}` is not documentation"
            );
        }
    }

    /// The list is a reading of the line, not of its status: a command that
    /// rewrites files or runs the program is not on it, and a name that only
    /// looks like a checker is not one.
    #[test]
    fn only_a_checked_form_counts_as_a_check() {
        for command in [
            "cargo fmt",
            "cargo run",
            "cargo doc",
            "cargo publish",
            "make",
            "make deploy",
            "npm install",
            "npm run",
            "python -m pip install -e .",
            "go run ./cmd/aivora",
            "ruff format .",
        ] {
            assert!(!is_check_command(command), "{command}");
        }
        for command in [
            "pytest --co",
            "cargo test --no-run",
            "C:\\tools\\cargo.exe test",
        ] {
            assert!(is_check_command(command), "{command}");
        }
        for command in [
            "lss",
            "cargo-tests",
            "echo cargo test",
            "git show cargo test",
        ] {
            assert!(!is_check_command(command), "{command}");
        }
        // A command hidden inside a string is not read: `sh -c 'cargo test'` is
        // the `sh`, and unquoting it would be guessing what the other shell runs.
        assert!(!is_check_command("sh -c 'cargo test'"));
    }
}
