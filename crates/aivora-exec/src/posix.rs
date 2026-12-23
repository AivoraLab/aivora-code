//! A POSIX-shaped command runner that stays inside the process.
//!
//! `echo`, `seq`, `pwd`, `ls | head -3`, `cat notes.txt | grep -n needle` are a
//! few microseconds of work, but the ordinary way to run one is to start a
//! whole shell and pay the twenty milliseconds it costs to become a process.
//! [`try_run`] answers such a line here instead, and answers `None` for every
//! line it is not certain it can reproduce — an external program, a construct
//! outside the subset, a flag it does not honour, a pattern its matcher cannot
//! read, a payload that is not text — so the caller can start the real shell
//! for exactly those lines and keep the old behaviour where it matters.
//!
//! # The subset
//!
//! One command line, read left to right:
//!
//! * words, with `'...'` and `"..."` quoting and `\` escapes;
//! * `$NAME` and `${NAME}` from the caller's environment, plus the values
//!   `export` set earlier on the same line;
//! * `;`, `&&`, `||` and pipelines `|`;
//! * the redirections `>`, `>>`, `<` and `2>&1`.
//!
//! Everything else is outside the subset and hands the line back: command
//! substitution, arithmetic, subshells, a bare `&`, here-documents, loops and
//! conditionals, shell functions, glob and brace expansion, `~`, prefix
//! assignments, the special parameters `$?`, `$$`, `$#`, `$@` and `$1`, and any
//! redirection other than the four above. The gate and the blocklist are the
//! caller's business: they run before [`try_run`] and are not repeated here.
//!
//! # Nothing of the process is touched
//!
//! `cd` moves a directory this run remembers; `export` and `unset` write a
//! table this run keeps. Neither reaches the process, so two runs never see
//! each other and a run never surprises its caller. `std::env` is never read
//! for a value: the environment is `request.env` and nothing else.
//!
//! # What is in process, and what is bridged
//!
//! Every command below either runs on code in this module or on a kernel
//! already in this crate. The kernel is used whenever it can be — it is the
//! same code the read-only tools run, so a command line and a tool answer
//! alike — and a command whose kernel needs a path falls back when its input
//! arrives through a pipe.
//!
//! | command | in process | falls back when |
//! |---------|-----------|-----------------|
//! | `echo` `printf` `seq` `pwd` `cd` `export` `unset` `true` `false` `:` `test` `[` `env` `printenv` `date` `hostname` `whoami` `sleep` `exit` | this module | see the builtin's own note |
//! | `cat` `head` `tail` `wc` `nl` | crate kernels for a file operand, this module for a pipe | flags outside the documented set, and several operands where the command would print a header per file (`cat`, `head`, `tail`) |
//! | `sort` `uniq` `cut` | crate kernels for a file operand, this module for a pipe | key, column and byte options the kernels do not model |
//! | `tr` | this module | a set written with escapes or class names, which the kernel reads as characters and the command does not |
//! | `awk` `jq` `iconv` `stat` `diff` and the checksum names | crate kernels | a pipe (`jq`, `iconv` and the checksums want a path), and flags the kernel does not take |
//! | `grep` `rg` | this module's matcher: fixed strings and a small regular-expression subset | a pattern outside that subset, a flag outside the documented set |
//! | `ls` `find` `du` `which` `realpath` | this module — no kernel here takes a working directory or a `PATH`, and reading the process's own would be reading `std::env` | flags outside the documented set |
//! | `basename` `dirname` | crate kernels | a suffix argument to `basename`, which the kernel does not model |
//!
//! `mkdir`, `rm`, `cp`, `mv` and `touch` are the crate's write kernel. It answers
//! with a line per change, which is what the tool of the same name reports; the
//! shell's own commands print nothing when they work, so the line is dropped and
//! only a failure is reported. `tee`, `xargs` and `sed -i` have no kernel and are
//! always handed back.
//!
//! A path a command cannot open is not a reason to hand the line back: a missing
//! operand is the ordinary failure the command itself reports, with the status
//! it exits with, so a `&&` or an `||` after it sees what it would have seen. A
//! payload that is not text is the opposite — no `String` can carry those bytes
//! — and hands the whole line back instead.
//!
//! # A state change has to be certain
//!
//! `cd`, `export` and `unset` are applied while the line is still being read, so
//! that a later stage resolves a relative path and reads a variable the way the
//! shell would. That means such a change may not sit behind an `&&` or an `||`:
//! `false && cd sub; cat x` would plan a move the run never makes. A line that
//! puts one there is handed back, which is the honest answer when the directory
//! a later stage means is not knowable until the earlier one has run.
//!
//! For the same reason a `cd` may not follow a change to the file system on the
//! same line: `mkdir later; cd later` would move into a directory that does not
//! exist yet while the line is being read. A write and a `cd` in one line are
//! therefore handed back, and the two commands are worth running in that order
//! instead.
//!
//! # Limits
//!
//! Held output is capped at eight mebibytes per stream and per stage. A line
//! that would go past it is handed back when nothing has been written yet, and
//! reported as an error when the line has already created or extended a file,
//! because a second run would then write that change twice.
//!
//! Time and patience are the caller's: `request.timeout` bounds the whole line
//! and is polled between commands and inside every long loop, including
//! `sleep`, and `request.cancel` stops the run with the crate's `cancelled`
//! error. A zero timeout is an exhausted one.
//!
//! # Where this deliberately differs
//!
//! * An unquoted expansion is used as one word. Where the real shell would
//!   split it on `IFS` or expand a glob out of it, the line is handed back
//!   instead of guessed at; an unquoted expansion that is empty and stands
//!   alone removes the word, which is what the shell does with it.
//! * `env` and `printenv` print the table in name order, where the real `env`
//!   prints it in whatever order the process happened to hold it: a sorted list
//!   is worth more than a stable-looking lie about an order nothing can
//!   reproduce.
//! * `date` reads the zone from `TZ` and refuses to guess when it cannot. A
//!   process-wide local-zone lookup is not available without reading something
//!   this module may not read, so a line that needs a local zone it cannot
//!   compute is handed back to the real `date`. `-u`, a `TZ` in POSIX
//!   `STD±HH[:MM]` form, the ISO precisions and `+FORMAT` are all in process.
//! * `hostname` and `whoami` answer from `COMPUTERNAME`/`HOSTNAME` and
//!   `USERNAME`/`USER`/`LOGNAME` in the caller's environment, and hand the line
//!   back when the environment does not carry the name: asking the operating
//!   system for it would mean reading state outside the request.
//! * A payload that looks binary is never reproduced. Every command that would
//!   read content hands the line back instead, because a `String` cannot carry
//!   those bytes and a repaired one would be a different document.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::cancel::{self, Poller};
use crate::filters::{ColumnOptions, SortOptions, TranslateOptions, UniqueOptions};
use crate::hash::Algorithm;

// ---------------------------------------------------------------------------
// The caller's side
// ---------------------------------------------------------------------------

/// One command line, and everything the run needs to answer it.
///
/// `cwd` and `env` are the run's whole world: the module reads no other
/// directory and no other variable, so a caller that passes a session-shaped
/// pair gets a session-shaped answer.
pub struct Request<'a> {
    /// The line to run, exactly as the model wrote it.
    pub command: &'a str,
    /// The directory a relative path is resolved against.
    pub cwd: &'a Path,
    /// The environment `$NAME` reads and `env` prints.
    pub env: &'a BTreeMap<String, String>,
    /// How long the whole line may take. Zero is an exhausted deadline.
    pub timeout: Duration,
    /// The turn's stop flag; set, the run answers `cancelled`.
    pub cancel: Option<&'a AtomicBool>,
}

/// What a line produced.
///
/// The three fields are the three things a caller reporting a shell result
/// needs: the two streams as text, and the status the shell would have exited
/// with.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Everything the line wrote to stdout, in the order it was written.
    pub stdout: String,
    /// Everything it wrote to stderr.
    pub stderr: String,
    /// The status of the last command that ran.
    pub code: i32,
}

/// Run `request` in process, or answer `None` to leave it to the real shell.
///
/// `None` means "not handled here, run it the old way": the caller keeps its
/// existing path to a shell that is not this one, and nothing has been printed,
/// written or changed by the time it arrives — the line is handed back before
/// any output exists and before any redirection has touched a file. The one
/// exception is documented in the module note: a line that already wrote a
/// redirect target reports the limit as an error rather than handing back,
/// because a second run would duplicate that write.
pub fn try_run(request: &Request<'_>) -> Option<Result<Outcome>> {
    match run(request) {
        Ok(outcome) => Some(Ok(outcome)),
        Err(Abort::HandBack) => None,
        Err(Abort::Fail(error)) => Some(Err(error)),
    }
}

/// How much output one stream or one stage may hold.
///
/// A pipeline is a chain of buffers here, so this bound is what keeps a long
/// one from growing without limit. Eight mebibytes is far past any echo,
/// listing or window an agent asks for, and small enough to stay a rounding
/// error next to the shell it replaces.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// How long `sleep` waits between two looks at the clock and the stop flag.
const SLEEP_SLICE: Duration = Duration::from_millis(20);

// ---------------------------------------------------------------------------
// The internal outcome of an attempt
// ---------------------------------------------------------------------------

/// Why a line is not being answered here.
enum Abort {
    /// Nothing has happened yet: let the caller run the real command.
    HandBack,
    /// The line cannot go on, and the caller should hear about it.
    Fail(anyhow::Error),
}

impl From<anyhow::Error> for Abort {
    fn from(error: anyhow::Error) -> Self {
        Abort::Fail(error)
    }
}

/// The result of one internal step.
type Step<T> = std::result::Result<T, Abort>;

/// A message a caller can prefix with its own name.
fn fail(message: impl std::fmt::Display) -> Abort {
    Abort::Fail(anyhow::anyhow!("{message}"))
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

/// One run's state: its clock, its directory, its variables and its two streams.
struct Session<'a> {
    request: &'a Request<'a>,
    started: Instant,
    vars: BTreeMap<String, String>,
    cwd: PathBuf,
    /// Whether a redirection has created or extended a file. From that moment on
    /// the line can no longer be handed back cleanly.
    wrote: bool,
    /// Whether `exit` has run, which ends the line where it stands.
    exiting: bool,
    /// Whether the line has changed the file system while it was being read,
    /// which makes a later `cd` a move nothing can be planned around.
    writing: bool,
    /// The status of the last command that finished.
    code: i32,
    stdout: String,
    stderr: String,
}

impl<'a> Session<'a> {
    fn new(request: &'a Request<'a>) -> Self {
        Session {
            request,
            started: Instant::now(),
            vars: request.env.clone(),
            cwd: request.cwd.to_path_buf(),
            wrote: false,
            exiting: false,
            writing: false,
            code: 0,
            stdout: String::new(),
            stderr: String::new(),
        }
    }

    /// Refuse to go on when the run has been asked to stop or has taken too
    /// long.
    ///
    /// A cancel ends the line here, because it was asked for. Running out of time
    /// does not: it gives the line back instead of answering for it. The real
    /// shell starts on its own clock and turns a command that outlives that one
    /// into a job, which is what the caller asked for — and an error from here
    /// would take that away from any line whose first word happened to be a
    /// builtin, on a host slow enough to spend the budget before reaching a
    /// command that needs a process. A line that already wrote a file is the one
    /// exception, and it cannot run twice.
    fn alive(&self) -> Step<()> {
        cancel::check(self.request.cancel).map_err(Abort::Fail)?;
        if self.request.timeout.is_zero() || self.started.elapsed() >= self.request.timeout {
            return Err(self.hand_back());
        }
        Ok(())
    }

    /// Give the line back if that is still safe, and otherwise say why it
    /// cannot be given back.
    fn hand_back(&self) -> Abort {
        if self.wrote {
            fail("cannot hand the line back after a redirection wrote a file")
        } else {
            Abort::HandBack
        }
    }

    /// Refuse to hold more than the module's limit, naming the command that
    /// produced the text.
    fn overflow(&self, name: &str) -> Abort {
        if self.wrote {
            fail(format!(
                "{name}: output went past the in-process limit of {MAX_BYTES} bytes"
            ))
        } else {
            Abort::HandBack
        }
    }

    /// A variable's value, reading the name the way the caller's environment
    /// spells it where the case differs.
    fn var(&self, name: &str) -> Option<&String> {
        self.vars
            .get(name)
            .or_else(|| lookup_ignore_case(&self.vars, name))
    }

    /// The status the line exits with, in the range a process can report.
    fn code_value(&self) -> i32 {
        self.code.rem_euclid(256)
    }
}

/// The entry `name` names in `table` when the table spells it with a different
/// case, which is how a Windows environment holds its names.
fn lookup_ignore_case<'m>(table: &'m BTreeMap<String, String>, name: &str) -> Option<&'m String> {
    table
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
}

// ---------------------------------------------------------------------------
// Where a stage's streams go, and where its input comes from
// ---------------------------------------------------------------------------

/// Where one stream of one stage is delivered.
#[derive(Clone)]
enum Route {
    /// The next stage of this pipeline.
    Pipe,
    /// The run's stdout.
    Stdout,
    /// The run's stderr.
    Stderr,
    /// A file, created or extended.
    File { path: PathBuf, append: bool },
}

/// Where one stage's input comes from.
enum Stdin {
    /// Nothing: the stage is given an empty input.
    Nothing,
    /// The stage before it in the pipeline.
    Pipe,
    /// A file named by `<`.
    File(PathBuf),
}

/// One stage of a pipeline, fully decided and ready to run.
struct PlannedStage {
    /// The command name, for the messages this run writes itself.
    name: String,
    action: Action,
    out: Route,
    err: Route,
    stdin: Stdin,
}

/// One pipeline, and how each of its parts joins the part before it.
struct PlannedChain {
    head: Vec<PlannedStage>,
    tail: Vec<(Join, Vec<PlannedStage>)>,
}

// ---------------------------------------------------------------------------
// Running a plan
// ---------------------------------------------------------------------------

/// Run the whole line.
fn run(request: &Request<'_>) -> Step<Outcome> {
    let line = parse(request.command)?;
    let mut session = Session::new(request);
    let chains = plan(&line, &mut session)?;
    execute(&chains, &mut session)?;
    let code = session.code_value();
    Ok(Outcome {
        stdout: session.stdout,
        stderr: session.stderr,
        code,
    })
}

/// Run the planned chains, stopping where a join says to and where `exit` says
/// to.
fn execute(chains: &[PlannedChain], session: &mut Session<'_>) -> Step<()> {
    for chain in chains {
        session.alive()?;
        let mut status = run_pipeline(&chain.head, session)?;
        session.code = status;
        for (join, stages) in &chain.tail {
            if session.exiting {
                break;
            }
            let wanted = match join {
                Join::And => status == 0,
                Join::Or => status != 0,
            };
            if !wanted {
                continue;
            }
            status = run_pipeline(stages, session)?;
            session.code = status;
        }
        if session.exiting {
            break;
        }
    }
    Ok(())
}

/// Run one pipeline and answer with its last stage's status.
fn run_pipeline(stages: &[PlannedStage], session: &mut Session<'_>) -> Step<i32> {
    let mut piped = String::new();
    let mut status = 0;
    for stage in stages {
        session.alive()?;
        let input = match &stage.stdin {
            Stdin::Nothing => String::new(),
            Stdin::Pipe => std::mem::take(&mut piped),
            Stdin::File(path) => match read_given(session, stage, path)? {
                Gathered::Text(text) => text,
                // The redirection failed, so the command never ran.
                Gathered::Report(message) => {
                    let first = matches!(&stage.out, Route::File { append: false, .. });
                    deliver(session, stage, &stage.out, String::new(), &mut piped, first)?;
                    deliver(session, stage, &stage.err, message, &mut piped, false)?;
                    status = 1;
                    continue;
                }
            },
        };
        let (stdout, stderr, code) = run_stage(stage, &input, session)?;
        // One redirection opens its target once, so only the first stream
        // written to it may truncate it: a `2>&1` after a `>` puts both streams
        // in the same file, and the second one extends what the first wrote.
        let first = matches!(&stage.out, Route::File { append: false, .. });
        deliver(session, stage, &stage.out, stdout, &mut piped, first)?;
        deliver(session, stage, &stage.err, stderr, &mut piped, false)?;
        status = code;
        if session.exiting {
            break;
        }
    }
    Ok(status)
}

/// Put one stream where its route says.
fn deliver(
    session: &mut Session<'_>,
    stage: &PlannedStage,
    route: &Route,
    text: String,
    pipe: &mut String,
    create: bool,
) -> Step<()> {
    match route {
        Route::Pipe => append_bounded(session, stage, pipe, &text),
        Route::Stdout => {
            let mut held = std::mem::take(&mut session.stdout);
            let result = append_bounded(session, stage, &mut held, &text);
            session.stdout = held;
            result
        }
        Route::Stderr => {
            let mut held = std::mem::take(&mut session.stderr);
            let result = append_bounded(session, stage, &mut held, &text);
            session.stderr = held;
            result
        }
        Route::File { path, append } => {
            write_redirect(session, stage, path, &text, *append || !create)
        }
    }
}

/// Hold `text` in `held`, unless that would go past the module's limit.
fn append_bounded(
    session: &Session<'_>,
    stage: &PlannedStage,
    held: &mut String,
    text: &str,
) -> Step<()> {
    if held.len().saturating_add(text.len()) > MAX_BYTES {
        return Err(session.overflow(&stage.name));
    }
    held.push_str(text);
    Ok(())
}

/// Write a redirection's target, creating or extending it.
fn write_redirect(
    session: &mut Session<'_>,
    stage: &PlannedStage,
    path: &Path,
    text: &str,
    append: bool,
) -> Step<()> {
    if text.len() > MAX_BYTES {
        return Err(session.overflow(&stage.name));
    }
    let written = if append {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
    } else {
        fs::write(path, text.as_bytes())
    };
    session.wrote = true;
    written.map_err(|error| {
        fail(format!(
            "{}: cannot write {}: {error}",
            stage.name,
            path.display()
        ))
    })
}

/// The text of a `<` target.
fn read_given(session: &Session<'_>, stage: &PlannedStage, path: &Path) -> Step<Gathered> {
    match crate::cache::read_file_verified(path) {
        Ok(bytes) => gather(session, &bytes),
        Err(error) => Ok(Gathered::Report(format!(
            "{}: cannot read {}: {error}\n",
            stage.name,
            path.display()
        ))),
    }
}

// ---------------------------------------------------------------------------
// Reading the line
// ---------------------------------------------------------------------------

/// One part of a word: a character, or a variable read when the word is
/// expanded.
enum Part {
    Text(char),
    Value { name: String, quoted: bool },
}

/// One word before expansion.
#[derive(Default)]
struct Word {
    parts: Vec<Part>,
    /// Whether any of the word was quoted, which is what keeps an empty pair of
    /// quotes an argument of its own.
    quoted: bool,
}

/// What the lexer hands the parser.
enum Token {
    /// A word, still to be expanded.
    Word(Word),
    /// `;` or a newline.
    Separator,
    /// `&&`.
    And,
    /// `||`.
    Or,
    /// `|`.
    Pipe,
    /// `>`.
    Out,
    /// `>>`.
    Append,
    /// `<`.
    In,
    /// `2>&1`.
    Merge,
}

/// One redirection, in the order the line wrote it.
enum Redirect {
    Out(Word),
    Append(Word),
    In(Word),
    Merge,
}

/// One simple command: its words and its redirections.
#[derive(Default)]
struct Stage {
    words: Vec<Word>,
    redirects: Vec<Redirect>,
}

impl Stage {
    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.redirects.is_empty()
    }
}

/// How many stages of a pipeline, and how the pipeline at hand is finished.
struct Pipeline {
    stages: Vec<Stage>,
}

/// How a pipeline joins the one before it.
#[derive(Clone, Copy)]
enum Join {
    /// `&&`
    And,
    /// `||`
    Or,
}

/// One chain: a pipeline, then the pipelines that may follow it.
struct Chain {
    head: Pipeline,
    tail: Vec<(Join, Pipeline)>,
}

/// One command line.
struct Line {
    chains: Vec<Chain>,
}

/// A redirection operator, waiting for the word that names its target.
#[derive(Clone, Copy)]
enum Waiting {
    Out,
    Append,
    In,
}

/// Read a line into its tokens, or hand it back.
///
/// Anything this reader does not understand is a reason to hand the line back
/// rather than a reason to guess: an unbalanced quote, a construct outside the
/// subset, a redirection nobody asked for.
fn parse(line: &str) -> Step<Line> {
    let tokens = Lexer::new(line).tokens()?;
    Builder::default().build(tokens)
}

/// The characters of a line, and where the reader is in them.
struct Lexer {
    chars: Vec<char>,
    at: usize,
    out: Vec<Token>,
}

impl Lexer {
    fn new(line: &str) -> Self {
        Lexer {
            chars: line.chars().collect(),
            at: 0,
            out: Vec::new(),
        }
    }

    /// Every token of the line, in order.
    fn tokens(mut self) -> Step<Vec<Token>> {
        while let Some(&ch) = self.chars.get(self.at) {
            match ch {
                ' ' | '\t' | '\r' => self.at += 1,
                ';' | '\n' => {
                    self.out.push(Token::Separator);
                    self.at += 1;
                }
                '#' => {
                    // Only reachable between words, which is exactly where a
                    // comment may start.
                    while self.chars.get(self.at).is_some_and(|&c| c != '\n') {
                        self.at += 1;
                    }
                }
                '&' => {
                    if self.chars.get(self.at + 1) == Some(&'&') {
                        self.out.push(Token::And);
                        self.at += 2;
                    } else {
                        // A background job is outside the subset.
                        return Err(Abort::HandBack);
                    }
                }
                '|' => match self.chars.get(self.at + 1) {
                    Some('|') => {
                        self.out.push(Token::Or);
                        self.at += 2;
                    }
                    Some('&') => return Err(Abort::HandBack),
                    _ => {
                        self.out.push(Token::Pipe);
                        self.at += 1;
                    }
                },
                '>' => match self.chars.get(self.at + 1) {
                    Some('>') => {
                        self.out.push(Token::Append);
                        self.at += 2;
                    }
                    Some('&') | Some('(') => return Err(Abort::HandBack),
                    _ => {
                        self.out.push(Token::Out);
                        self.at += 1;
                    }
                },
                '<' => match self.chars.get(self.at + 1) {
                    Some('<') | Some('(') | Some('>') => return Err(Abort::HandBack),
                    _ => {
                        self.out.push(Token::In);
                        self.at += 1;
                    }
                },
                '(' | ')' => return Err(Abort::HandBack),
                _ => self.word()?,
            }
        }
        Ok(self.out)
    }

    /// Read one word, starting where the reader stands.
    fn word(&mut self) -> Step<()> {
        let mut parts: Vec<Part> = Vec::new();
        let mut plain: Vec<char> = Vec::new();
        let mut quoted = false;
        let mut open_bracket = false;
        let started_here = self.at;
        while let Some(&ch) = self.chars.get(self.at) {
            match ch {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')' => break,
                '\\' => {
                    match self.chars.get(self.at + 1) {
                        // A backslash before nothing, or before a newline, is a
                        // continuation this reader does not carry.
                        None | Some('\n') => return Err(Abort::HandBack),
                        Some(&next) => {
                            plain.push(next);
                            self.at += 2;
                        }
                    }
                }
                '\'' => {
                    quoted = true;
                    self.at += 1;
                    loop {
                        match self.chars.get(self.at) {
                            None => return Err(Abort::HandBack),
                            Some('\'') => {
                                self.at += 1;
                                break;
                            }
                            Some(&inner) => {
                                plain.push(inner);
                                self.at += 1;
                            }
                        }
                    }
                }
                '"' => {
                    quoted = true;
                    self.at += 1;
                    loop {
                        match self.chars.get(self.at) {
                            None => return Err(Abort::HandBack),
                            Some('"') => {
                                self.at += 1;
                                break;
                            }
                            Some('\\') => match self.chars.get(self.at + 1) {
                                None => return Err(Abort::HandBack),
                                Some('\n') => return Err(Abort::HandBack),
                                Some(&kept) if matches!(kept, '$' | '`' | '"' | '\\') => {
                                    plain.push(kept);
                                    self.at += 2;
                                }
                                Some(&kept) => {
                                    // Anything else keeps its backslash, which is
                                    // what a double-quoted run means.
                                    plain.push('\\');
                                    plain.push(kept);
                                    self.at += 2;
                                }
                            },
                            Some('`') => return Err(Abort::HandBack),
                            Some('$') => {
                                drain(&mut plain, &mut parts);
                                parts.push(self.variable(true)?);
                            }
                            Some(&inner) => {
                                plain.push(inner);
                                self.at += 1;
                            }
                        }
                    }
                }
                '`' => return Err(Abort::HandBack),
                '$' => {
                    drain(&mut plain, &mut parts);
                    parts.push(self.variable(false)?);
                }
                '*' | '?' | '{' | '}' => {
                    // A glob or a brace list would turn into words this reader
                    // has not seen.
                    return Err(Abort::HandBack);
                }
                '[' => {
                    open_bracket = true;
                    plain.push(ch);
                    self.at += 1;
                }
                ']' if open_bracket => return Err(Abort::HandBack),
                '~' if self.at == started_here => {
                    // Tilde expansion is a home directory this reader does not
                    // resolve.
                    return Err(Abort::HandBack);
                }
                other => {
                    plain.push(other);
                    self.at += 1;
                }
            }
        }
        drain(&mut plain, &mut parts);
        let word = Word { parts, quoted };

        // A digit that stands alone and touches a `>` names the descriptor the
        // redirection applies to. Only `2>&1` is in the subset.
        let shape = if quoted { None } else { literal_text(&word) };
        let lone_digit = shape.as_ref().is_some_and(|text| {
            let mut chars = text.chars();
            chars
                .next()
                .is_some_and(|first| first.is_ascii_digit() && chars.next().is_none())
        });
        if lone_digit && self.chars.get(self.at) == Some(&'>') {
            let merge = shape.as_deref() == Some("2")
                && self.chars.get(self.at + 1) == Some(&'&')
                && self.chars.get(self.at + 2) == Some(&'1');
            if !merge {
                return Err(Abort::HandBack);
            }
            self.at += 3;
            if self.chars.get(self.at).is_some_and(|ch| !is_delimiter(*ch)) {
                return Err(Abort::HandBack);
            }
            self.out.push(Token::Merge);
            return Ok(());
        }

        self.out.push(Token::Word(word));
        Ok(())
    }

    /// Read a `$NAME` or `${NAME}` reference, starting at its `$`.
    fn variable(&mut self, quoted: bool) -> Step<Part> {
        self.at += 1;
        if self.chars.get(self.at) == Some(&'{') {
            self.at += 1;
            let mut name = String::new();
            loop {
                match self.chars.get(self.at) {
                    None => return Err(Abort::HandBack),
                    Some('}') => break,
                    Some(&ch) if ch.is_ascii_alphanumeric() || ch == '_' => {
                        name.push(ch);
                        self.at += 1;
                    }
                    // `${NAME:-word}` and its family, `${#NAME}`, `${!NAME}`:
                    // parameter expansion this reader does not carry.
                    Some(_) => return Err(Abort::HandBack),
                }
            }
            if name.is_empty() {
                return Err(Abort::HandBack);
            }
            self.at += 1;
            return Ok(Part::Value { name, quoted });
        }
        let mut name = String::new();
        while let Some(&ch) = self.chars.get(self.at) {
            let wanted = if name.is_empty() {
                ch.is_ascii_alphabetic() || ch == '_'
            } else {
                ch.is_ascii_alphanumeric() || ch == '_'
            };
            if !wanted {
                break;
            }
            name.push(ch);
            self.at += 1;
        }
        if name.is_empty() {
            // `$?`, `$1`, `$@`, `$$` and the rest of the special parameters are
            // values this run cannot stand behind, and `$(` opens a command or
            // an arithmetic substitution; a `$` before anything else is the
            // character itself.
            return match self.chars.get(self.at) {
                Some(ch) if is_special_parameter(*ch) || *ch == '(' => Err(Abort::HandBack),
                _ => Ok(Part::Text('$')),
            };
        }
        Ok(Part::Value { name, quoted })
    }
}

/// Whether `ch` would end a word.
fn is_delimiter(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
    )
}

/// Whether `ch` names a shell parameter this reader does not expand.
fn is_special_parameter(ch: char) -> bool {
    ch.is_ascii_digit() || matches!(ch, '@' | '*' | '#' | '?' | '-' | '$' | '!')
}

/// Move the literal characters gathered so far into the parts of the word.
fn drain(plain: &mut Vec<char>, parts: &mut Vec<Part>) {
    for ch in plain.drain(..) {
        parts.push(Part::Text(ch));
    }
}

/// The word's text when every part is a literal, which is how the digit before
/// a `>` is spotted.
fn literal_text(word: &Word) -> Option<String> {
    let mut text = String::new();
    for part in &word.parts {
        match part {
            Part::Text(ch) => text.push(*ch),
            Part::Value { .. } => return None,
        }
    }
    Some(text)
}

/// Collect tokens into chains of pipelines.
#[derive(Default)]
struct Builder {
    stage: Stage,
    pipeline: Vec<Stage>,
    chains: Vec<Chain>,
    head: Vec<Stage>,
    tail: Vec<(Join, Pipeline)>,
    /// The join waiting for the pipeline it introduces.
    join: Option<Join>,
    /// The redirection waiting for the word that names its target.
    waiting: Option<Waiting>,
    /// Whether the last token was an operator, which may not end a line.
    trailing_operator: bool,
}

impl Builder {
    fn build(mut self, tokens: Vec<Token>) -> Step<Line> {
        for token in tokens {
            match token {
                Token::Word(word) => {
                    self.trailing_operator = false;
                    match self.waiting.take() {
                        Some(Waiting::Out) => self.stage.redirects.push(Redirect::Out(word)),
                        Some(Waiting::Append) => self.stage.redirects.push(Redirect::Append(word)),
                        Some(Waiting::In) => self.stage.redirects.push(Redirect::In(word)),
                        None => self.stage.words.push(word),
                    }
                }
                Token::Out | Token::Append | Token::In => {
                    if self.waiting.is_some() {
                        return Err(Abort::HandBack);
                    }
                    self.trailing_operator = true;
                    self.waiting = Some(match token {
                        Token::Out => Waiting::Out,
                        Token::Append => Waiting::Append,
                        _ => Waiting::In,
                    });
                }
                Token::Merge => {
                    if self.waiting.is_some() {
                        return Err(Abort::HandBack);
                    }
                    self.trailing_operator = false;
                    self.stage.redirects.push(Redirect::Merge);
                }
                Token::Pipe => {
                    if self.waiting.is_some() || self.stage.is_empty() {
                        return Err(Abort::HandBack);
                    }
                    self.trailing_operator = true;
                    self.close_stage();
                }
                Token::Separator => {
                    if self.waiting.is_some() {
                        return Err(Abort::HandBack);
                    }
                    self.trailing_operator = false;
                    self.close_stage();
                    self.close_pipeline()?;
                    self.close_chain()?;
                }
                Token::And | Token::Or => {
                    if self.waiting.is_some() {
                        return Err(Abort::HandBack);
                    }
                    self.trailing_operator = true;
                    self.close_stage();
                    self.close_pipeline()?;
                    self.join = Some(match token {
                        Token::And => Join::And,
                        _ => Join::Or,
                    });
                }
            }
        }
        if self.waiting.is_some() || self.trailing_operator {
            return Err(Abort::HandBack);
        }
        self.close_stage();
        self.close_pipeline()?;
        self.close_chain()?;
        Ok(Line {
            chains: self.chains,
        })
    }

    /// Move the stage under construction into its pipeline.
    fn close_stage(&mut self) {
        if self.stage.is_empty() {
            return;
        }
        let stage = std::mem::take(&mut self.stage);
        self.pipeline.push(stage);
    }

    /// Finish the pipeline under construction and add it to the chain it
    /// belongs to.
    fn close_pipeline(&mut self) -> Step<()> {
        if self.pipeline.is_empty() {
            if self.join.is_some() {
                // `a && || b`: a join with nothing to join.
                return Err(Abort::HandBack);
            }
            return Ok(());
        }
        let stages = std::mem::take(&mut self.pipeline);
        match self.join.take() {
            Some(join) => self.tail.push((join, Pipeline { stages })),
            None => {
                if !self.head.is_empty() {
                    // Two heads can only come from a state this builder does not
                    // reach; refuse rather than lose a pipeline.
                    return Err(Abort::HandBack);
                }
                self.head = stages;
            }
        }
        Ok(())
    }

    /// Finish the chain under construction, which one separator ends.
    fn close_chain(&mut self) -> Step<()> {
        if self.head.is_empty() {
            if !self.tail.is_empty() {
                return Err(Abort::HandBack);
            }
            return Ok(());
        }
        self.chains.push(Chain {
            head: Pipeline {
                stages: std::mem::take(&mut self.head),
            },
            tail: std::mem::take(&mut self.tail),
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Planning: what each stage will do, decided before anything runs
// ---------------------------------------------------------------------------

/// One operand of a command: the spelling the line used, and the path it names.
///
/// The two parts matter differently — the path is what is opened, and the
/// spelling is what the command echoes back (`md5sum notes.txt` prints
/// `notes.txt`) — so both are carried.
struct Operand {
    written: String,
    path: PathBuf,
}

impl Operand {
    fn new(session: &Session<'_>, written: &str) -> Step<Operand> {
        Ok(Operand {
            written: written.to_string(),
            path: resolve_at(session, written)?,
        })
    }
}

/// What a command that answers in one piece produced.
struct Answer {
    stdout: String,
    stderr: String,
    code: i32,
}

impl Answer {
    fn text(stdout: impl Into<String>) -> Answer {
        Answer {
            stdout: stdout.into(),
            stderr: String::new(),
            code: 0,
        }
    }

    fn failure(name: &str, message: impl std::fmt::Display) -> Answer {
        Answer {
            stdout: String::new(),
            stderr: format!("{name}: {message}\n"),
            code: 1,
        }
    }
}

/// What one stage of a pipeline does.
enum Action {
    /// Print nothing and succeed: `true`, `:`, a redirection with no command.
    Nothing,
    /// The whole answer, already worked out.
    Answer(Answer),
    /// The status alone: `false`.
    Status(i32),
    /// Text for stdout, escapes already applied.
    Echo(String),
    /// A format and the arguments it reads.
    Printf { format: String, args: Vec<String> },
    /// A counted sequence.
    Seq(SeqPlan),
    /// Move this run's directory.
    Cd(Operand),
    /// Set variables for this run.
    Export(Vec<(String, Option<String>)>),
    /// Remove variables from this run.
    Unset(Vec<String>),
    /// Wait.
    Sleep(Duration),
    /// End the line, with this status or with the one already reached.
    Exit(Option<i32>),
    /// A formatted moment in time.
    Date(DatePlan),
    /// The `test` predicate.
    Test(TestPlan),
    /// A directory listing.
    Ls(LsPlan),
    /// A walk of one or more trees.
    Find(FindPlan),
    /// A search.
    Grep(GrepPlan),
    /// The head or the tail of one file, or of the stage's input.
    Window(WindowPlan),
    /// A count of lines, words, bytes or characters.
    Wc(WcPlan),
    /// Numbered lines.
    Nl(NlPlan),
    /// One file's facts.
    Stat(Operand),
    /// A line-by-line comparison.
    Diff(DiffPlan),
    /// Ordering.
    Sort(SortPlan),
    /// De-duplication.
    Uniq(UniqPlan),
    /// Column picking.
    Cut(CutPlan),
    /// Character translation.
    Tr(TrPlan),
    /// A field program.
    Awk(AwkPlan),
    /// A JSON filter.
    Jq(JqPlan),
    /// An encoding conversion.
    Iconv(IconvPlan),
    /// A digest.
    Hash(HashPlan),
    /// A tree's size.
    Du(Operand),
    /// One stage's worth of changes to the file system.
    Writes(Vec<WriteOp>),
}

/// One change to the file system, as the write kernel takes it.
struct WriteOp {
    /// The command, for the message a failure carries.
    name: &'static str,
    kind: WriteKind,
}

/// What one operation does.
enum WriteKind {
    MakeDir {
        path: Operand,
        parents: bool,
    },
    Delete {
        path: Operand,
        recursive: bool,
        force: bool,
    },
    Copy {
        from: Operand,
        to: Operand,
        recursive: bool,
    },
    Move {
        from: Operand,
        to: Operand,
    },
    Stamp {
        path: Operand,
        /// Whether a missing file is created or left alone.
        create: bool,
    },
}

/// Decide every stage of the line, and apply the state changes it makes on the
/// way so that a later stage sees the directory and variables an earlier one
/// left.
fn plan(line: &Line, session: &mut Session<'_>) -> Step<Vec<PlannedChain>> {
    let mut out = Vec::with_capacity(line.chains.len());
    for chain in &line.chains {
        session.alive()?;
        let head = plan_pipeline(&chain.head, session, Certainty::Certain)?;
        let mut tail = Vec::with_capacity(chain.tail.len());
        for (join, pipeline) in &chain.tail {
            tail.push((
                *join,
                plan_pipeline(pipeline, session, Certainty::Conditional)?,
            ));
        }
        out.push(PlannedChain { head, tail });
    }
    Ok(out)
}

/// Whether a pipeline is sure to run.
///
/// A chain's head always does; the pipelines after an `&&` or an `||` may not,
/// and a state change this run has to apply while it is still planning cannot
/// live in one of those: the plan would move a directory or set a variable that
/// the run then does not, and every later path would be resolved against a
/// world that never happened.
#[derive(Clone, Copy, PartialEq)]
enum Certainty {
    /// Runs, whatever the statuses are.
    Certain,
    /// Runs only if the pipeline before it agreed.
    Conditional,
}

/// Decide every stage of one pipeline.
fn plan_pipeline(
    pipeline: &Pipeline,
    session: &mut Session<'_>,
    certainty: Certainty,
) -> Step<Vec<PlannedStage>> {
    let last = pipeline.stages.len().saturating_sub(1);
    let mut stages = Vec::with_capacity(pipeline.stages.len());
    for (index, stage) in pipeline.stages.iter().enumerate() {
        let planned = plan_stage(stage, index > 0, index == last, session)?;
        if certainty == Certainty::Conditional
            && matches!(
                planned.action,
                Action::Cd(_) | Action::Export(_) | Action::Unset(_)
            )
        {
            return Err(Abort::HandBack);
        }
        stages.push(planned);
    }
    Ok(stages)
}

/// Decide one stage: its words, where its streams go, and what it does.
fn plan_stage(
    stage: &Stage,
    piped: bool,
    last: bool,
    session: &mut Session<'_>,
) -> Step<PlannedStage> {
    let mut words = Vec::with_capacity(stage.words.len());
    for word in &stage.words {
        if let Some(text) = expand(word, session)? {
            words.push(text);
        }
    }

    // The order the line wrote the redirections in decides what `2>&1` means.
    let mut out = if last { Route::Stdout } else { Route::Pipe };
    let mut err = Route::Stderr;
    let mut stdin = if piped { Stdin::Pipe } else { Stdin::Nothing };
    let mut outputs = 0;
    let mut inputs = 0;
    for redirect in &stage.redirects {
        match redirect {
            Redirect::Out(word) | Redirect::Append(word) => {
                outputs += 1;
                if outputs > 1 {
                    // Two output redirections create two files, and only one of
                    // them receives the text; this run writes one.
                    return Err(Abort::HandBack);
                }
                let target = redirect_target(word, session)?;
                out = Route::File {
                    path: target,
                    append: matches!(redirect, Redirect::Append(_)),
                };
            }
            Redirect::Merge => err = out.clone(),
            Redirect::In(word) => {
                inputs += 1;
                if inputs > 1 {
                    return Err(Abort::HandBack);
                }
                stdin = Stdin::File(redirect_target(word, session)?);
            }
        }
    }

    let name = words.first().cloned().unwrap_or_default();
    let action = if words.is_empty() {
        Action::Nothing
    } else {
        plan_action(&name, &words[1..], &stdin, session)?
    };
    Ok(PlannedStage {
        name,
        action,
        out,
        err,
        stdin,
    })
}

/// The path a redirection's word names.
fn redirect_target(word: &Word, session: &Session<'_>) -> Step<PathBuf> {
    match expand(word, session)? {
        Some(text) => resolve_at(session, &text),
        // `> $EMPTY` is a syntax error in a shell, and a target this run cannot
        // name is a reason to hand the line back.
        None => Err(Abort::HandBack),
    }
}

/// Expand one word against this run's variables.
///
/// `None` means the word leaves the line entirely, which is what a shell does
/// with an unquoted expansion that came out empty. A value the shell would
/// split on `IFS` or expand a glob out of is a value this run will not pretend
/// to have reproduced, so it hands the line back.
fn expand(word: &Word, session: &Session<'_>) -> Step<Option<String>> {
    let mut text = String::new();
    let mut live = word.quoted;
    for part in &word.parts {
        match part {
            Part::Text(ch) => {
                text.push(*ch);
                live = true;
            }
            Part::Value { name, quoted } => {
                let value = session.var(name).cloned().unwrap_or_default();
                if !*quoted {
                    let splits = value
                        .chars()
                        .any(|ch| ch.is_whitespace() || matches!(ch, '*' | '?' | '['));
                    if splits {
                        return Err(Abort::HandBack);
                    }
                    if !value.is_empty() {
                        live = true;
                    }
                }
                text.push_str(&value);
            }
        }
    }
    Ok(if live { Some(text) } else { None })
}

/// Resolve a path written on the command line against this run's directory.
///
/// A path that is already absolute is normalised but not touched; a path with a
/// root and no prefix (a Windows `\dir`, or `/dir`) names a drive the line did
/// not say, so it is handed back rather than guessed at.
fn resolve_at(session: &Session<'_>, written: &str) -> Step<PathBuf> {
    if written.is_empty() {
        return Err(Abort::HandBack);
    }
    let path = Path::new(written);
    if path.is_absolute() {
        return Ok(normalize(path));
    }
    if path.has_root() {
        return Err(Abort::HandBack);
    }
    Ok(normalize(&session.cwd.join(path)))
}

/// Drop `.` and `..` from a path without asking the filesystem anything.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => out.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(part.as_os_str()),
            },
            Component::Normal(name) => out.push(name),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// A path as it is printed: `/` between the parts, and without the verbatim
/// prefix that canonicalisation adds on Windows.
fn slashify(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    match text.strip_prefix("//?/") {
        Some(rest) if rest.len() > 3 && rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => text,
    }
}

/// The letters of a flag word, refusing any this command does not take.
fn flag_letters(arg: &str, allowed: &str) -> Step<Vec<char>> {
    if arg.len() < 2 || !arg.starts_with('-') || arg.starts_with("--") || arg == "-" {
        return Err(Abort::HandBack);
    }
    let mut letters = Vec::with_capacity(arg.len());
    for ch in arg[1..].chars() {
        if !allowed.contains(ch) {
            return Err(Abort::HandBack);
        }
        letters.push(ch);
    }
    Ok(letters)
}

/// A flag's value: either the rest of the same word, or the next word.
fn flag_value(args: &[String], at: &mut usize, attached: &str) -> Step<String> {
    if !attached.is_empty() {
        return Ok(attached.to_string());
    }
    *at += 1;
    match args.get(*at) {
        Some(value) => Ok(value.clone()),
        None => Err(Abort::HandBack),
    }
}

/// A count, or a line handed back.
fn count_of(text: &str) -> Step<usize> {
    text.parse::<usize>().map_err(|_| Abort::HandBack)
}

/// A finite duration for `sleep`, in the shapes the command accepts.
fn duration_of(text: &str) -> Option<Duration> {
    let (number, scale) = match text.chars().last() {
        Some('s') => (&text[..text.len() - 1], 1.0),
        Some('m') => (&text[..text.len() - 1], 60.0),
        Some('h') => (&text[..text.len() - 1], 3600.0),
        Some('d') => (&text[..text.len() - 1], 86_400.0),
        _ => (text, 1.0),
    };
    let value = number.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    // A number a duration cannot hold is a number the command rejects.
    Duration::try_from_secs_f64(value * scale).ok()
}

/// One variable assignment of `export`.
fn assignment(text: &str) -> Option<(String, Option<String>)> {
    let (name, value) = match text.split_once('=') {
        Some((name, value)) => (name, Some(value.to_string())),
        None => (text, None),
    };
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return None;
    }
    Some((name.to_string(), value))
}

/// Whether `name` could be a variable.
fn is_name(name: &str) -> bool {
    assignment(name).is_some_and(|(_, value)| value.is_none())
}

// ---------------------------------------------------------------------------
// Deciding what a command does
// ---------------------------------------------------------------------------

/// Decide one command: the name, the words after it, and where its input comes
/// from.
///
/// Every arm either produces an action this module can carry out, or hands the
/// line back because the command, a flag or a construct is outside the subset.
fn plan_action(
    name: &str,
    args: &[String],
    stdin: &Stdin,
    session: &mut Session<'_>,
) -> Step<Action> {
    match name {
        "echo" => Ok(Action::Echo(echo_text(args))),
        "printf" => plan_printf(args),
        "seq" => plan_seq(args),
        "pwd" => plan_pwd(args, session),
        "cd" => plan_cd(args, session),
        "export" => plan_export(args, session),
        "unset" => plan_unset(args, session),
        "true" | ":" => Ok(Action::Nothing),
        "false" => Ok(Action::Status(1)),
        "test" => plan_test(args, false, session),
        "[" => plan_test(args, true, session),
        "env" => plan_env(args, session),
        "printenv" => plan_printenv(args, session),
        "date" => plan_date(args, session),
        "hostname" => plan_hostname(args, session),
        "whoami" => plan_whoami(args, session),
        "sleep" => plan_sleep(args),
        "exit" => plan_exit(args),
        "cat" => plan_window(args, stdin, session, WindowMode::Whole),
        "head" => plan_window(args, stdin, session, WindowMode::Head(10)),
        "tail" => plan_window(args, stdin, session, WindowMode::Tail(10)),
        "wc" => plan_wc(args, stdin, session),
        "nl" => plan_nl(args, stdin, session),
        "stat" => plan_stat(args, session),
        "diff" => plan_diff(args, session),
        "sort" => plan_sort(args, stdin, session),
        "uniq" => plan_uniq(args, stdin, session),
        "cut" => plan_cut(args, stdin, session),
        "tr" => plan_tr(args, stdin),
        "awk" => plan_awk(args, stdin, session),
        "jq" => plan_jq(args, stdin, session),
        "iconv" => plan_iconv(args, stdin, session),
        "md5sum" | "sha1sum" | "sha256sum" | "sha384sum" | "sha512sum" => {
            plan_hash(name, args, session)
        }
        "basename" => plan_basename(args),
        "dirname" => plan_dirname(args),
        "realpath" => plan_realpath(args, session),
        "ls" => plan_ls(args, session),
        "find" => plan_find(args, session),
        "du" => plan_du(args, session),
        "which" => plan_which(args, session),
        "mkdir" => plan_make_dir(args, session),
        "rm" => plan_delete(args, session),
        "cp" => plan_copy(args, session),
        "mv" => plan_move(args, session),
        "touch" => plan_stamp(args, session),
        "grep" => plan_grep(args, stdin, session, Dialect::Basic),
        "rg" => plan_grep(args, stdin, session, Dialect::Extended),
        // An external program, a reserved word, or a command this module does
        // not model: the caller's shell knows what to do with it.
        _ => Err(Abort::HandBack),
    }
}

// ----------------------------------------------------------------------- echo

/// `echo`'s text, after its flags.
///
/// The flags are the short cluster the command family accepts — `-n`, `-e` and
/// `-E` in any order, later winning — and an argument that is not made of those
/// letters is text, which is why `echo -x` prints `-x`.
fn echo_text(args: &[String]) -> String {
    let mut newline = true;
    let mut escapes = false;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        let cluster = arg.len() > 1
            && arg.starts_with('-')
            && arg[1..].chars().all(|ch| matches!(ch, 'n' | 'e' | 'E'));
        if !cluster {
            break;
        }
        for ch in arg[1..].chars() {
            match ch {
                'n' => newline = false,
                'e' => escapes = true,
                _ => escapes = false,
            }
        }
        index += 1;
    }
    let joined = args[index..].join(" ");
    let mut text = if escapes {
        unescape(&joined, Escapes::Echo)
    } else {
        joined
    };
    if newline {
        text.push('\n');
    }
    text
}

// --------------------------------------------------------------------- printf

/// `printf`: a format, the arguments it reads, and nothing else.
fn plan_printf(args: &[String]) -> Step<Action> {
    let args = match args.first() {
        Some(first) if first == "--" => &args[1..],
        _ => args,
    };
    let Some(format) = args.first() else {
        // The command with no format prints nothing at all.
        return Ok(Action::Printf {
            format: String::new(),
            args: Vec::new(),
        });
    };
    if !format_is_supported(format) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Printf {
        format: format.clone(),
        args: args[1..].to_vec(),
    })
}

// ------------------------------------------------------------------------ seq

/// A counted sequence: where it starts, how far it steps, and where it stops.
struct SeqPlan {
    start: f64,
    step: f64,
    end: f64,
    /// How many digits to keep after the point, from the widest operand.
    decimals: usize,
    separator: String,
    /// Pad the numbers to one width with zeros.
    pad: bool,
}

/// `seq`, in the three shapes it takes: one operand, two, or three.
fn plan_seq(args: &[String]) -> Step<Action> {
    let mut separator = "\n".to_string();
    let mut pad = false;
    let mut numbers: Vec<String> = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "-w" {
            pad = true;
            index += 1;
        } else if let Some(rest) = arg.strip_prefix("-s") {
            separator = flag_value(args, &mut index, rest)?;
            index += 1;
        } else if arg.starts_with('-') && numbers.is_empty() && arg.len() > 1 {
            // `-f`, `--help` and anything else: a shape this run does not make.
            return Err(Abort::HandBack);
        } else {
            numbers.push(arg.clone());
            index += 1;
        }
    }
    let mut values = numbers.iter().map(|text| number_text(text));
    let (start, step, end) = match numbers.len() {
        1 => (Ok(1.0), Ok(1.0), values.next().unwrap_or(Err(()))),
        2 => (
            values.next().unwrap_or(Err(())),
            Ok(1.0),
            values.next().unwrap_or(Err(())),
        ),
        3 => (
            values.next().unwrap_or(Err(())),
            values.next().unwrap_or(Err(())),
            values.next().unwrap_or(Err(())),
        ),
        _ => return Err(Abort::HandBack),
    };
    let (Ok(start), Ok(step), Ok(end)) = (start, step, end) else {
        // An operand that is not a number is a message the real command writes
        // and this one would have to invent.
        return Err(Abort::HandBack);
    };
    if step == 0.0 {
        return Err(Abort::HandBack);
    }
    let decimals = numbers
        .iter()
        .map(|text| match text.split_once('.') {
            Some((_, fraction)) => fraction.trim_end_matches(['f', 'F']).len(),
            None => 0,
        })
        .max()
        .unwrap_or(0);
    Ok(Action::Seq(SeqPlan {
        start,
        step,
        end,
        decimals,
        separator,
        pad,
    }))
}

/// A number as `seq` reads it, or `Err` when it is not one.
fn number_text(text: &str) -> std::result::Result<f64, ()> {
    text.parse::<f64>().map_err(|_| ())
}

// ------------------------------------------------------------------------ pwd

fn plan_pwd(args: &[String], session: &Session<'_>) -> Step<Action> {
    if !args.is_empty() {
        return Err(Abort::HandBack);
    }
    Ok(Action::Answer(Answer::text(format!(
        "{}\n",
        slashify(&session.cwd)
    ))))
}

// ------------------------------------------------------------------------- cd

fn plan_cd(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    let target = match args {
        [] => match session
            .var("HOME")
            .or_else(|| session.var("USERPROFILE"))
            .cloned()
        {
            Some(home) => home,
            None => {
                return Ok(Action::Answer(Answer {
                    stdout: String::new(),
                    stderr: "cd: HOME is not set\n".to_string(),
                    code: 1,
                }))
            }
        },
        [only] if only == "-" => return Err(Abort::HandBack),
        [only] => only.clone(),
        _ => return Err(Abort::HandBack),
    };
    if session.writing {
        // The directory may be about to appear, or to disappear: a path resolved
        // now would be a guess about a tree this line is still changing.
        return Err(Abort::HandBack);
    }
    let operand = Operand::new(session, &target)?;
    if operand.path.is_dir() {
        // Later stages of this line resolve against the directory it moved to.
        session.cwd = operand.path.clone();
    }
    Ok(Action::Cd(operand))
}

// ------------------------------------------------------------ export & unset

fn plan_export(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    if args.is_empty() || (args.len() == 1 && args[0] == "-p") {
        let mut out = String::new();
        for (name, value) in &session.vars {
            out.push_str(&format!("export {name}=\"{value}\"\n"));
        }
        return Ok(Action::Answer(Answer::text(out)));
    }
    let mut pairs = Vec::with_capacity(args.len());
    for arg in args {
        match assignment(arg) {
            Some(pair) => pairs.push(pair),
            None => {
                return Ok(Action::Answer(Answer::failure(
                    "export",
                    format!("`{arg}` is not a valid identifier"),
                )))
            }
        }
    }
    for (name, value) in &pairs {
        session
            .vars
            .insert(name.clone(), value.clone().unwrap_or_default());
    }
    Ok(Action::Export(pairs))
}

fn plan_unset(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    if args.is_empty() {
        return Ok(Action::Answer(Answer::text(String::new())));
    }
    for arg in args {
        if !is_name(arg) {
            return Ok(Action::Answer(Answer::failure(
                "unset",
                format!("`{arg}` is not a valid identifier"),
            )));
        }
    }
    for arg in args {
        session.vars.remove(arg);
    }
    Ok(Action::Unset(args.to_vec()))
}

// ------------------------------------------------------------ env & printenv

fn plan_env(args: &[String], session: &Session<'_>) -> Step<Action> {
    if !args.is_empty() {
        // `env NAME=VALUE command` runs a program, and a program is not this
        // module's business.
        return Err(Abort::HandBack);
    }
    let mut out = String::new();
    for (name, value) in &session.vars {
        out.push_str(&format!("{name}={value}\n"));
    }
    Ok(Action::Answer(Answer::text(out)))
}

fn plan_printenv(args: &[String], session: &Session<'_>) -> Step<Action> {
    if args.is_empty() {
        return plan_env(args, session);
    }
    let mut out = String::new();
    let mut code = 0;
    for name in args {
        match session.var(name) {
            Some(value) => {
                out.push_str(value);
                out.push('\n');
            }
            None => code = 1,
        }
    }
    Ok(Action::Answer(Answer {
        stdout: out,
        stderr: String::new(),
        code,
    }))
}

// ----------------------------------------------------------------------- date

/// A moment in time, and the shape to print it in.
struct DatePlan {
    /// Seconds east of UTC.
    offset: i64,
    /// The zone's name, as `%Z` prints it.
    zone: String,
    /// The format, with its `%` fields still in it.
    format: String,
}

/// The weekdays `%a` and `%A` print, from Sunday.
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// The months `%b` and `%B` print.
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn plan_date(args: &[String], session: &Session<'_>) -> Step<Action> {
    let mut utc = false;
    let mut precision: Option<String> = None;
    let mut custom: Option<String> = None;
    for arg in args {
        if arg == "-u" || arg == "--utc" || arg == "--universal" {
            utc = true;
        } else if arg == "-I" || arg == "--iso-8601" {
            precision = Some("date".to_string());
            custom = None;
        } else if let Some(spec) = arg.strip_prefix("--iso-8601=") {
            precision = Some(iso_precision(spec)?);
            custom = None;
        } else if let Some(spec) = arg.strip_prefix("-I") {
            precision = Some(iso_precision(spec)?);
            custom = None;
        } else if let Some(format) = arg.strip_prefix('+') {
            custom = Some(format.to_string());
        } else if arg.starts_with('-') && arg.len() > 1 {
            // A cluster of letters, of which only `u` is in the subset.
            for letter in flag_letters(arg, "u")? {
                if letter != 'u' {
                    return Err(Abort::HandBack);
                }
                utc = true;
            }
        } else {
            // `date --set` and a bare operand set the clock, which this run does
            // not do.
            return Err(Abort::HandBack);
        }
    }

    // A local zone is a name and an offset this run has to be told, and the
    // caller's `TZ` is the only place it may read one from.
    let (offset, zone) = if utc {
        (0, "UTC".to_string())
    } else {
        match session.var("TZ").and_then(|text| parse_zone(text)) {
            Some(zone) => zone,
            // Without a zone the local time is a guess, and the real command is
            // the one that knows it.
            None => return Err(Abort::HandBack),
        }
    };

    let suffix = if utc { "Z" } else { "%:z" };
    let format = match (custom, precision.as_deref()) {
        (Some(custom), _) => custom,
        (None, Some("minutes")) => format!("%Y-%m-%dT%H:%M{suffix}"),
        (None, Some("seconds")) => format!("%Y-%m-%dT%H:%M:%S{suffix}"),
        (None, Some(_)) => "%Y-%m-%d".to_string(),
        (None, None) => "%a %b %e %H:%M:%S %Z %Y".to_string(),
    };

    // The fields are checked here, where handing the line back is still safe.
    if let Err(message) = render_date(&format, 0, offset, &zone) {
        return Ok(Action::Answer(Answer::failure("date", message)));
    }
    Ok(Action::Date(DatePlan {
        offset,
        zone,
        format,
    }))
}

/// The precision an `-I` argument asks for.
fn iso_precision(spec: &str) -> Step<String> {
    match spec {
        "" | "date" => Ok("date".to_string()),
        "minutes" => Ok("minutes".to_string()),
        "seconds" => Ok("seconds".to_string()),
        _ => Err(Abort::HandBack),
    }
}

/// A POSIX `TZ` of the fixed-offset form: a name and an offset, with no summer
/// time and no rule list.
///
/// The offset is what would be added to local time to reach UTC, so `ICT-7` is
/// seven hours east of it. A zone with a summer half is not a fixed offset and
/// is not read here.
fn parse_zone(text: &str) -> Option<(i64, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let mut name = String::new();
    while let Some(&ch) = chars.get(at) {
        if ch.is_ascii_alphabetic() {
            name.push(ch);
            at += 1;
        } else {
            break;
        }
    }
    if name.len() < 3 {
        return None;
    }
    // The sign is optional in the standard and `UTC0` is the form most machines
    // write, so an unsigned offset is a western one.
    let west = match chars.get(at)? {
        '+' => {
            at += 1;
            1
        }
        '-' => {
            at += 1;
            -1
        }
        _ => 1,
    };
    let mut magnitude = 0i64;
    let mut digits = 0;
    while let Some(&ch) = chars.get(at) {
        let Some(digit) = ch.to_digit(10) else { break };
        magnitude = magnitude.checked_mul(10)?.checked_add(i64::from(digit))?;
        at += 1;
        digits += 1;
    }
    if digits == 0 || digits > 2 {
        return None;
    }
    let mut seconds = magnitude.checked_mul(3600)?;
    let mut part = 0;
    while chars.get(at) == Some(&':') && part < 2 {
        at += 1;
        let mut value = 0i64;
        let mut count = 0;
        while let Some(&ch) = chars.get(at) {
            let Some(digit) = ch.to_digit(10) else { break };
            value = value.checked_mul(10)?.checked_add(i64::from(digit))?;
            at += 1;
            count += 1;
        }
        if count != 2 {
            return None;
        }
        seconds = seconds.checked_add(if part == 0 { value * 60 } else { value })?;
        part += 1;
    }
    if at != chars.len() {
        // A summer half, or a rule list this run would have to evaluate.
        return None;
    }
    Some((-west * seconds, name))
}

/// The `date` of this moment, in the zone the plan named.
fn run_date(plan: &DatePlan) -> (String, String, i32) {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    match render_date(&plan.format, epoch, plan.offset, &plan.zone) {
        Ok(text) => (format!("{text}\n"), String::new(), 0),
        Err(message) => (String::new(), format!("date: {message}\n"), 1),
    }
}

/// The calendar fields of one instant.
struct Moment {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    /// The day of the week, from Sunday.
    weekday: usize,
    /// The day of the year, from 1.
    day_of_year: u32,
    epoch: i64,
}

/// Break an instant into the fields a format reads.
fn moment_of(epoch: i64, offset: i64) -> Moment {
    let local = epoch.saturating_add(offset);
    let days = local.div_euclid(86_400);
    let rest = local.rem_euclid(86_400);
    let (year, month, day, day_of_year) = calendar_from_days(days);
    Moment {
        year,
        month,
        day,
        hour: (rest / 3600) as u32,
        minute: ((rest % 3600) / 60) as u32,
        second: (rest % 60) as u32,
        // The epoch's first day was a Thursday.
        weekday: (days + 4).rem_euclid(7) as usize,
        day_of_year,
        epoch,
    }
}

/// Whether a year has a February the twenty-ninth.
fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// How many days a year has.
fn year_length(year: i64) -> i64 {
    if is_leap(year) {
        366
    } else {
        365
    }
}

/// The year, month, day and day-of-year of a count of days since 1970-01-01.
///
/// One year at a time is fast enough for any date a command prints, and it is a
/// walk anyone can check against a calendar.
fn calendar_from_days(days: i64) -> (i64, u32, u32, u32) {
    let mut left = days;
    let mut year = 1970;
    loop {
        let length = year_length(year);
        if left >= length {
            left -= length;
            year += 1;
        } else if left < 0 {
            year -= 1;
            left += year_length(year);
        } else {
            break;
        }
    }
    let lengths = [
        31,
        if is_leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    let mut passed = 0;
    while month < 12 && left >= lengths[month] {
        left -= lengths[month];
        passed += lengths[month];
        month += 1;
    }
    (
        year,
        (month + 1) as u32,
        (left + 1) as u32,
        (passed + left + 1) as u32,
    )
}

/// One format, filled in.
fn render_date(
    format: &str,
    epoch: i64,
    offset: i64,
    zone: &str,
) -> std::result::Result<String, String> {
    let now = moment_of(epoch, offset);
    let weekday = WEEKDAYS[now.weekday];
    let month = MONTHS[(now.month as usize).clamp(1, 12) - 1];
    let off_sign = if offset < 0 { '-' } else { '+' };
    let off_abs = offset.unsigned_abs();
    let (off_hour, off_minute) = (off_abs / 3600, (off_abs % 3600) / 60);
    let hour12 = if now.hour.is_multiple_of(12) {
        12
    } else {
        now.hour % 12
    };

    let mut out = String::with_capacity(format.len() + 16);
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('Y') => out.push_str(&format!("{:04}", now.year)),
            Some('y') => out.push_str(&format!("{:02}", now.year.rem_euclid(100))),
            Some('C') => out.push_str(&format!("{:02}", now.year.div_euclid(100))),
            Some('m') => out.push_str(&format!("{:02}", now.month)),
            Some('d') => out.push_str(&format!("{:02}", now.day)),
            Some('e') => out.push_str(&format!("{:>2}", now.day)),
            Some('j') => out.push_str(&format!("{:03}", now.day_of_year)),
            Some('H') => out.push_str(&format!("{:02}", now.hour)),
            Some('I') => out.push_str(&format!("{hour12:02}")),
            Some('M') => out.push_str(&format!("{:02}", now.minute)),
            Some('S') => out.push_str(&format!("{:02}", now.second)),
            Some('p') => out.push_str(if now.hour < 12 { "AM" } else { "PM" }),
            Some('s') => out.push_str(&now.epoch.to_string()),
            Some('F') => out.push_str(&format!("{:04}-{:02}-{:02}", now.year, now.month, now.day)),
            Some('D') => out.push_str(&format!(
                "{:02}/{:02}/{:02}",
                now.month,
                now.day,
                now.year.rem_euclid(100)
            )),
            Some('T') => out.push_str(&format!(
                "{:02}:{:02}:{:02}",
                now.hour, now.minute, now.second
            )),
            Some('R') => out.push_str(&format!("{:02}:{:02}", now.hour, now.minute)),
            Some('a') => out.extend(weekday.chars().take(3)),
            Some('A') => out.push_str(weekday),
            Some('b') | Some('h') => out.extend(month.chars().take(3)),
            Some('B') => out.push_str(month),
            Some('u') => {
                let day = if now.weekday == 0 { 7 } else { now.weekday };
                out.push_str(&day.to_string());
            }
            Some('w') => out.push_str(&now.weekday.to_string()),
            Some('Z') => out.push_str(zone),
            Some('z') => out.push_str(&format!("{off_sign}{off_hour:02}{off_minute:02}")),
            Some(':') if chars.clone().next() == Some('z') => {
                chars.next();
                out.push_str(&format!("{off_sign}{off_hour:02}:{off_minute:02}"));
            }
            Some(other) => return Err(format!("unsupported format specifier '%{other}'")),
            None => out.push('%'),
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ hostname/whoami

fn plan_hostname(args: &[String], session: &Session<'_>) -> Step<Action> {
    if !args.is_empty() {
        return Err(Abort::HandBack);
    }
    match session
        .var("COMPUTERNAME")
        .or_else(|| session.var("HOSTNAME"))
        .cloned()
    {
        Some(name) => Ok(Action::Answer(Answer::text(format!("{name}\n")))),
        // The operating system owns this name, and asking it would read state
        // outside the request.
        None => Err(Abort::HandBack),
    }
}

fn plan_whoami(args: &[String], session: &Session<'_>) -> Step<Action> {
    if !args.is_empty() {
        return Err(Abort::HandBack);
    }
    match session
        .var("USERNAME")
        .or_else(|| session.var("USER"))
        .or_else(|| session.var("LOGNAME"))
        .cloned()
    {
        Some(name) => Ok(Action::Answer(Answer::text(format!("{name}\n")))),
        None => Err(Abort::HandBack),
    }
}

// ---------------------------------------------------------------------- sleep

fn plan_sleep(args: &[String]) -> Step<Action> {
    if args.is_empty() {
        return Ok(Action::Answer(Answer::failure("sleep", "missing operand")));
    }
    let mut total = Duration::ZERO;
    for arg in args {
        match duration_of(arg) {
            Some(each) => total = total.saturating_add(each),
            None => {
                return Ok(Action::Answer(Answer::failure(
                    "sleep",
                    format!("invalid time interval `{arg}`"),
                )))
            }
        }
    }
    Ok(Action::Sleep(total))
}

// ----------------------------------------------------------------------- exit

fn plan_exit(args: &[String]) -> Step<Action> {
    match args {
        [] => Ok(Action::Exit(None)),
        [only] => match only.parse::<i64>() {
            Ok(code) => Ok(Action::Exit(Some((code % 256) as i32))),
            // A status that is not a number is a message the real shell writes
            // and this one would have to invent.
            Err(_) => Err(Abort::HandBack),
        },
        _ => Err(Abort::HandBack),
    }
}

// ----------------------------------------------------------------------- test

/// The `test` predicate, with the directory its paths resolve against.
struct TestPlan {
    words: Vec<String>,
    bracket: bool,
    base: PathBuf,
}

fn plan_test(args: &[String], bracket: bool, session: &Session<'_>) -> Step<Action> {
    let words = if bracket {
        if args.last().map(String::as_str) != Some("]") {
            return Ok(Action::Answer(Answer {
                stdout: String::new(),
                stderr: "[: missing `]`\n".to_string(),
                code: 2,
            }));
        }
        args[..args.len() - 1].to_vec()
    } else {
        args.to_vec()
    };
    Ok(Action::Test(TestPlan {
        words,
        bracket,
        base: session.cwd.clone(),
    }))
}

// ------------------------------------------------------------------ cat/head/tail

/// Which window of its input a stage asks for.
#[derive(Clone, Copy)]
enum WindowMode {
    /// Every line of every operand.
    Whole,
    /// The first `n` lines.
    Head(usize),
    /// The last `n` lines.
    Tail(usize),
}

/// A window of one file, or of the stage's input.
struct WindowPlan {
    mode: WindowMode,
    /// The files named on the command line; empty means the stage's input.
    sources: Vec<Operand>,
}

fn plan_window(
    args: &[String],
    stdin: &Stdin,
    session: &Session<'_>,
    default_mode: WindowMode,
) -> Step<Action> {
    let mut mode = default_mode;
    let mut sources = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        // `-n 3`, `-n3` and the short `-3` all name a count.
        let count = if let Some(rest) = arg.strip_prefix("-n") {
            Some(flag_value(args, &mut index, rest)?)
        } else if arg.len() > 1
            && arg.starts_with('-')
            && arg[1..].chars().all(|c| c.is_ascii_digit())
        {
            Some(arg[1..].to_string())
        } else if arg.starts_with('-') {
            // `-c`, `-q`, `-v`, `-f`, the long forms, and `-` for the standard
            // input: shapes a window this run does not cut.
            return Err(Abort::HandBack);
        } else {
            None
        };
        match count {
            Some(text) => {
                let lines = count_of(&text)?;
                mode = match default_mode {
                    // A whole file has no count to take, so the flag belongs to
                    // a command this run is not answering.
                    WindowMode::Whole => return Err(Abort::HandBack),
                    WindowMode::Head(_) => WindowMode::Head(lines),
                    WindowMode::Tail(_) => WindowMode::Tail(lines),
                };
            }
            None => sources.push(Operand::new(session, arg)?),
        }
        index += 1;
    }
    if sources.is_empty() {
        // With no file to read the command reads its input, and an input that
        // is the caller's terminal is not something this run has.
        if matches!(stdin, Stdin::Nothing) {
            return Err(Abort::HandBack);
        }
    } else if !matches!(mode, WindowMode::Whole) && sources.len() > 1 {
        // Several operands make the real command print a header for each file.
        return Err(Abort::HandBack);
    }
    Ok(Action::Window(WindowPlan { mode, sources }))
}

// ------------------------------------------------------------------------- wc

/// Which columns `wc` counts.
struct WcPlan {
    lines: bool,
    words: bool,
    bytes: bool,
    chars: bool,
    sources: Vec<Operand>,
}

fn plan_wc(args: &[String], stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut plan = WcPlan {
        lines: false,
        words: false,
        bytes: false,
        chars: false,
        sources: Vec::new(),
    };
    let mut chosen = false;
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            for letter in flag_letters(arg, "lwcm")? {
                chosen = true;
                match letter {
                    'l' => plan.lines = true,
                    'w' => plan.words = true,
                    'c' => plan.bytes = true,
                    _ => plan.chars = true,
                }
            }
        } else if arg == "-" {
            return Err(Abort::HandBack);
        } else {
            plan.sources.push(Operand::new(session, arg)?);
        }
    }
    if !chosen {
        plan.lines = true;
        plan.words = true;
        plan.bytes = true;
    }
    if plan.sources.is_empty() && matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Wc(plan))
}

// ------------------------------------------------------------------------- nl

/// How `nl` numbers its lines.
struct NlPlan {
    width: usize,
    separator: String,
    first: usize,
    /// Number blank lines too.
    number_blank: bool,
    sources: Vec<Operand>,
}

fn plan_nl(args: &[String], stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut plan = NlPlan {
        width: 6,
        separator: "\t".to_string(),
        first: 1,
        number_blank: false,
        sources: Vec::new(),
    };
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some(rest) = arg.strip_prefix("-b") {
            let style = flag_value(args, &mut index, rest)?;
            plan.number_blank = match style.as_str() {
                "a" => true,
                "t" => false,
                _ => return Err(Abort::HandBack),
            };
        } else if let Some(rest) = arg.strip_prefix("-w") {
            plan.width = count_of(&flag_value(args, &mut index, rest)?)?;
        } else if let Some(rest) = arg.strip_prefix("-s") {
            plan.separator = flag_value(args, &mut index, rest)?;
        } else if let Some(rest) = arg.strip_prefix("-v") {
            plan.first = count_of(&flag_value(args, &mut index, rest)?)?;
        } else if arg.starts_with('-') && arg != "-" {
            return Err(Abort::HandBack);
        } else {
            plan.sources.push(Operand::new(session, arg)?);
        }
        index += 1;
    }
    if plan.sources.is_empty() && matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Nl(plan))
}

// ----------------------------------------------------------------------- stat

fn plan_stat(args: &[String], session: &Session<'_>) -> Step<Action> {
    match args {
        [only] if !only.starts_with('-') => Ok(Action::Stat(Operand::new(session, only)?)),
        _ => Err(Abort::HandBack),
    }
}

// ----------------------------------------------------------------------- diff

/// Two files, and how much of each hunk's surroundings to print.
struct DiffPlan {
    left: Operand,
    right: Operand,
    context: usize,
}

fn plan_diff(args: &[String], session: &Session<'_>) -> Step<Action> {
    let mut context = 3;
    let mut operands = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "-u" || arg == "--unified" {
            context = 3;
        } else if let Some(rest) = arg.strip_prefix("-U") {
            context = count_of(&flag_value(args, &mut index, rest)?)?;
        } else if let Some(rest) = arg.strip_prefix("--unified=") {
            context = count_of(rest)?;
        } else if arg.starts_with('-') {
            // A flag this run does not read, or the standard input as an
            // operand, which the comparison kernel cannot take.
            return Err(Abort::HandBack);
        } else {
            operands.push(Operand::new(session, arg)?);
        }
        index += 1;
    }
    match operands.len() {
        2 => {
            let mut operands = operands.into_iter();
            let left = operands.next().ok_or(Abort::HandBack)?;
            let right = operands.next().ok_or(Abort::HandBack)?;
            Ok(Action::Diff(DiffPlan {
                left,
                right,
                context,
            }))
        }
        // Zero operands has nothing to compare and three is a shape the real
        // command turns into something else.
        _ => Err(Abort::HandBack),
    }
}

// ----------------------------------------------------------------------- sort

/// Ordering options and the files they apply to.
struct SortPlan {
    opts: SortOptions,
    sources: Vec<Operand>,
}

fn plan_sort(args: &[String], stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut opts = SortOptions::default();
    let mut sources = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            for letter in flag_letters(arg, "rnufc")? {
                match letter {
                    'r' => opts.reverse = true,
                    'n' => opts.numeric = true,
                    'u' => opts.unique = true,
                    'f' => opts.ignore_case = true,
                    _ => opts.check = true,
                }
            }
        } else if arg == "-" {
            return Err(Abort::HandBack);
        } else {
            sources.push(Operand::new(session, arg)?);
        }
    }
    if sources.is_empty() && matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Sort(SortPlan { opts, sources }))
}

// ----------------------------------------------------------------------- uniq

/// De-duplication options and the file they apply to.
struct UniqPlan {
    opts: UniqueOptions,
    source: Option<Operand>,
}

fn plan_uniq(args: &[String], stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut opts = UniqueOptions::default();
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            for letter in flag_letters(arg, "cid")? {
                match letter {
                    'c' => opts.count = true,
                    'i' => opts.ignore_case = true,
                    _ => opts.only_repeated = true,
                }
            }
        } else if arg == "-" {
            return Err(Abort::HandBack);
        } else {
            operands.push(Operand::new(session, arg)?);
        }
    }
    let source = match operands.len() {
        0 => None,
        // A second operand is the file the answer is written to, which is a
        // write this module does not make.
        1 => Some(operands.remove(0)),
        _ => return Err(Abort::HandBack),
    };
    if source.is_none() && matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Uniq(UniqPlan { opts, source }))
}

// ------------------------------------------------------------------------ cut

/// Column-picking options and the files they apply to.
struct CutPlan {
    opts: ColumnOptions,
    selection: Selection,
    sources: Vec<Operand>,
}

fn plan_cut(args: &[String], stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut opts = ColumnOptions::default();
    let mut sources = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some(rest) = arg.strip_prefix("--output-delimiter=") {
            opts.output_delimiter = Some(single_char(rest)?);
        } else if arg == "--complement" {
            opts.complement = true;
        } else if let Some(rest) = arg.strip_prefix("--delimiter=") {
            opts.delimiter = Some(single_char(rest)?);
        } else if arg == "--delimiter" || arg == "--fields" {
            let value = flag_value(args, &mut index, "")?;
            if arg == "--delimiter" {
                opts.delimiter = Some(single_char(&value)?);
            } else {
                opts.fields = value;
            }
        } else if let Some(rest) = arg.strip_prefix("-d") {
            opts.delimiter = Some(single_char(&flag_value(args, &mut index, rest)?)?);
        } else if let Some(rest) = arg.strip_prefix("-f") {
            opts.fields = flag_value(args, &mut index, rest)?;
        } else if arg == "-s" || arg == "--only-delimited" {
            opts.only_delimited = true;
        } else if (arg.starts_with("-c") || arg.starts_with("-b"))
            || arg.starts_with("--characters")
            || arg.starts_with("--bytes")
        {
            // Positions of characters and bytes are not columns of fields.
            return Err(Abort::HandBack);
        } else if arg.starts_with('-') {
            // A flag this run does not read, or the standard input as an
            // operand, which the column kernel cannot take.
            return Err(Abort::HandBack);
        } else {
            sources.push(Operand::new(session, arg)?);
        }
        index += 1;
    }
    if opts.fields.is_empty() {
        return Ok(Action::Answer(Answer::failure(
            "cut",
            "you must specify a list of fields",
        )));
    }
    // The list is read here, where a bad one is still a command failure rather
    // than a reason to have written half a file.
    let selection = match parse_selection(&opts.fields) {
        Ok(selection) => selection,
        Err(message) => return Ok(Action::Answer(Answer::failure("cut", message))),
    };
    if sources.is_empty() && matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Cut(CutPlan {
        opts,
        selection,
        sources,
    }))
}

/// One character, spelled as itself.
fn single_char(text: &str) -> Step<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) => Ok(only),
        _ => Err(Abort::HandBack),
    }
}

// ------------------------------------------------------------------------- tr

/// Character-translation options.
///
/// A translation reads its input and nothing else, so there is no file operand
/// to carry: the kernel that serves the `tr` tool opens a path, and this one
/// works on the text a pipeline handed over.
struct TrPlan {
    opts: TranslateOptions,
}

fn plan_tr(args: &[String], stdin: &Stdin) -> Step<Action> {
    let mut opts = TranslateOptions::default();
    let mut sets = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 && sets.is_empty() {
            for letter in flag_letters(arg, "ds")? {
                match letter {
                    'd' => opts.delete = true,
                    _ => opts.squeeze = true,
                }
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(Abort::HandBack);
        } else {
            sets.push(arg.clone());
        }
    }
    // The kernel reads the sets as characters, so an escape the command would
    // turn into one character and a class name it would expand are both reasons
    // to hand the line back.
    for set in &sets {
        if set.contains('\\') || set.contains("[:") || set.contains(']') {
            return Err(Abort::HandBack);
        }
    }
    match sets.len() {
        1 if opts.delete || opts.squeeze => opts.from = sets.remove(0),
        1 => return Err(Abort::HandBack),
        2 => {
            opts.from = sets.remove(0);
            opts.to = sets.remove(0);
        }
        _ => return Err(Abort::HandBack),
    }
    if matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Tr(TrPlan { opts }))
}

// ------------------------------------------------------------------------ awk

/// A field program and where its text comes from.
struct AwkPlan {
    program: String,
    field_sep: Option<char>,
    sources: Vec<Operand>,
}

fn plan_awk(args: &[String], stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut field_sep = None;
    let mut program = None;
    let mut sources = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if program.is_none() {
            if let Some(rest) = arg.strip_prefix("-F") {
                let value = flag_value(args, &mut index, rest)?;
                field_sep = Some(match value.as_str() {
                    " " | "\\t" => ' ',
                    other => single_char(other)?,
                });
            } else if arg == "-v" || arg.starts_with("--") || (arg.starts_with('-') && arg != "-") {
                return Err(Abort::HandBack);
            } else {
                program = Some(arg.clone());
            }
        } else if arg.starts_with('-') && arg != "-" {
            return Err(Abort::HandBack);
        } else {
            sources.push(Operand::new(session, arg)?);
        }
        index += 1;
    }
    let Some(program) = program else {
        return Err(Abort::HandBack);
    };
    if sources.is_empty() && matches!(stdin, Stdin::Nothing) {
        return Err(Abort::HandBack);
    }
    Ok(Action::Awk(AwkPlan {
        program,
        field_sep,
        sources,
    }))
}

// ------------------------------------------------------------------------- jq

/// A JSON filter and the document it reads.
struct JqPlan {
    filter: String,
    source: Operand,
}

fn plan_jq(args: &[String], _stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            return Err(Abort::HandBack);
        }
        operands.push(arg.clone());
    }
    match operands.len() {
        // The filter with no file reads the stage's input, which the kernel
        // that answers this command cannot take.
        1 => Err(Abort::HandBack),
        2 => Ok(Action::Jq(JqPlan {
            filter: operands.remove(0),
            source: Operand::new(session, &operands.remove(0))?,
        })),
        _ => Err(Abort::HandBack),
    }
}

// ---------------------------------------------------------------------- iconv

/// An encoding conversion and the file it reads.
struct IconvPlan {
    from: Option<String>,
    to: String,
    source: Operand,
}

fn plan_iconv(args: &[String], _stdin: &Stdin, session: &Session<'_>) -> Step<Action> {
    let mut from = None;
    let mut to = None;
    let mut operands = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some(rest) = arg.strip_prefix("--from-code=") {
            from = Some(rest.to_string());
        } else if let Some(rest) = arg.strip_prefix("--to-code=") {
            to = Some(rest.to_string());
        } else if let Some(rest) = arg.strip_prefix("-f") {
            from = Some(flag_value(args, &mut index, rest)?);
        } else if let Some(rest) = arg.strip_prefix("-t") {
            to = Some(flag_value(args, &mut index, rest)?);
        } else if arg.starts_with('-') && arg != "-" {
            return Err(Abort::HandBack);
        } else {
            operands.push(arg.clone());
        }
        index += 1;
    }
    let Some(to) = to else {
        return Err(Abort::HandBack);
    };
    match operands.len() {
        // With no file the command reads its input, which the kernel cannot.
        0 => Err(Abort::HandBack),
        1 => Ok(Action::Iconv(IconvPlan {
            from,
            to,
            source: Operand::new(session, &operands.remove(0))?,
        })),
        _ => Err(Abort::HandBack),
    }
}

// ------------------------------------------------------------------- checksums

/// A digest and the file it reads.
struct HashPlan {
    /// The command itself, for the message a failure carries.
    name: &'static str,
    algorithm: Algorithm,
    source: Operand,
}

fn plan_hash(name: &str, args: &[String], session: &Session<'_>) -> Step<Action> {
    let Some(algorithm) = crate::hash::parse_algorithm(name.trim_end_matches("sum")) else {
        return Err(Abort::HandBack);
    };
    match args {
        [only] if !only.starts_with('-') => Ok(Action::Hash(HashPlan {
            name: match algorithm {
                Algorithm::Md5 => "md5sum",
                Algorithm::Sha1 => "sha1sum",
                Algorithm::Sha256 => "sha256sum",
                Algorithm::Sha384 => "sha384sum",
                Algorithm::Sha512 => "sha512sum",
            },
            algorithm,
            source: Operand::new(session, only)?,
        })),
        _ => Err(Abort::HandBack),
    }
}

// -------------------------------------------------------- basename & dirname

fn plan_basename(args: &[String]) -> Step<Action> {
    match args {
        [only] => Ok(Action::Answer(Answer::text(crate::meta::path_file_name(
            only,
        )?))),
        _ => Err(Abort::HandBack),
    }
}

fn plan_dirname(args: &[String]) -> Step<Action> {
    match args {
        [only] => Ok(Action::Answer(Answer::text(crate::meta::path_dir_name(
            only,
        )?))),
        _ => Err(Abort::HandBack),
    }
}

fn plan_realpath(args: &[String], session: &Session<'_>) -> Step<Action> {
    let [only] = args else {
        return Err(Abort::HandBack);
    };
    if only.starts_with('-') && only != "-" {
        return Err(Abort::HandBack);
    }
    let path = resolve_at(session, only)?;
    match fs::canonicalize(&path) {
        Ok(resolved) => Ok(Action::Answer(Answer::text(format!(
            "{}\n",
            slashify(&resolved)
        )))),
        // A path that is not there has no canonical form, and printing a guess
        // is worse than handing the line back.
        Err(_) => Err(Abort::HandBack),
    }
}

// ------------------------------------------------------------------------- ls

/// A listing: what to list, and whether the hidden names come with it.
struct LsPlan {
    operands: Vec<Operand>,
    all: bool,
    almost_all: bool,
}

fn plan_ls(args: &[String], session: &Session<'_>) -> Step<Action> {
    let mut plan = LsPlan {
        operands: Vec::new(),
        all: false,
        almost_all: false,
    };
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            for letter in flag_letters(arg, "aA1")? {
                match letter {
                    'a' => plan.all = true,
                    'A' => plan.almost_all = true,
                    // One name per line is the only shape this run prints.
                    _ => {}
                }
            }
        } else {
            plan.operands.push(Operand::new(session, arg)?);
        }
    }
    if plan.all {
        plan.almost_all = false;
    }
    Ok(Action::Ls(plan))
}

// ----------------------------------------------------------------------- find

/// A walk: which trees, and which entries the expression keeps.
struct FindPlan {
    roots: Vec<Operand>,
    name: Option<Glob>,
    /// Match the name without regard to case.
    ignore_case: bool,
    /// `f` or `d`, when `-type` asked for one.
    kind: Option<char>,
    max_depth: Option<usize>,
    min_depth: usize,
}

fn plan_find(args: &[String], session: &Session<'_>) -> Step<Action> {
    let mut plan = FindPlan {
        roots: Vec::new(),
        name: None,
        ignore_case: false,
        kind: None,
        max_depth: None,
        min_depth: 0,
    };
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        let is_expression = arg.starts_with('-') && arg != "-";
        if !is_expression {
            plan.roots.push(Operand::new(session, arg)?);
            index += 1;
            continue;
        }
        match arg.as_str() {
            "-name" | "-iname" => {
                let value = flag_value(args, &mut index, "")?;
                plan.ignore_case = arg == "-iname";
                plan.name = Some(Glob::parse(&value)?);
            }
            "-type" => {
                let value = flag_value(args, &mut index, "")?;
                let mut chars = value.chars();
                match (chars.next(), chars.next()) {
                    (Some(kind @ ('f' | 'd')), None) => plan.kind = Some(kind),
                    _ => return Err(Abort::HandBack),
                }
            }
            "-maxdepth" => plan.max_depth = Some(count_of(&flag_value(args, &mut index, "")?)?),
            "-mindepth" => plan.min_depth = count_of(&flag_value(args, &mut index, "")?)?,
            "-print" => {}
            // `-o`, `!`, `-exec`, `-delete` and the rest are a language this
            // walk does not speak.
            _ => return Err(Abort::HandBack),
        }
        index += 1;
    }
    if plan.roots.is_empty() {
        plan.roots.push(Operand::new(session, ".")?);
    }
    Ok(Action::Find(plan))
}

// ------------------------------------------------------------------------- du

fn plan_du(args: &[String], session: &Session<'_>) -> Step<Action> {
    let mut operands = Vec::new();
    for arg in args {
        if arg == "-s" {
            // The summary is the only shape this run reports.
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            return Err(Abort::HandBack);
        }
        operands.push(Operand::new(session, arg)?);
    }
    match operands.len() {
        0 => Ok(Action::Du(Operand::new(session, ".")?)),
        1 => Ok(Action::Du(operands.remove(0))),
        _ => Err(Abort::HandBack),
    }
}

// ---------------------------------------------------------------------- which

fn plan_which(args: &[String], session: &Session<'_>) -> Step<Action> {
    let mut all = false;
    let mut silent = false;
    let mut names = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            for letter in flag_letters(arg, "as")? {
                if letter == 'a' {
                    all = true;
                } else {
                    silent = true;
                }
            }
        } else {
            names.push(arg.clone());
        }
    }
    if names.is_empty() {
        return Ok(Action::Answer(Answer::failure("which", "missing operand")));
    }
    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for name in &names {
        let mut found = false;
        if is_in_process_command(name) {
            found = true;
            if !silent {
                out.push_str(&format!("{name}: built-in\n"));
            }
        }
        for path in which_candidates(name, session) {
            found = true;
            if !silent {
                out.push_str(&format!("{}\n", slashify(&path)));
            }
            if !all {
                break;
            }
        }
        if !found {
            code = 1;
            if !silent {
                err.push_str(&format!("{name} not found\n"));
            }
        }
    }
    Ok(Action::Answer(Answer {
        stdout: out,
        stderr: err,
        code,
    }))
}

// ------------------------------------------------------- changes to the files

/// `mkdir`, with the flag that makes a missing parent the point.
fn plan_make_dir(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    let mut parents = false;
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            for letter in flag_letters(arg, "p")? {
                debug_assert_eq!(letter, 'p');
                parents = true;
            }
        } else {
            operands.push(arg.clone());
        }
    }
    if operands.is_empty() {
        return Ok(Action::Answer(Answer::failure("mkdir", "missing operand")));
    }
    let mut ops = Vec::with_capacity(operands.len());
    for operand in &operands {
        ops.push(WriteOp {
            name: "mkdir",
            kind: WriteKind::MakeDir {
                path: Operand::new(session, operand)?,
                parents,
            },
        });
    }
    session.writing = true;
    Ok(Action::Writes(ops))
}

/// `rm`, with the two flags that decide how far it reaches.
fn plan_delete(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    let mut recursive = false;
    let mut force = false;
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            for letter in flag_letters(arg, "rRf")? {
                match letter {
                    'f' => force = true,
                    _ => recursive = true,
                }
            }
        } else {
            operands.push(arg.clone());
        }
    }
    if operands.is_empty() {
        // `rm -f` with nothing to remove is the one silent case.
        return if force {
            Ok(Action::Writes(Vec::new()))
        } else {
            Ok(Action::Answer(Answer::failure("rm", "missing operand")))
        };
    }
    let mut ops = Vec::with_capacity(operands.len());
    for operand in &operands {
        ops.push(WriteOp {
            name: "rm",
            kind: WriteKind::Delete {
                path: Operand::new(session, operand)?,
                recursive,
                force,
            },
        });
    }
    session.writing = true;
    Ok(Action::Writes(ops))
}

/// `cp`, from one operand to another.
fn plan_copy(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    let mut recursive = false;
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            for letter in flag_letters(arg, "rRf")? {
                if letter != 'f' {
                    recursive = true;
                }
            }
        } else {
            operands.push(arg.clone());
        }
    }
    match operands.len() {
        // Several sources with a directory at the end is the command's own
        // growing of one call into many, which this run does not do.
        2 => {
            let from = Operand::new(session, &operands[0])?;
            let to = Operand::new(session, &operands[1])?;
            session.writing = true;
            Ok(Action::Writes(vec![WriteOp {
                name: "cp",
                kind: WriteKind::Copy {
                    from,
                    to,
                    recursive,
                },
            }]))
        }
        _ => Err(Abort::HandBack),
    }
}

/// `mv`, from one operand to another.
fn plan_move(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            // `-f`, `-i` and `-n` all decide what happens to an existing
            // destination, which this run always replaces.
            flag_letters(arg, "f")?;
        } else {
            operands.push(arg.clone());
        }
    }
    match operands.len() {
        2 => {
            let from = Operand::new(session, &operands[0])?;
            let to = Operand::new(session, &operands[1])?;
            session.writing = true;
            Ok(Action::Writes(vec![WriteOp {
                name: "mv",
                kind: WriteKind::Move { from, to },
            }]))
        }
        _ => Err(Abort::HandBack),
    }
}

/// `touch`, which creates an empty file or moves one's times.
fn plan_stamp(args: &[String], session: &mut Session<'_>) -> Step<Action> {
    let mut create = true;
    let mut operands = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            for letter in flag_letters(arg, "c")? {
                debug_assert_eq!(letter, 'c');
                create = false;
            }
        } else {
            operands.push(arg.clone());
        }
    }
    if operands.is_empty() {
        return Ok(Action::Answer(Answer::failure("touch", "missing operand")));
    }
    let mut ops = Vec::with_capacity(operands.len());
    for operand in &operands {
        ops.push(WriteOp {
            name: "touch",
            kind: WriteKind::Stamp {
                path: Operand::new(session, operand)?,
                create,
            },
        });
    }
    session.writing = true;
    Ok(Action::Writes(ops))
}

/// Whether `name` is a command this module answers itself.
fn is_in_process_command(name: &str) -> bool {
    matches!(
        name,
        "echo"
            | "printf"
            | "seq"
            | "pwd"
            | "cd"
            | "export"
            | "unset"
            | "true"
            | "false"
            | ":"
            | "test"
            | "["
            | "env"
            | "printenv"
            | "date"
            | "hostname"
            | "whoami"
            | "sleep"
            | "exit"
            | "cat"
            | "head"
            | "tail"
            | "wc"
            | "nl"
            | "ls"
            | "find"
            | "grep"
            | "rg"
            | "stat"
            | "diff"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "jq"
            | "awk"
            | "iconv"
            | "basename"
            | "dirname"
            | "realpath"
            | "du"
            | "which"
            | "md5sum"
            | "sha1sum"
            | "sha256sum"
            | "sha384sum"
            | "sha512sum"
    )
}

/// The programs `name` could be, in the order `PATH` lists them.
fn which_candidates(name: &str, session: &Session<'_>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if name.contains('/') || name.contains('\\') {
        // A name with a separator in it is a path, and is looked at rather than
        // looked for.
        if let Ok(path) = resolve_at(session, name) {
            if is_program(&path) {
                out.push(path);
            }
        }
        return out;
    }
    let path_var = session.var("PATH").cloned().unwrap_or_default();
    let separator = if cfg!(windows) { ';' } else { ':' };
    let extensions: Vec<String> = if cfg!(windows) {
        match session.var("PATHEXT") {
            Some(value) => value.split(';').map(|each| each.to_string()).collect(),
            None => vec![".exe".into(), ".cmd".into(), ".bat".into(), ".com".into()],
        }
    } else {
        Vec::new()
    };
    let has_extension = Path::new(name).extension().is_some();
    for entry in path_var.split(separator).filter(|each| !each.is_empty()) {
        let base = Path::new(entry).join(name);
        if has_extension || extensions.is_empty() {
            if is_program(&base) {
                out.push(base);
            }
            continue;
        }
        for extension in &extensions {
            let candidate = Path::new(entry).join(format!("{name}{extension}"));
            if is_program(&candidate) {
                out.push(candidate);
                break;
            }
        }
    }
    out
}

/// Whether `path` is a file this platform would run.
fn is_program(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    // The rest of the test is per platform: a Unix host wants an execute bit,
    // a Windows host wants a runnable extension, and both first want a file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

// ---------------------------------------------------------------------------
// Running one stage
// ---------------------------------------------------------------------------

/// Carry out one stage and answer with its two streams and its status.
fn run_stage(
    stage: &PlannedStage,
    input: &str,
    session: &mut Session<'_>,
) -> Step<(String, String, i32)> {
    let quiet = || (String::new(), String::new(), 0);
    match &stage.action {
        Action::Nothing => Ok(quiet()),
        Action::Answer(answer) => Ok((answer.stdout.clone(), answer.stderr.clone(), answer.code)),
        Action::Status(code) => Ok((String::new(), String::new(), *code)),
        Action::Echo(text) => Ok((text.clone(), String::new(), 0)),
        Action::Printf { format, args } => {
            Ok((render_printf(format, args, session)?, String::new(), 0))
        }
        Action::Seq(plan) => Ok((render_seq(plan, session)?, String::new(), 0)),
        Action::Cd(operand) => cd_to(operand, session),
        Action::Export(pairs) => {
            for (name, value) in pairs {
                session
                    .vars
                    .insert(name.clone(), value.clone().unwrap_or_default());
            }
            Ok(quiet())
        }
        Action::Unset(names) => {
            for name in names {
                session.vars.remove(name);
            }
            Ok(quiet())
        }
        Action::Sleep(total) => {
            wait_for(*total, session)?;
            Ok(quiet())
        }
        Action::Exit(code) => {
            session.exiting = true;
            let status = code.unwrap_or(session.code);
            session.code = status;
            Ok((String::new(), String::new(), session.code_value()))
        }
        Action::Date(plan) => Ok(run_date(plan)),
        Action::Test(plan) => Ok(run_test(plan)),
        Action::Ls(plan) => Ok(run_ls(plan, session)?),
        Action::Find(plan) => Ok(run_find(plan, session)?),
        Action::Grep(plan) => Ok(run_grep(plan, input, session)?),
        Action::Window(plan) => Ok(run_window(plan, input, session)?),
        Action::Wc(plan) => Ok(run_wc(plan, input)?),
        Action::Nl(plan) => Ok(run_nl(plan, input, session)?),
        Action::Stat(operand) => stat_file(operand, session),
        Action::Diff(plan) => Ok(run_diff(plan, session)?),
        Action::Sort(plan) => Ok(run_sort(plan, input, session)?),
        Action::Uniq(plan) => Ok(run_uniq(plan, input)?),
        Action::Cut(plan) => Ok(run_cut(plan, input, session)?),
        Action::Tr(plan) => Ok(run_tr(plan, input, session)?),
        Action::Awk(plan) => Ok(run_awk(plan, input, session)?),
        Action::Jq(plan) => Ok(run_jq(plan, session)?),
        Action::Iconv(plan) => Ok(run_iconv(plan, session)?),
        Action::Hash(plan) => Ok(run_hash(plan, session)?),
        Action::Du(operand) => Ok(run_du(operand, session)?),
        Action::Writes(ops) => run_writes(ops, session),
    }
}

/// Hold one more piece of generated text, unless it would pass the limit.
fn hold(session: &Session<'_>, name: &str, out: &mut String, text: &str) -> Step<()> {
    if out.len().saturating_add(text.len()) > MAX_BYTES {
        return Err(session.overflow(name));
    }
    out.push_str(text);
    Ok(())
}

// ----------------------------------------------------------------------- cd

fn cd_to(operand: &Operand, session: &mut Session<'_>) -> Step<(String, String, i32)> {
    match fs::metadata(&operand.path) {
        Ok(metadata) if metadata.is_dir() => {
            session.cwd = operand.path.clone();
            Ok((String::new(), String::new(), 0))
        }
        Ok(_) => Ok((
            String::new(),
            format!("cd: not a directory: {}\n", operand.written),
            1,
        )),
        Err(error) => Ok((
            String::new(),
            format!("cd: {}: {error}\n", operand.written),
            1,
        )),
    }
}

// -------------------------------------------------------------------- sleep

/// Wait for `total`, looking at the clock and the stop flag as it goes.
fn wait_for(total: Duration, session: &Session<'_>) -> Step<()> {
    let started = Instant::now();
    loop {
        session.alive()?;
        let spent = started.elapsed();
        if spent >= total {
            return Ok(());
        }
        std::thread::sleep((total - spent).min(SLEEP_SLICE));
    }
}

// ------------------------------------------------------------------ escapes

/// Which family's escape rules apply.
#[derive(Clone, Copy)]
enum Escapes {
    /// `echo -e`: an octal escape starts with `0`.
    Echo,
    /// `printf` and `%b`: an octal escape is a run of up to three digits.
    Printf,
}

/// Read one escape whose backslash has already been consumed.
///
/// `at` points at the character after the backslash and is advanced past what
/// the escape used. The answer says whether the escape asked for the output to
/// stop, which is what `\c` does.
fn push_escape(out: &mut String, chars: &[char], at: &mut usize, mode: Escapes) -> bool {
    let Some(&next) = chars.get(*at) else {
        out.push('\\');
        return false;
    };
    *at += 1;
    match next {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        'a' => out.push('\u{7}'),
        'b' => out.push('\u{8}'),
        'e' | 'E' => out.push('\u{1b}'),
        'f' => out.push('\u{c}'),
        'v' => out.push('\u{b}'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        '\'' => out.push('\''),
        'c' => return true,
        'x' => {
            let value = read_radix(chars, at, 16, 2);
            match value {
                Some(code) => out.push(char::from_u32(code).unwrap_or('\u{fffd}')),
                None => out.push_str("\\x"),
            }
        }
        'u' => {
            let value = read_radix(chars, at, 16, 4);
            match value {
                Some(code) => out.push(char::from_u32(code).unwrap_or('\u{fffd}')),
                None => out.push_str("\\u"),
            }
        }
        'U' => {
            let value = read_radix(chars, at, 16, 8);
            match value {
                Some(code) => out.push(char::from_u32(code).unwrap_or('\u{fffd}')),
                None => out.push_str("\\U"),
            }
        }
        '0'..='7' => match mode {
            Escapes::Printf => {
                let value = read_octal(chars, at, 3, Some(next));
                out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
            }
            Escapes::Echo if next == '0' => {
                let value = read_octal(chars, at, 3, None);
                out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
            }
            Escapes::Echo => {
                out.push('\\');
                out.push(next);
            }
        },
        other => {
            out.push('\\');
            out.push(other);
        }
    }
    false
}

/// Up to `limit` digits in `radix`, or `None` when there were none.
fn read_radix(chars: &[char], at: &mut usize, radix: u32, limit: usize) -> Option<u32> {
    let mut value = 0u32;
    let mut taken = 0;
    while taken < limit {
        let Some(&ch) = chars.get(*at) else { break };
        let Some(digit) = ch.to_digit(radix) else {
            break;
        };
        value = value * radix + digit;
        *at += 1;
        taken += 1;
    }
    if taken == 0 {
        None
    } else {
        Some(value)
    }
}

/// Up to `limit` octal digits, optionally starting with `first`.
fn read_octal(chars: &[char], at: &mut usize, limit: usize, first: Option<char>) -> u32 {
    let mut value = 0u32;
    let mut taken = 0;
    if let Some(ch) = first {
        value = ch.to_digit(8).unwrap_or(0);
        taken += 1;
    }
    while taken < limit {
        let Some(&ch) = chars.get(*at) else { break };
        let Some(digit) = ch.to_digit(8) else { break };
        value = value * 8 + digit;
        *at += 1;
        taken += 1;
    }
    value
}

/// Every escape in `text`, resolved.
fn unescape(text: &str, mode: Escapes) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(&ch) = chars.get(at) {
        at += 1;
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        if push_escape(&mut out, &chars, &mut at, mode) {
            break;
        }
    }
    out
}

// ------------------------------------------------------------------- printf

/// How wide a field may be, so that a format cannot ask for a column of a
/// million spaces.
const MAX_FIELD_WIDTH: usize = 4096;

/// How many times one format may read its arguments again.
const MAX_FORMAT_PASSES: usize = 1024;

/// Whether every conversion in `format` is one this module renders.
///
/// `%e`, `%g`, `%a` and `%n` are the ones it does not: their output is the C
/// library's, and a number printed in a different shape is worse than a line
/// handed back.
fn format_is_supported(format: &str) -> bool {
    let chars: Vec<char> = format.chars().collect();
    let mut at = 0;
    while let Some(&ch) = chars.get(at) {
        at += 1;
        if ch == '\\' {
            let mut out = String::new();
            if push_escape(&mut out, &chars, &mut at, Escapes::Printf) {
                return true;
            }
            continue;
        }
        if ch != '%' {
            continue;
        }
        if chars.get(at) == Some(&'%') {
            at += 1;
            continue;
        }
        while matches!(chars.get(at), Some('-' | '0' | '+' | ' ' | '#')) {
            at += 1;
        }
        if chars.get(at) == Some(&'*') {
            at += 1;
        } else {
            while chars.get(at).is_some_and(|ch| ch.is_ascii_digit()) {
                at += 1;
            }
        }
        if chars.get(at) == Some(&'.') {
            at += 1;
            if chars.get(at) == Some(&'*') {
                at += 1;
            } else {
                while chars.get(at).is_some_and(|ch| ch.is_ascii_digit()) {
                    at += 1;
                }
            }
        }
        while matches!(chars.get(at), Some('l' | 'h' | 'z')) {
            at += 1;
        }
        if let Some(conversion) = chars.get(at) {
            if matches!(conversion, 'e' | 'E' | 'g' | 'G' | 'a' | 'A' | 'n') {
                return false;
            }
        }
    }
    true
}

/// The text `printf` writes for `format` and `args`.
fn render_printf(format: &str, args: &[String], session: &Session<'_>) -> Step<String> {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut taken = 0;
    for _ in 0..MAX_FORMAT_PASSES {
        let before = taken;
        let mut at = 0;
        while let Some(&ch) = chars.get(at) {
            at += 1;
            if ch == '\\' {
                if push_escape(&mut out, &chars, &mut at, Escapes::Printf) {
                    hold(session, "printf", &mut out, "")?;
                    return Ok(out);
                }
                continue;
            }
            if ch != '%' {
                hold(session, "printf", &mut out, &ch.to_string())?;
                continue;
            }
            if chars.get(at) == Some(&'%') {
                at += 1;
                hold(session, "printf", &mut out, "%")?;
                continue;
            }
            let mut flags = Flags::default();
            while let Some(&flag) = chars.get(at) {
                match flag {
                    '-' => flags.left = true,
                    '0' => flags.zero = true,
                    '+' => flags.plus = true,
                    ' ' => flags.space = true,
                    '#' => flags.alt = true,
                    _ => break,
                }
                at += 1;
            }
            if flags.left {
                flags.zero = false;
            }
            let width = if chars.get(at) == Some(&'*') {
                at += 1;
                let value = argument_number(args, &mut taken);
                if value < 0 {
                    flags.left = true;
                    flags.zero = false;
                    value.unsigned_abs().min(MAX_FIELD_WIDTH as u64) as usize
                } else {
                    (value as u64).min(MAX_FIELD_WIDTH as u64) as usize
                }
            } else {
                read_digits(&chars, &mut at).min(MAX_FIELD_WIDTH)
            };
            let mut precision = None;
            if chars.get(at) == Some(&'.') {
                at += 1;
                if chars.get(at) == Some(&'*') {
                    at += 1;
                    let value = argument_number(args, &mut taken);
                    if value >= 0 {
                        precision = Some((value as u64).min(MAX_FIELD_WIDTH as u64) as usize);
                    }
                } else {
                    precision = Some(read_digits(&chars, &mut at).min(MAX_FIELD_WIDTH));
                }
            }
            while matches!(chars.get(at), Some('l' | 'h' | 'z')) {
                at += 1;
            }
            let conversion = chars.get(at).copied().unwrap_or('s');
            if at < chars.len() {
                at += 1;
            }
            let argument = args.get(taken).map(String::as_str).unwrap_or("");
            taken += 1;
            let zero_pad = flags.zero && precision.is_none();
            let rendered = match conversion {
                'd' | 'i' => {
                    let number = as_i64(argument);
                    let digits = pad_digits(number.unsigned_abs().to_string(), precision);
                    let sign = if number < 0 {
                        "-"
                    } else if flags.plus {
                        "+"
                    } else if flags.space {
                        " "
                    } else {
                        ""
                    };
                    format!("{sign}{digits}")
                }
                'u' => pad_digits(as_u64(argument).to_string(), precision),
                'o' => {
                    let digits = pad_digits(format!("{:o}", as_u64(argument)), precision);
                    if flags.alt && !digits.starts_with('0') {
                        format!("0{digits}")
                    } else {
                        digits
                    }
                }
                'x' | 'X' => {
                    let value = as_u64(argument);
                    let digits = pad_digits(
                        if conversion == 'x' {
                            format!("{value:x}")
                        } else {
                            format!("{value:X}")
                        },
                        precision,
                    );
                    if flags.alt && value != 0 {
                        format!("{}{digits}", if conversion == 'x' { "0x" } else { "0X" })
                    } else {
                        digits
                    }
                }
                'c' => argument
                    .chars()
                    .next()
                    .map(String::from)
                    .unwrap_or_default(),
                'b' => {
                    let mut decoded = String::new();
                    let chars: Vec<char> = argument.chars().collect();
                    let mut at = 0;
                    let mut stop = false;
                    while let Some(&ch) = chars.get(at) {
                        at += 1;
                        if ch == '\\' && push_escape(&mut decoded, &chars, &mut at, Escapes::Printf)
                        {
                            stop = true;
                            break;
                        }
                        if ch != '\\' {
                            decoded.push(ch);
                        }
                    }
                    if stop {
                        // `\c` ends the whole answer, not just this field.
                        let padded = pad_field(decoded, &flags, false, width);
                        hold(session, "printf", &mut out, &padded)?;
                        return Ok(out);
                    }
                    take(decoded, precision)
                }
                'f' | 'F' => {
                    let value = argument.trim().parse::<f64>().unwrap_or(0.0);
                    let places = precision.unwrap_or(6);
                    let raw = format!("{value:.places$}");
                    if !raw.starts_with('-') && flags.plus {
                        format!("+{raw}")
                    } else if !raw.starts_with('-') && flags.space {
                        format!(" {raw}")
                    } else {
                        raw
                    }
                }
                _ => take(argument.to_string(), precision),
            };
            let padded = pad_field(rendered, &flags, zero_pad, width);
            hold(session, "printf", &mut out, &padded)?;
            if out.len() > MAX_BYTES {
                return Err(session.overflow("printf"));
            }
        }
        if taken >= args.len() || taken == before {
            break;
        }
    }
    Ok(out)
}

/// A conversion's flags.
#[derive(Default)]
struct Flags {
    left: bool,
    zero: bool,
    plus: bool,
    space: bool,
    alt: bool,
}

/// The digits at `at`, and where they end.
fn read_digits(chars: &[char], at: &mut usize) -> usize {
    let mut text = String::new();
    while let Some(&ch) = chars.get(*at) {
        if !ch.is_ascii_digit() {
            break;
        }
        text.push(ch);
        *at += 1;
    }
    text.parse::<usize>().unwrap_or(0)
}

/// The next argument read as the number a `*` width or precision asks for.
fn argument_number(args: &[String], taken: &mut usize) -> i64 {
    let text = args.get(*taken).map(String::as_str).unwrap_or("0");
    *taken += 1;
    as_i64(text)
}

/// A string argument read as a signed integer, the way C's conversion does.
fn as_i64(text: &str) -> i64 {
    let trimmed = text.trim();
    if let Some(rest) = trimmed
        .strip_prefix('\'')
        .or_else(|| trimmed.strip_prefix('"'))
    {
        return rest.chars().next().map(|ch| ch as i64).unwrap_or(0);
    }
    match trimmed.parse::<i64>() {
        Ok(number) => number,
        Err(_) => trimmed
            .parse::<u64>()
            .map(|number| number as i64)
            .unwrap_or(0),
    }
}

/// A string argument read as an unsigned integer.
fn as_u64(text: &str) -> u64 {
    let trimmed = text.trim();
    if trimmed.starts_with('-') {
        return as_i64(trimmed) as u64;
    }
    trimmed.parse::<u64>().unwrap_or(0)
}

/// Digits padded with zeros to a precision.
fn pad_digits(digits: String, precision: Option<usize>) -> String {
    match precision {
        Some(width) if width > digits.len() => {
            format!("{}{digits}", "0".repeat(width - digits.len()))
        }
        _ => digits,
    }
}

/// A string cut to a precision, counted in characters.
fn take(text: String, precision: Option<usize>) -> String {
    match precision {
        Some(limit) if text.chars().count() > limit => text.chars().take(limit).collect(),
        _ => text,
    }
}

/// One converted field, in its column.
fn pad_field(rendered: String, flags: &Flags, zero_pad: bool, width: usize) -> String {
    let length = rendered.chars().count();
    if width <= length {
        return rendered;
    }
    let fill = width - length;
    if flags.left {
        return format!("{rendered}{}", " ".repeat(fill));
    }
    if zero_pad {
        let mut chars = rendered.chars();
        if let Some(sign) = chars.next().filter(|ch| matches!(ch, '-' | '+' | ' ')) {
            let rest: String = chars.collect();
            return format!("{sign}{}{rest}", "0".repeat(fill));
        }
        if rendered.starts_with("0x") || rendered.starts_with("0X") {
            let rest: String = rendered.chars().skip(2).collect();
            return format!("{}{}{rest}", &rendered[..2], "0".repeat(fill));
        }
        return format!("{}{rendered}", "0".repeat(fill));
    }
    format!("{}{rendered}", " ".repeat(fill))
}

// ---------------------------------------------------------------------- seq

/// The text `seq` prints.
fn render_seq(plan: &SeqPlan, session: &Session<'_>) -> Step<String> {
    let span = (plan.end - plan.start) / plan.step;
    if !span.is_finite() || span < -1.0 {
        return Ok(String::new());
    }
    let total = span.floor() + 1.0;
    if !total.is_finite() || total < 1.0 {
        return Ok(String::new());
    }
    let width = if plan.pad {
        let longest = |value: f64| format_number(value, plan.decimals).chars().count();
        let last = plan.start + (total - 1.0) * plan.step;
        longest(plan.start).max(longest(last))
    } else {
        0
    };
    let mut out = String::new();
    let mut poller = Poller::new(session.request.cancel);
    let mut index = 0.0;
    while index < total {
        if poller.step() {
            return Err(Abort::Fail(cancel::cancelled()));
        }
        let value = plan.start + index * plan.step;
        let text = format_number(value, plan.decimals);
        let text = if width > text.chars().count() {
            // The padding goes after the sign, where a zero belongs.
            let fill = "0".repeat(width - text.chars().count());
            match text.strip_prefix('-') {
                Some(rest) => format!("-{fill}{rest}"),
                None => format!("{fill}{text}"),
            }
        } else {
            text
        };
        if index > 0.0 {
            hold(session, "seq", &mut out, &plan.separator)?;
        }
        hold(session, "seq", &mut out, &text)?;
        index += 1.0;
    }
    // The separator stands between the numbers; the line still ends.
    if !out.is_empty() {
        hold(
            session, "seq", &mut out, "
",
        )?;
    }
    Ok(out)
}

/// One number, with the digits the operands asked for.
fn format_number(value: f64, decimals: usize) -> String {
    if decimals == 0 {
        format!("{value:.0}")
    } else {
        format!("{value:.decimals$}")
    }
}

// --------------------------------------------------------------------- test

/// The status of a `test` predicate, and the message a bad one writes.
fn run_test(plan: &TestPlan) -> (String, String, i32) {
    let words = &plan.words;
    let name = if plan.bracket { "[" } else { "test" };
    let verdict: std::result::Result<bool, String> = match words.len() {
        0 => Ok(false),
        1 => Ok(!words[0].is_empty()),
        2 => {
            if words[0] == "!" {
                Ok(words[1].is_empty())
            } else {
                test_unary(&words[0], &words[1], &plan.base)
            }
        }
        // A binary operator in the middle wins over a leading `!`, which is how
        // `test "!" = "!"` compares two strings.
        3 => {
            if is_binary_operator(&words[1]) {
                test_binary(&words[0], &words[1], &words[2])
            } else if words[0] == "!" {
                test_unary(&words[1], &words[2], &plan.base).map(|held| !held)
            } else {
                test_binary(&words[0], &words[1], &words[2])
            }
        }
        4 if words[0] == "!" => test_binary(&words[1], &words[2], &words[3]).map(|held| !held),
        _ => Err("too many arguments".to_string()),
    };
    match verdict {
        Ok(true) => (String::new(), String::new(), 0),
        Ok(false) => (String::new(), String::new(), 1),
        Err(message) => (String::new(), format!("{name}: {message}\n"), 2),
    }
}

/// Whether `op` compares two values.
fn is_binary_operator(op: &str) -> bool {
    matches!(
        op,
        "=" | "==" | "!=" | "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge"
    )
}

/// One unary test, with its path resolved against the run's directory.
fn test_unary(op: &str, argument: &str, base: &Path) -> std::result::Result<bool, String> {
    match op {
        "-n" => Ok(!argument.is_empty()),
        "-z" => Ok(argument.is_empty()),
        "-e" | "-f" | "-d" | "-s" | "-r" | "-w" | "-x" | "-L" | "-h" => {
            let path = if Path::new(argument).is_absolute() {
                normalize(Path::new(argument))
            } else {
                normalize(&base.join(argument))
            };
            match op {
                "-L" | "-h" => Ok(fs::symlink_metadata(&path)
                    .map(|meta| meta.file_type().is_symlink())
                    .unwrap_or(false)),
                _ => {
                    let metadata = fs::metadata(&path).ok();
                    Ok(match op {
                        "-e" => metadata.is_some(),
                        "-f" => metadata.is_some_and(|meta| meta.is_file()),
                        "-d" => metadata.is_some_and(|meta| meta.is_dir()),
                        "-s" => metadata.is_some_and(|meta| meta.len() > 0),
                        "-r" => metadata.is_some(),
                        "-w" => metadata
                            .is_some_and(|meta| meta.is_dir() || !meta.permissions().readonly()),
                        _ => metadata.is_some_and(|meta| {
                            meta.is_dir()
                                || path
                                    .extension()
                                    .and_then(|extension| extension.to_str())
                                    .is_some_and(|extension| {
                                        matches!(
                                            extension.to_ascii_lowercase().as_str(),
                                            "exe" | "cmd" | "bat" | "com" | "ps1" | "sh"
                                        )
                                    })
                        }),
                    })
                }
            }
        }
        other => Err(format!("unknown operator `{other}`")),
    }
}

/// One comparison of two values.
fn test_binary(left: &str, op: &str, right: &str) -> std::result::Result<bool, String> {
    match op {
        "=" | "==" => Ok(left == right),
        "!=" => Ok(left != right),
        "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
            let left: i64 = left
                .parse()
                .map_err(|_| format!("integer expression expected: {left}"))?;
            let right: i64 = right
                .parse()
                .map_err(|_| format!("integer expression expected: {right}"))?;
            Ok(match op {
                "-eq" => left == right,
                "-ne" => left != right,
                "-lt" => left < right,
                "-le" => left <= right,
                "-gt" => left > right,
                _ => left >= right,
            })
        }
        other => Err(format!("unknown operator `{other}`")),
    }
}

// ---------------------------------------------------------------------------
// Commands that read files
// ---------------------------------------------------------------------------

/// What reading a command's input produced: its text, or the message the
/// command itself reports about a file it could not read.
///
/// The difference matters: a missing operand is an ordinary failure with a
/// status, so a `&&` or `||` after it has to see that status, while a payload
/// that is not text is a reason to give the whole line back.
enum Gathered {
    Text(String),
    Report(String),
}

/// A decoded payload, or the report a command would write about it.
fn gather(session: &Session<'_>, bytes: &[u8]) -> Step<Gathered> {
    let decoded = crate::decode::decode(bytes);
    if decoded.is_binary {
        return Err(session.hand_back());
    }
    Ok(Gathered::Text(decoded.text))
}

/// The text of one operand, read through the crate's verified reader.
///
/// A payload that looks binary is a reason to hand the line back: those bytes
/// are not text, and repairing them would answer with a different document.
fn read_operand(session: &Session<'_>, name: &str, operand: &Operand) -> Step<Gathered> {
    match crate::cache::read_file_verified(&operand.path) {
        Ok(bytes) => gather(session, &bytes),
        Err(error) => Ok(Gathered::Report(format!(
            "{name}: {}: {error}\n",
            operand.written
        ))),
    }
}

/// The first `count` lines of a file, through the head window kernel.
fn read_head(session: &Session<'_>, name: &str, operand: &Operand, count: usize) -> Step<Gathered> {
    match crate::text::read_start(&operand.path, count) {
        Ok(bytes) => gather(session, &bytes),
        Err(error) => Ok(Gathered::Report(format!("{name}: {error}\n"))),
    }
}

/// The last `count` lines of a file, through the tail window kernel.
fn read_tail(session: &Session<'_>, name: &str, operand: &Operand, count: usize) -> Step<Gathered> {
    match crate::text::read_end(&operand.path, count) {
        Ok(bytes) => gather(session, &bytes),
        Err(error) => Ok(Gathered::Report(format!("{name}: {error}\n"))),
    }
}

/// Take the text a read produced, or answer with the failure the command itself
/// reports.
macro_rules! obtained {
    ($expression:expr) => {
        match $expression? {
            Gathered::Text(text) => text,
            Gathered::Report(message) => return Ok((String::new(), message, 1)),
        }
    };
}

// ------------------------------------------------------------ cat/head/tail

fn run_window(
    plan: &WindowPlan,
    input: &str,
    session: &Session<'_>,
) -> Step<(String, String, i32)> {
    let name = match plan.mode {
        WindowMode::Whole => "cat",
        WindowMode::Head(_) => "head",
        WindowMode::Tail(_) => "tail",
    };
    if plan.sources.is_empty() {
        let text = match plan.mode {
            WindowMode::Whole => input.to_string(),
            WindowMode::Head(count) => first_lines(input, count),
            WindowMode::Tail(count) => last_lines(input, count),
        };
        return Ok((text, String::new(), 0));
    }
    let mut out = String::new();
    for source in &plan.sources {
        let text = match plan.mode {
            WindowMode::Whole => obtained!(read_operand(session, name, source)),
            WindowMode::Head(count) => obtained!(read_head(session, name, source, count)),
            WindowMode::Tail(count) => obtained!(read_tail(session, name, source, count)),
        };
        hold(session, name, &mut out, &text)?;
    }
    Ok((out, String::new(), 0))
}

/// The first `count` lines of a text, each with its own line ending.
fn first_lines(text: &str, count: usize) -> String {
    text.split_inclusive('\n').take(count).collect()
}

/// The last `count` lines of a text, each with its own line ending.
fn last_lines(text: &str, count: usize) -> String {
    let pieces: Vec<&str> = text.split_inclusive('\n').collect();
    let start = pieces.len().saturating_sub(count);
    pieces[start..].concat()
}

// ------------------------------------------------------------------------- wc

fn run_wc(plan: &WcPlan, input: &str) -> Step<(String, String, i32)> {
    let mut rows: Vec<(Option<String>, crate::text::Counts)> = Vec::new();
    if plan.sources.is_empty() {
        rows.push((None, count_text(input)));
    } else {
        for source in &plan.sources {
            match crate::text::count_file(&source.path) {
                Ok(counts) => rows.push((Some(source.written.clone()), counts)),
                Err(error) => return Ok((String::new(), format!("wc: {error}\n"), 1)),
            }
        }
    }
    if rows.len() > 1 {
        let mut total = crate::text::Counts::default();
        for (_, counts) in &rows {
            total.lines = total.lines.saturating_add(counts.lines);
            total.words = total.words.saturating_add(counts.words);
            total.bytes = total.bytes.saturating_add(counts.bytes);
            total.chars = total.chars.saturating_add(counts.chars);
        }
        rows.push((Some("total".to_string()), total));
    }

    let columns = |counts: &crate::text::Counts| -> Vec<usize> {
        let mut out = Vec::new();
        if plan.lines {
            out.push(counts.lines);
        }
        if plan.words {
            out.push(counts.words);
        }
        if plan.bytes {
            out.push(counts.bytes);
        }
        if plan.chars {
            out.push(counts.chars);
        }
        out
    };
    let width = if rows.len() > 1 {
        rows.iter()
            .flat_map(|(_, counts)| columns(counts))
            .map(|value| value.to_string().len())
            .max()
            .unwrap_or(0)
    } else {
        0
    };

    let mut out = String::new();
    for (label, counts) in &rows {
        let mut first = true;
        for value in columns(counts) {
            if !first {
                out.push(' ');
            }
            first = false;
            let text = value.to_string();
            for _ in text.len()..width {
                out.push(' ');
            }
            out.push_str(&text);
        }
        if let Some(label) = label {
            out.push(' ');
            out.push_str(label);
        }
        out.push('\n');
    }
    Ok((out, String::new(), 0))
}

/// The four counts of a text that is already in hand.
fn count_text(text: &str) -> crate::text::Counts {
    crate::text::Counts {
        lines: text.matches('\n').count(),
        words: text.split_whitespace().count(),
        bytes: text.len(),
        chars: text.chars().count(),
        ends_with_newline: text.ends_with('\n'),
    }
}

// ------------------------------------------------------------------------- nl

fn run_nl(plan: &NlPlan, input: &str, session: &Session<'_>) -> Step<(String, String, i32)> {
    let mut text = String::new();
    if plan.sources.is_empty() {
        text.push_str(input);
    } else {
        for source in &plan.sources {
            let body = obtained!(read_operand(session, "nl", source));
            text.push_str(&body);
        }
    }
    let numbered = crate::text::read_numbered(
        &text,
        plan.width,
        &plan.separator,
        plan.first,
        plan.number_blank,
    );
    if numbered.len() > MAX_BYTES {
        return Err(session.overflow("nl"));
    }
    Ok((numbered, String::new(), 0))
}

// ----------------------------------------------------------------------- stat

fn stat_file(operand: &Operand, _session: &Session<'_>) -> Step<(String, String, i32)> {
    match crate::meta::file_info(&operand.path) {
        Ok(text) => Ok((text, String::new(), 0)),
        Err(error) => Ok((String::new(), format!("stat: {error}\n"), 1)),
    }
}

// ----------------------------------------------------------------------- diff

fn run_diff(plan: &DiffPlan, session: &Session<'_>) -> Step<(String, String, i32)> {
    let text = match crate::diffing::compare_files(
        &plan.left.path,
        &plan.right.path,
        plan.context,
        session.request.cancel,
    ) {
        Ok(text) => text,
        Err(error) => {
            // A comparison that could not run is the command's own status 2.
            return Ok((String::new(), format!("diff: {error}\n"), 2));
        }
    };
    if text.len() > MAX_BYTES {
        return Err(session.overflow("diff"));
    }
    // A comparison's status is 1 when the two sides differ, which is what the
    // command reports and what scripts read.
    let code = if text.is_empty() { 0 } else { 1 };
    Ok((text, String::new(), code))
}

// ----------------------------------------------------------------------- sort

fn run_sort(plan: &SortPlan, input: &str, session: &Session<'_>) -> Step<(String, String, i32)> {
    if plan.sources.len() == 1 {
        let source = &plan.sources[0];
        return match crate::filters::sort_lines(&source.path, &plan.opts, session.request.cancel) {
            Ok(text) => Ok((text, String::new(), 0)),
            Err(error) => Ok((String::new(), format!("sort: {error}\n"), 1)),
        };
    }
    let mut joined = String::new();
    if plan.sources.is_empty() {
        joined.push_str(input);
    } else {
        for source in &plan.sources {
            joined.push_str(&obtained!(read_operand(session, "sort", source)));
        }
    }
    let text = sort_text(&joined, &plan.opts, "-", session.request.cancel)?;
    Ok((text, String::new(), 0))
}

/// Order a text the way the ordering kernel orders a file.
///
/// The rules are that kernel's: byte order, an `A`-`Z` fold for case, the number
/// a line starts with, and a last-resort comparison of the whole line so that
/// two equal keys still have one order.
fn sort_text(
    text: &str,
    opts: &SortOptions,
    label: &str,
    stop: Option<&AtomicBool>,
) -> Step<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut poller = Poller::new(stop);
    if opts.check {
        for (index, pair) in lines.windows(2).enumerate() {
            if poller.step() {
                return Err(Abort::Fail(cancel::cancelled()));
            }
            let order = compare_lines(pair[0], pair[1], opts);
            let disorder = if opts.reverse {
                order == std::cmp::Ordering::Less
            } else {
                order == std::cmp::Ordering::Greater
            };
            let repeat = opts.unique && order == std::cmp::Ordering::Equal;
            if disorder || repeat {
                return Err(fail(format!(
                    "sort: {label}:{}: disorder: {}",
                    index + 2,
                    pair[1]
                )));
            }
        }
        return Ok(String::new());
    }
    let mut sorted = lines.clone();
    sorted.sort_by(|left, right| compare_lines(left, right, opts));
    let mut out = String::new();
    let mut previous: Option<&str> = None;
    for line in sorted {
        if poller.step() {
            return Err(Abort::Fail(cancel::cancelled()));
        }
        if opts.unique {
            if let Some(last) = previous {
                if compare_lines(last, line, opts) == std::cmp::Ordering::Equal {
                    continue;
                }
            }
            previous = Some(line);
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// The order of two lines under a sort's options.
fn compare_lines(left: &str, right: &str, opts: &SortOptions) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let base = if opts.numeric {
        let left_number = leading_number(left);
        let right_number = leading_number(right);
        left_number
            .partial_cmp(&right_number)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.cmp(right))
    } else if opts.ignore_case {
        fold_text(left)
            .cmp(&fold_text(right))
            .then_with(|| left.cmp(right))
    } else {
        left.cmp(right)
    };
    if opts.reverse {
        base.reverse()
    } else {
        base
    }
}

/// The number a line starts with, for a numeric sort.
fn leading_number(line: &str) -> f64 {
    let start = line.trim_start();
    let mut end = 0;
    let mut seen_digit = false;
    for (index, ch) in start.char_indices() {
        let wanted = match ch {
            '+' | '-' if !seen_digit && index == 0 => true,
            '.' => seen_digit,
            _ => ch.is_ascii_digit(),
        };
        if !wanted {
            break;
        }
        if ch.is_ascii_digit() {
            seen_digit = true;
        }
        end = index + ch.len_utf8();
    }
    start[..end].parse::<f64>().unwrap_or(0.0)
}

/// The `A`-`Z` fold a case-insensitive sort uses.
fn fold_text(text: &str) -> String {
    text.chars()
        .map(|ch| ch.to_ascii_lowercase())
        .collect::<String>()
}

// ----------------------------------------------------------------------- uniq

fn run_uniq(plan: &UniqPlan, input: &str) -> Step<(String, String, i32)> {
    let text = match &plan.source {
        Some(source) => match crate::filters::unique_lines(&source.path, &plan.opts) {
            Ok(text) => text,
            Err(error) => return Ok((String::new(), format!("uniq: {error}\n"), 1)),
        },
        None => unique_text(input, &plan.opts),
    };
    Ok((text, String::new(), 0))
}

/// Collapse runs of equal lines in a text.
fn unique_text(text: &str, opts: &UniqueOptions) -> String {
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for line in text.lines() {
        let same = runs
            .last()
            .is_some_and(|(previous, _)| same_text(previous, line, opts.ignore_case));
        match runs.last_mut() {
            Some(last) if same => last.1 += 1,
            _ => runs.push((line, 1)),
        }
    }
    let mut out = String::new();
    for (line, count) in runs {
        if opts.only_repeated && count < 2 {
            continue;
        }
        if opts.count {
            let digits = count.to_string();
            for _ in digits.len()..7 {
                out.push(' ');
            }
            out.push_str(&digits);
            out.push(' ');
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Whether two lines are one run.
fn same_text(left: &str, right: &str, ignore_case: bool) -> bool {
    if ignore_case {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

// ------------------------------------------------------------------------ cut

fn run_cut(plan: &CutPlan, input: &str, session: &Session<'_>) -> Step<(String, String, i32)> {
    if plan.sources.len() == 1 {
        let source = &plan.sources[0];
        return match crate::filters::select_columns(&source.path, &plan.opts) {
            Ok(text) => Ok((text, String::new(), 0)),
            Err(error) => Ok((String::new(), format!("cut: {error}\n"), 1)),
        };
    }
    let mut joined = String::new();
    if plan.sources.is_empty() {
        joined.push_str(input);
    } else {
        for source in &plan.sources {
            joined.push_str(&obtained!(read_operand(session, "cut", source)));
        }
    }
    Ok((
        cut_text(&joined, &plan.opts, &plan.selection),
        String::new(),
        0,
    ))
}

/// Which fields of a line to keep: one-based positions, an open end for `4-`.
struct Selection {
    ranges: Vec<(usize, Option<usize>)>,
}

impl Selection {
    fn holds(&self, position: usize) -> bool {
        self.ranges
            .iter()
            .any(|(start, end)| position >= *start && end.is_none_or(|end| position <= end))
    }
}

/// The `cut` field list: `1,3`, `2-4`, `-3`, `4-`.
fn parse_selection(spec: &str) -> std::result::Result<Selection, String> {
    let mut ranges = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (start, end) = match part.split_once('-') {
            Some((left, right)) => {
                let start = if left.trim().is_empty() {
                    1
                } else {
                    number_at(left, spec)?
                };
                let end = if right.trim().is_empty() {
                    None
                } else {
                    Some(number_at(right, spec)?)
                };
                if let Some(end) = end {
                    if end < start {
                        return Err(format!("invalid decreasing range '{spec}'"));
                    }
                }
                (start, end)
            }
            None => {
                let only = number_at(part, spec)?;
                (only, Some(only))
            }
        };
        ranges.push((start, end));
    }
    if ranges.is_empty() {
        return Err(format!("invalid range '{spec}'"));
    }
    Ok(Selection { ranges })
}

/// One position in a field list.
fn number_at(text: &str, spec: &str) -> std::result::Result<usize, String> {
    match text.trim().parse::<usize>() {
        Ok(0) => Err(format!(
            "fields and positions are numbered from 1: '{spec}'"
        )),
        Ok(value) => Ok(value),
        Err(_) => Err(format!("invalid range '{spec}'")),
    }
}

/// The selected fields of each line of a text.
fn cut_text(text: &str, opts: &ColumnOptions, selection: &Selection) -> String {
    let mut out = String::new();
    for line in text.lines() {
        match opts.delimiter {
            Some(delimiter) => {
                if !line.contains(delimiter) {
                    if !opts.only_delimited {
                        out.push_str(line);
                        out.push('\n');
                    }
                    continue;
                }
                let separator = opts.output_delimiter.unwrap_or(delimiter);
                let mut written = false;
                for (index, field) in line.split(delimiter).enumerate() {
                    if selection.holds(index + 1) == opts.complement {
                        continue;
                    }
                    if written {
                        out.push(separator);
                    }
                    out.push_str(field);
                    written = true;
                }
                out.push('\n');
            }
            None => {
                if !line.chars().any(char::is_whitespace) && opts.only_delimited {
                    continue;
                }
                let separator = opts.output_delimiter.unwrap_or(' ');
                let mut written = false;
                for (index, field) in line.split_whitespace().enumerate() {
                    if selection.holds(index + 1) == opts.complement {
                        continue;
                    }
                    if written {
                        out.push(separator);
                    }
                    out.push_str(field);
                    written = true;
                }
                out.push('\n');
            }
        }
    }
    out
}

// ------------------------------------------------------------------------- tr

fn run_tr(plan: &TrPlan, input: &str, session: &Session<'_>) -> Step<(String, String, i32)> {
    let out = translate_text(input, &plan.opts);
    if out.len() > MAX_BYTES {
        return Err(session.overflow("tr"));
    }
    Ok((out, String::new(), 0))
}

/// A character set: each character stands for itself, and `x-y` for a run.
fn parse_set(text: &str) -> Vec<char> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let low = chars[at];
        // A range needs a left endpoint, a `-`, and a right endpoint, and the
        // dash may not be the last character of the set.
        if at + 2 < chars.len() && chars[at + 1] == '-' {
            let high = chars[at + 2];
            if low <= high {
                for code in (low as u32)..=(high as u32) {
                    if let Some(expanded) = char::from_u32(code) {
                        out.push(expanded);
                    }
                }
                at += 3;
                continue;
            }
        }
        out.push(low);
        at += 1;
    }
    out
}

/// Translate, delete and squeeze a text's characters.
fn translate_text(text: &str, opts: &TranslateOptions) -> String {
    let from = parse_set(&opts.from);
    let to = parse_set(&opts.to);
    let mut translation: std::collections::HashMap<char, char> = std::collections::HashMap::new();
    if let (false, Some(&last)) = (opts.delete, to.last()) {
        for (index, &source) in from.iter().enumerate() {
            translation.insert(source, to.get(index).copied().unwrap_or(last));
        }
    }
    let deleted: std::collections::HashSet<char> = if opts.delete {
        from.iter().copied().collect()
    } else {
        std::collections::HashSet::new()
    };
    let squeezed: std::collections::HashSet<char> = if opts.squeeze {
        if !to.is_empty() {
            to.iter().copied().collect()
        } else if !opts.delete {
            from.iter().copied().collect()
        } else {
            std::collections::HashSet::new()
        }
    } else {
        std::collections::HashSet::new()
    };

    let mut out = String::with_capacity(text.len());
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        if opts.delete && deleted.contains(&ch) {
            continue;
        }
        let produced = translation.get(&ch).copied().unwrap_or(ch);
        if squeezed.contains(&produced) && previous == Some(produced) {
            continue;
        }
        out.push(produced);
        previous = Some(produced);
    }
    out
}

// ------------------------------------------------------------------------ awk

fn run_awk(plan: &AwkPlan, input: &str, session: &Session<'_>) -> Step<(String, String, i32)> {
    let mut text = String::new();
    if plan.sources.is_empty() {
        text.push_str(input);
    } else {
        for source in &plan.sources {
            let body = obtained!(read_operand(session, "awk", source));
            text.push_str(&body);
            if !body.is_empty() && !body.ends_with('\n') {
                text.push('\n');
            }
        }
    }
    let printed = match crate::fields::process_fields(
        &text,
        &plan.program,
        plan.field_sep,
        session.request.cancel,
    ) {
        Ok(printed) => printed,
        // The program is outside the subset this crate's field kernel reads, so
        // the real one is the right thing to run.
        Err(_) => return Err(session.hand_back()),
    };
    if printed.len() > MAX_BYTES {
        return Err(session.overflow("awk"));
    }
    Ok((printed, String::new(), 0))
}

// ------------------------------------------------------------------------- jq

fn run_jq(plan: &JqPlan, session: &Session<'_>) -> Step<(String, String, i32)> {
    let text =
        match crate::jsonq::query_json(&plan.source.path, &plan.filter, session.request.cancel) {
            Ok(text) => text,
            Err(_) => return Err(session.hand_back()),
        };
    if text.len() > MAX_BYTES {
        return Err(session.overflow("jq"));
    }
    Ok((text, String::new(), 0))
}

// ---------------------------------------------------------------------- iconv

fn run_iconv(plan: &IconvPlan, session: &Session<'_>) -> Step<(String, String, i32)> {
    let text = match crate::encoding::convert_encoding(
        &plan.source.path,
        plan.from.as_deref(),
        &plan.to,
        session.request.cancel,
    ) {
        Ok(text) => text,
        Err(_) => return Err(session.hand_back()),
    };
    if text.len() > MAX_BYTES {
        return Err(session.overflow("iconv"));
    }
    Ok((text, String::new(), 0))
}

// ------------------------------------------------------------------ checksums

fn run_hash(plan: &HashPlan, session: &Session<'_>) -> Step<(String, String, i32)> {
    let line =
        match crate::hash::hash_file(&plan.source.path, plan.algorithm, session.request.cancel) {
            Ok(line) => line,
            Err(error) => return Ok((String::new(), format!("{}: {error}\n", plan.name), 1)),
        };
    // The kernel prints the digest and the path it was given; the command prints
    // the digest and the spelling this line used.
    let digest = line
        .trim_start_matches('\\')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    Ok((
        format!("{digest}  {}\n", plan.source.written),
        String::new(),
        0,
    ))
}

// ------------------------------------------------------------------------- du

fn run_du(operand: &Operand, session: &Session<'_>) -> Step<(String, String, i32)> {
    let Ok(metadata) = fs::metadata(&operand.path) else {
        // A size nobody can read is the command's own failure.
        return Ok((
            String::new(),
            format!("du: cannot access '{}'\n", operand.written),
            1,
        ));
    };
    let bytes = if metadata.is_dir() {
        tree_bytes(&operand.path, session)?
    } else {
        metadata.len()
    };
    let kib = bytes.div_ceil(1024);
    Ok((format!("{kib}\t{}\n", operand.written), String::new(), 0))
}

/// Carry out the changes one stage makes, and say nothing about the ones that
/// worked: the shell's own commands are silent, whatever the kernel reports.
fn run_writes(ops: &[WriteOp], session: &mut Session<'_>) -> Step<(String, String, i32)> {
    let mut err = String::new();
    let mut code = 0;
    for op in ops {
        session.alive()?;
        let result = match &op.kind {
            WriteKind::MakeDir { path, parents } => {
                crate::fs_write::make_dir(&path.path, *parents, session.request.cancel)
            }
            WriteKind::Delete {
                path,
                recursive,
                force,
            } => {
                crate::fs_write::delete_path(&path.path, *recursive, *force, session.request.cancel)
            }
            WriteKind::Copy {
                from,
                to,
                recursive,
            } => crate::fs_write::copy_path(
                &from.path,
                &to.path,
                *recursive,
                true,
                session.request.cancel,
            ),
            WriteKind::Move { from, to } => {
                crate::fs_write::move_path(&from.path, &to.path, true, session.request.cancel)
            }
            WriteKind::Stamp { path, create } => {
                crate::fs_write::stamp_path(&path.path, *create, session.request.cancel)
            }
        };
        session.wrote = true;
        if let Err(error) = result {
            code = 1;
            err.push_str(&format!("{}: {error}\n", op.name));
        }
    }
    Ok((String::new(), err, code))
}

/// The bytes of every regular file in a tree, walked without following links.
fn tree_bytes(root: &Path, session: &Session<'_>) -> Step<u64> {
    let mut total: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    let mut poller = Poller::new(session.request.cancel);
    while let Some(directory) = stack.pop() {
        if poller.step() {
            return Err(Abort::Fail(cancel::cancelled()));
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    total = total.saturating_add(metadata.len());
                }
            }
        }
    }
    Ok(total)
}

// ------------------------------------------------------------------------- ls

fn run_ls(plan: &LsPlan, session: &Session<'_>) -> Step<(String, String, i32)> {
    let own;
    let targets: Vec<&Operand> = if plan.operands.is_empty() {
        own = Operand {
            written: ".".to_string(),
            path: session.cwd.clone(),
        };
        vec![&own]
    } else {
        plan.operands.iter().collect()
    };

    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    let mut files: Vec<&Operand> = Vec::new();
    let mut dirs: Vec<&Operand> = Vec::new();
    for target in targets {
        match fs::metadata(&target.path) {
            Ok(metadata) if metadata.is_dir() => dirs.push(target),
            Ok(_) => files.push(target),
            Err(error) => {
                code = 2;
                err.push_str(&format!(
                    "ls: cannot access '{}': {error}\n",
                    target.written
                ));
            }
        }
    }
    let headers = files.len() + dirs.len() > 1;
    let mut printed = false;
    for file in &files {
        hold(session, "ls", &mut out, &format!("{}\n", file.written))?;
        printed = true;
    }
    for directory in &dirs {
        if headers {
            if printed {
                hold(session, "ls", &mut out, "\n")?;
            }
            hold(
                session,
                "ls",
                &mut out,
                &format!("{}:\n", directory.written),
            )?;
        }
        for name in entry_names(&directory.path, plan, session)? {
            hold(session, "ls", &mut out, &format!("{name}\n"))?;
        }
        printed = true;
    }
    Ok((out, err, code))
}

/// The names in one directory, in order, with the hidden ones the flags ask for.
fn entry_names(directory: &Path, plan: &LsPlan, session: &Session<'_>) -> Step<Vec<String>> {
    let entries = fs::read_dir(directory)
        .map_err(|error| fail(format!("ls: cannot open {}: {error}", directory.display())))?;
    let mut names = Vec::new();
    if plan.all && !plan.almost_all {
        names.push(".".to_string());
        names.push("..".to_string());
    }
    let mut poller = Poller::new(session.request.cancel);
    for entry in entries {
        if poller.step() {
            return Err(Abort::Fail(cancel::cancelled()));
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && !plan.all && !plan.almost_all {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

// ----------------------------------------------------------------------- find

fn run_find(plan: &FindPlan, session: &Session<'_>) -> Step<(String, String, i32)> {
    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    let mut poller = Poller::new(session.request.cancel);
    for root in &plan.roots {
        let mut stack = vec![(root.path.clone(), 0usize)];
        while let Some((path, depth)) = stack.pop() {
            if poller.step() {
                return Err(Abort::Fail(cancel::cancelled()));
            }
            let within = plan.max_depth.is_none_or(|limit| depth <= limit);
            if !within {
                continue;
            }
            let metadata = fs::symlink_metadata(&path);
            let kind = metadata.as_ref().ok().map(|meta| meta.file_type());
            if keeps_find_entry(plan, &path, depth, kind.as_ref()) {
                let relative = relative_to(&path, &root.path);
                hold(
                    session,
                    "find",
                    &mut out,
                    &format!("{}\n", join_display(&root.written, &relative)),
                )?;
            }
            let descend = kind.as_ref().is_some_and(|kind| kind.is_dir());
            if !descend {
                continue;
            }
            if plan.max_depth.is_some_and(|limit| depth >= limit) {
                continue;
            }
            match fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        stack.push((entry.path(), depth + 1));
                    }
                }
                Err(error) => {
                    code = 1;
                    err.push_str(&format!(
                        "find: '{}': {error}\n",
                        join_display(&root.written, &relative_to(&path, &root.path))
                    ));
                }
            }
        }
    }
    Ok((out, err, code))
}

/// Whether the walk keeps one entry.
fn keeps_find_entry(
    plan: &FindPlan,
    path: &Path,
    depth: usize,
    kind: Option<&fs::FileType>,
) -> bool {
    if depth < plan.min_depth {
        return false;
    }
    if let Some(wanted) = plan.kind {
        let matches = match (wanted, kind) {
            ('f', Some(kind)) => kind.is_file(),
            ('d', Some(kind)) => kind.is_dir(),
            _ => false,
        };
        if !matches {
            return false;
        }
    }
    if let Some(glob) = &plan.name {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        if !glob.matches(&name, plan.ignore_case) {
            return false;
        }
    }
    true
}

/// `path` relative to `root`, with `/` between the parts.
fn relative_to(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rest) => rest.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    }
}

/// The spelling the line used for `root` followed by a relative path.
fn join_display(root: &str, relative: &str) -> String {
    if relative.is_empty() {
        return root.to_string();
    }
    if root.ends_with('/') || root.ends_with('\\') {
        format!("{root}{relative}")
    } else {
        format!("{root}/{relative}")
    }
}

// ---------------------------------------------------------------------------
// grep: a matcher small enough to say what it cannot read
// ---------------------------------------------------------------------------

/// Which regular-expression language a pattern is written in.
#[derive(Clone, Copy)]
enum Dialect {
    /// `grep` without `-E`: the operators `+ ? ( ) | { }` are literal unless
    /// they are escaped.
    Basic,
    /// `rg` and `grep -E`: every unescaped operator is an operator.
    Extended,
}

/// A search: the pattern, the flags, and what to search.
struct GrepPlan {
    matcher: Program,
    invert: bool,
    number: bool,
    count: bool,
    list: bool,
    no_filename: bool,
    recursive: bool,
    paths: Vec<Operand>,
}

fn plan_grep(
    args: &[String],
    stdin: &Stdin,
    session: &Session<'_>,
    default_dialect: Dialect,
) -> Step<Action> {
    let mut invert = false;
    // One of these commands numbers its lines by default and the other does
    // not, and a reader of either expects what its own command prints.
    let mut number = matches!(default_dialect, Dialect::Extended);
    let mut count = false;
    let mut list = false;
    let mut ignore_case = false;
    let mut fixed = false;
    let mut no_filename = false;
    let mut recursive = false;
    let mut dialect = default_dialect;
    let mut patterns: Vec<String> = Vec::new();
    let mut operands: Vec<String> = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "--" {
            index += 1;
            while let Some(rest) = args.get(index) {
                operands.push(rest.clone());
                index += 1;
            }
            break;
        }
        if arg.starts_with("--") {
            match arg.as_str() {
                "--ignore-case" => ignore_case = true,
                "--line-number" => number = true,
                "--no-line-number" => number = false,
                "--count" => count = true,
                "--files-with-matches" => list = true,
                "--invert-match" => invert = true,
                "--fixed-strings" => fixed = true,
                "--extended-regexp" => dialect = Dialect::Extended,
                "--basic-regexp" => dialect = Dialect::Basic,
                "--recursive" => recursive = true,
                "--no-filename" => no_filename = true,
                _ => return Err(Abort::HandBack),
            }
        } else if let Some(rest) = arg.strip_prefix("-e") {
            patterns.push(flag_value(args, &mut index, rest)?);
        } else if arg.starts_with('-') && arg != "-" {
            for letter in flag_letters(arg, "inclvNEFGhrRe")? {
                match letter {
                    'i' => ignore_case = true,
                    'n' => number = true,
                    'N' => number = false,
                    'c' => count = true,
                    'l' => list = true,
                    'v' => invert = true,
                    'F' => fixed = true,
                    'E' => dialect = Dialect::Extended,
                    'G' => dialect = Dialect::Basic,
                    'r' | 'R' => recursive = true,
                    // `-h` means "no filename" to one of these commands and
                    // "help" to the other, and neither is worth guessing at.
                    _ => {
                        if matches!(default_dialect, Dialect::Basic) {
                            no_filename = true;
                        } else {
                            return Err(Abort::HandBack);
                        }
                    }
                }
            }
        } else {
            operands.push(arg.clone());
        }
        index += 1;
    }
    if patterns.len() > 1 {
        // Several patterns search for any of them, which is a program this run
        // would have to build rather than a pattern it reads.
        return Err(Abort::HandBack);
    }
    let pattern = match patterns.pop() {
        Some(pattern) => pattern,
        None => {
            if operands.is_empty() {
                return Err(Abort::HandBack);
            }
            operands.remove(0)
        }
    };
    let matcher = if fixed {
        compile_fixed(&pattern, ignore_case)?
    } else {
        compile_pattern(&pattern, dialect, ignore_case)?
    };

    let mut paths = Vec::with_capacity(operands.len());
    for operand in &operands {
        paths.push(Operand::new(session, operand)?);
    }
    if paths.is_empty() {
        if recursive {
            paths.push(Operand::new(session, ".")?);
        } else if matches!(stdin, Stdin::Nothing) {
            // With no file and no input the real command reads the caller's
            // terminal.
            return Err(Abort::HandBack);
        }
    }
    Ok(Action::Grep(GrepPlan {
        matcher,
        invert,
        number,
        count,
        list,
        no_filename,
        recursive,
        paths,
    }))
}

fn run_grep(plan: &GrepPlan, input: &str, session: &Session<'_>) -> Step<(String, String, i32)> {
    let mut targets: Vec<(String, Option<PathBuf>)> = Vec::new();
    let mut err = String::new();
    let mut failed = false;
    if plan.paths.is_empty() {
        targets.push((String::new(), None));
    }
    for path in &plan.paths {
        match fs::metadata(&path.path) {
            Ok(metadata) if metadata.is_dir() => {
                if !plan.recursive {
                    err.push_str(&format!("grep: {}: is a directory\n", path.written));
                    failed = true;
                    continue;
                }
                let mut found = Vec::new();
                walk_files(&path.path, &mut found, session)?;
                for file in found {
                    let label = join_display(&path.written, &relative_to(&file, &path.path));
                    targets.push((label, Some(file)));
                }
            }
            Ok(_) => targets.push((path.written.clone(), Some(path.path.clone()))),
            Err(error) => {
                err.push_str(&format!("grep: {}: {error}\n", path.written));
                failed = true;
            }
        }
    }

    let show_filename = !plan.no_filename && targets.len() > 1;
    let mut out = String::new();
    let mut any = false;
    let mut poller = Poller::new(session.request.cancel);
    for (label, path) in &targets {
        let text = match path {
            Some(path) => match read_search_text(path) {
                Some(text) => text,
                // A binary file is neither searched nor reported: those bytes
                // are not lines, and repairing them would answer with a
                // different document.
                None => continue,
            },
            None => input.to_string(),
        };
        let mut hits = 0;
        for (index, line) in text.lines().enumerate() {
            if poller.step() {
                return Err(Abort::Fail(cancel::cancelled()));
            }
            let chars: Vec<char> = line.chars().collect();
            if plan.matcher.is_match(&chars) == plan.invert {
                continue;
            }
            hits += 1;
            any = true;
            if plan.list {
                break;
            }
            if plan.count {
                continue;
            }
            let mut piece = String::new();
            if show_filename {
                piece.push_str(label);
                piece.push(':');
            }
            if plan.number {
                piece.push_str(&(index + 1).to_string());
                piece.push(':');
            }
            piece.push_str(line);
            piece.push('\n');
            hold(session, "grep", &mut out, &piece)?;
        }
        if plan.list {
            if hits > 0 {
                hold(session, "grep", &mut out, &format!("{label}\n"))?;
            }
        } else if plan.count {
            // A count is a count even when it is nothing, which is what a caller
            // reading this output depends on.
            let mut piece = String::new();
            if show_filename {
                piece.push_str(label);
                piece.push(':');
            }
            piece.push_str(&hits.to_string());
            piece.push('\n');
            hold(session, "grep", &mut out, &piece)?;
        }
    }
    let code = if failed {
        2
    } else if any {
        0
    } else {
        1
    };
    Ok((out, err, code))
}

/// Every file under `root`, in directory order.
fn walk_files(root: &Path, out: &mut Vec<PathBuf>, session: &Session<'_>) -> Step<()> {
    let mut poller = Poller::new(session.request.cancel);
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        if poller.step() {
            return Err(Abort::Fail(cancel::cancelled()));
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
        files.sort();
        dirs.sort();
        out.extend(files);
        for directory in dirs.into_iter().rev() {
            stack.push(directory);
        }
    }
    Ok(())
}

/// A file's text, or `None` when it does not decode to any.
fn read_search_text(path: &Path) -> Option<String> {
    let bytes = crate::cache::read_file_verified(path).ok()?;
    let decoded = crate::decode::decode(&bytes);
    if decoded.is_binary {
        return None;
    }
    Some(decoded.text)
}

// ---------------------------------------------------------------------------
// The matcher
// ---------------------------------------------------------------------------

/// How many instructions a pattern may compile to, which bounds both the work
/// one line costs and the depth of the closure walk.
const MAX_PROGRAM: usize = 512;

/// One step of a compiled pattern.
#[derive(Clone, Copy)]
enum Inst {
    Char(char),
    Class(usize),
    Any,
    Split(usize, usize),
    Jump(usize),
    /// The start of the line.
    Start,
    /// The end of the line.
    End,
    Match,
}

/// A set of characters, with ranges and an optional negation.
#[derive(Clone)]
struct Class {
    ranges: Vec<(char, char)>,
    negated: bool,
}

impl Class {
    fn holds(&self, ch: char) -> bool {
        self.ranges
            .iter()
            .any(|(low, high)| ch >= *low && ch <= *high)
            != self.negated
    }
}

/// A pattern, compiled.
struct Program {
    insts: Vec<Inst>,
    classes: Vec<Class>,
    ignore_case: bool,
}

impl Program {
    /// Whether the pattern matches anywhere in one line.
    fn is_match(&self, line: &[char]) -> bool {
        let count = self.insts.len();
        let mut current: Vec<usize> = Vec::with_capacity(count);
        let mut next: Vec<usize> = Vec::with_capacity(count);
        let mut seen_current = vec![false; count];
        let mut seen_next = vec![false; count];
        let mut at = 0;
        loop {
            self.close(&mut current, &mut seen_current, 0, at, line.len());
            if current
                .iter()
                .any(|&pc| matches!(self.insts[pc], Inst::Match))
            {
                return true;
            }
            let Some(&raw) = line.get(at) else {
                return false;
            };
            let ch = self.fold(raw);
            for &pc in &current {
                match self.insts[pc] {
                    Inst::Char(expected) if expected == ch => {
                        self.close(&mut next, &mut seen_next, pc + 1, at + 1, line.len());
                    }
                    Inst::Class(which) if self.classes[which].holds(ch) => {
                        self.close(&mut next, &mut seen_next, pc + 1, at + 1, line.len());
                    }
                    Inst::Any => {
                        self.close(&mut next, &mut seen_next, pc + 1, at + 1, line.len());
                    }
                    _ => {}
                }
            }
            std::mem::swap(&mut current, &mut next);
            std::mem::swap(&mut seen_current, &mut seen_next);
            next.clear();
            seen_next.fill(false);
            at += 1;
        }
    }

    /// Follow the instructions that consume nothing from `pc`, and record every
    /// one that is waiting for a character.
    fn close(&self, list: &mut Vec<usize>, seen: &mut [bool], pc: usize, at: usize, end: usize) {
        if seen[pc] {
            return;
        }
        seen[pc] = true;
        match self.insts[pc] {
            Inst::Split(left, right) => {
                self.close(list, seen, left, at, end);
                self.close(list, seen, right, at, end);
            }
            Inst::Jump(target) => self.close(list, seen, target, at, end),
            Inst::Start => {
                if at == 0 {
                    self.close(list, seen, pc + 1, at, end);
                }
            }
            Inst::End => {
                if at == end {
                    self.close(list, seen, pc + 1, at, end);
                }
            }
            _ => list.push(pc),
        }
    }

    /// The form a character takes when case does not matter.
    fn fold(&self, ch: char) -> char {
        if self.ignore_case {
            ch.to_ascii_lowercase()
        } else {
            ch
        }
    }
}

/// What a pattern said, before it becomes instructions.
enum Re {
    Empty,
    Char(char),
    Class(Class),
    Any,
    Start,
    End,
    Cat(Vec<Re>),
    Alt(Vec<Re>),
    Star(Box<Re>),
    Plus(Box<Re>),
    Quest(Box<Re>),
}

/// The pieces a pattern is made of, once quoting has been read.
enum PToken {
    Literal(char),
    Class(Class),
    Any,
    Star,
    Plus,
    Quest,
    Alternation,
    Start,
    End,
}

/// Compile a pattern in one dialect, or hand the line back.
fn compile_pattern(pattern: &str, dialect: Dialect, ignore_case: bool) -> Step<Program> {
    let tokens = scan_tokens(pattern, dialect)?;
    let mut at = 0;
    let ast = read_alternation(&tokens, &mut at)?;
    if at != tokens.len() {
        return Err(Abort::HandBack);
    }
    build(&ast, ignore_case)
}

/// Compile a pattern that matches itself, which is `-F`.
fn compile_fixed(pattern: &str, ignore_case: bool) -> Step<Program> {
    let ast = Re::Cat(pattern.chars().map(Re::Char).collect());
    build(&ast, ignore_case)
}

/// Turn a pattern into instructions.
fn build(ast: &Re, ignore_case: bool) -> Step<Program> {
    let mut insts = Vec::new();
    let mut classes = Vec::new();
    emit(ast, &mut insts, &mut classes, ignore_case);
    insts.push(Inst::Match);
    if insts.len() > MAX_PROGRAM {
        return Err(Abort::HandBack);
    }
    Ok(Program {
        insts,
        classes,
        ignore_case,
    })
}

/// Append the instructions for one node.
fn emit(node: &Re, insts: &mut Vec<Inst>, classes: &mut Vec<Class>, ignore_case: bool) {
    match node {
        Re::Empty => {}
        Re::Char(ch) => insts.push(Inst::Char(if ignore_case {
            ch.to_ascii_lowercase()
        } else {
            *ch
        })),
        Re::Class(class) => {
            let stored = if ignore_case {
                folded_class(class)
            } else {
                class.clone()
            };
            classes.push(stored);
            insts.push(Inst::Class(classes.len() - 1));
        }
        Re::Any => insts.push(Inst::Any),
        Re::Start => insts.push(Inst::Start),
        Re::End => insts.push(Inst::End),
        Re::Cat(parts) => {
            for part in parts {
                emit(part, insts, classes, ignore_case);
            }
        }
        Re::Alt(parts) => {
            let mut jumps = Vec::new();
            for (index, part) in parts.iter().enumerate() {
                if index + 1 == parts.len() {
                    emit(part, insts, classes, ignore_case);
                    break;
                }
                let split = insts.len();
                insts.push(Inst::Split(0, 0));
                emit(part, insts, classes, ignore_case);
                jumps.push(insts.len());
                insts.push(Inst::Jump(0));
                let after = insts.len();
                insts[split] = Inst::Split(split + 1, after);
            }
            let end = insts.len();
            for jump in jumps {
                insts[jump] = Inst::Jump(end);
            }
        }
        Re::Star(inner) => {
            let split = insts.len();
            insts.push(Inst::Split(0, 0));
            emit(inner, insts, classes, ignore_case);
            insts.push(Inst::Jump(split));
            let after = insts.len();
            insts[split] = Inst::Split(split + 1, after);
        }
        Re::Plus(inner) => {
            let start = insts.len();
            emit(inner, insts, classes, ignore_case);
            let split = insts.len();
            insts.push(Inst::Split(0, 0));
            insts[split] = Inst::Split(start, split + 1);
        }
        Re::Quest(inner) => {
            let split = insts.len();
            insts.push(Inst::Split(0, 0));
            emit(inner, insts, classes, ignore_case);
            insts[split] = Inst::Split(split + 1, insts.len());
        }
    }
}

/// The same class, also holding the other case of every letter it covers.
fn folded_class(class: &Class) -> Class {
    let mut ranges = class.ranges.clone();
    for (low, high) in &class.ranges {
        if *low <= 'Z' && *high >= 'A' {
            ranges.push((low.to_ascii_lowercase(), high.to_ascii_lowercase()));
        }
        if *low <= 'z' && *high >= 'a' {
            ranges.push((low.to_ascii_uppercase(), high.to_ascii_uppercase()));
        }
    }
    Class {
        ranges,
        negated: class.negated,
    }
}

/// Read a pattern into the pieces the parser wants, or hand the line back.
fn scan_tokens(pattern: &str, dialect: Dialect) -> Step<Vec<PToken>> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut at = 0;
    while let Some(&ch) = chars.get(at) {
        at += 1;
        match ch {
            '\\' => {
                let Some(&next) = chars.get(at) else {
                    return Err(Abort::HandBack);
                };
                at += 1;
                match next {
                    'd' => tokens.push(PToken::Class(digit_class())),
                    'D' => tokens.push(PToken::Class(negated(digit_class()))),
                    'w' => tokens.push(PToken::Class(word_class())),
                    'W' => tokens.push(PToken::Class(negated(word_class()))),
                    's' => tokens.push(PToken::Class(space_class())),
                    'S' => tokens.push(PToken::Class(negated(space_class()))),
                    'n' => tokens.push(PToken::Literal('\n')),
                    't' => tokens.push(PToken::Literal('\t')),
                    'r' => tokens.push(PToken::Literal('\r')),
                    // Word boundaries, anchors that need a context this matcher
                    // does not carry, repetitions and back references.
                    'b' | 'B' | 'A' | 'z' | 'Z' | 'x' | 'u' | 'p' | 'P' => {
                        return Err(Abort::HandBack)
                    }
                    '1'..='9' => return Err(Abort::HandBack),
                    '(' | ')' | '|' | '+' | '?' | '{' | '}' => {
                        let operator = match next {
                            '(' | ')' => {
                                // A group is a language this matcher does not
                                // carry.
                                return Err(Abort::HandBack);
                            }
                            '|' => PToken::Alternation,
                            '+' => PToken::Plus,
                            '?' => PToken::Quest,
                            _ => return Err(Abort::HandBack),
                        };
                        if matches!(dialect, Dialect::Basic) {
                            tokens.push(operator);
                        } else {
                            tokens.push(PToken::Literal(next));
                        }
                    }
                    other => tokens.push(PToken::Literal(other)),
                }
            }
            '.' => tokens.push(PToken::Any),
            '*' => tokens.push(PToken::Star),
            '[' => {
                let (class, after) = read_class(&chars, at)?;
                at = after;
                tokens.push(PToken::Class(class));
            }
            '^' => tokens.push(PToken::Start),
            '$' => tokens.push(PToken::End),
            '+' | '?' => {
                if matches!(dialect, Dialect::Basic) {
                    tokens.push(PToken::Literal(ch));
                } else {
                    tokens.push(if ch == '+' {
                        PToken::Plus
                    } else {
                        PToken::Quest
                    });
                }
            }
            '|' => {
                if matches!(dialect, Dialect::Basic) {
                    tokens.push(PToken::Literal('|'));
                } else {
                    tokens.push(PToken::Alternation);
                }
            }
            '(' | ')' => {
                if matches!(dialect, Dialect::Basic) {
                    tokens.push(PToken::Literal(ch));
                } else {
                    // A group is a language this matcher does not carry.
                    return Err(Abort::HandBack);
                }
            }
            '{' | '}' => {
                if matches!(dialect, Dialect::Basic) {
                    tokens.push(PToken::Literal(ch));
                } else {
                    // A counted repetition is a count this matcher does not
                    // expand.
                    return Err(Abort::HandBack);
                }
            }
            other => tokens.push(PToken::Literal(other)),
        }
    }
    Ok(tokens)
}

/// The class `[` introduces, and where it ends.
fn read_class(chars: &[char], from: usize) -> Step<(Class, usize)> {
    let mut at = from;
    let mut negated = false;
    if chars.get(at) == Some(&'^') {
        negated = true;
        at += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    while let Some(&ch) = chars.get(at) {
        if ch == ']' && !first {
            return Ok((Class { ranges, negated }, at + 1));
        }
        first = false;
        if ch == '[' && chars.get(at + 1) == Some(&':') {
            // A named class such as `[:alpha:]`.
            return Err(Abort::HandBack);
        }
        if ch == '\\' {
            let Some(&next) = chars.get(at + 1) else {
                return Err(Abort::HandBack);
            };
            match next {
                'd' => ranges.extend(digit_class().ranges),
                'w' => ranges.extend(word_class().ranges),
                's' => ranges.extend(space_class().ranges),
                'n' => ranges.push(('\n', '\n')),
                't' => ranges.push(('\t', '\t')),
                'r' => ranges.push(('\r', '\r')),
                other if other.is_ascii_alphanumeric() => return Err(Abort::HandBack),
                other => ranges.push((other, other)),
            }
            at += 2;
            continue;
        }
        if chars.get(at + 1) == Some(&'-') && chars.get(at + 2).is_some_and(|&end| end != ']') {
            let high = chars[at + 2];
            if high < ch {
                return Err(Abort::HandBack);
            }
            ranges.push((ch, high));
            at += 3;
            continue;
        }
        ranges.push((ch, ch));
        at += 1;
    }
    // A `[` with no `]` is not a class at all.
    Err(Abort::HandBack)
}

fn digit_class() -> Class {
    Class {
        ranges: vec![('0', '9')],
        negated: false,
    }
}

fn word_class() -> Class {
    Class {
        ranges: vec![('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')],
        negated: false,
    }
}

fn space_class() -> Class {
    Class {
        ranges: vec![
            (' ', ' '),
            ('\t', '\t'),
            ('\n', '\n'),
            ('\r', '\r'),
            ('\u{b}', '\u{c}'),
        ],
        negated: false,
    }
}

fn negated(class: Class) -> Class {
    Class {
        ranges: class.ranges,
        negated: true,
    }
}

/// `alternation := concatenation ('|' concatenation)*`
fn read_alternation(tokens: &[PToken], at: &mut usize) -> Step<Re> {
    let mut parts = vec![read_concatenation(tokens, at)?];
    while matches!(tokens.get(*at), Some(PToken::Alternation)) {
        *at += 1;
        parts.push(read_concatenation(tokens, at)?);
    }
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        Re::Alt(parts)
    })
}

/// `concatenation := repeat*`
fn read_concatenation(tokens: &[PToken], at: &mut usize) -> Step<Re> {
    let mut parts = Vec::new();
    while starts_atom(tokens.get(*at)) {
        parts.push(read_repeat(tokens, at)?);
    }
    Ok(match parts.len() {
        0 => Re::Empty,
        1 => parts.remove(0),
        _ => Re::Cat(parts),
    })
}

/// Whether the next piece can begin an atom.
fn starts_atom(piece: Option<&PToken>) -> bool {
    matches!(
        piece,
        Some(PToken::Literal(_))
            | Some(PToken::Class(_))
            | Some(PToken::Any)
            | Some(PToken::Start)
            | Some(PToken::End)
    )
}

/// `repeat := atom ('*' | '+' | '?')*`
fn read_repeat(tokens: &[PToken], at: &mut usize) -> Step<Re> {
    let mut node = read_atom(tokens, at)?;
    loop {
        match tokens.get(*at) {
            Some(PToken::Star) => {
                *at += 1;
                node = Re::Star(Box::new(node));
            }
            Some(PToken::Plus) => {
                *at += 1;
                node = Re::Plus(Box::new(node));
            }
            Some(PToken::Quest) => {
                *at += 1;
                node = Re::Quest(Box::new(node));
            }
            _ => return Ok(node),
        }
    }
}

/// One atom, and everything that cannot start one.
fn read_atom(tokens: &[PToken], at: &mut usize) -> Step<Re> {
    let node = match tokens.get(*at) {
        None => Re::Empty,
        Some(PToken::Literal(ch)) => Re::Char(*ch),
        Some(PToken::Class(class)) => Re::Class(class.clone()),
        Some(PToken::Any) => Re::Any,
        Some(PToken::Start) => Re::Start,
        Some(PToken::End) => Re::End,
        // An operator with nothing before it.
        Some(_) => return Err(Abort::HandBack),
    };
    *at += 1;
    Ok(node)
}

// ---------------------------------------------------------------------------
// Globs, for the one command that takes them
// ---------------------------------------------------------------------------

/// A file-name pattern: `*`, `?`, `[...]` and a backslash that quotes.
struct Glob {
    chars: Vec<char>,
}

impl Glob {
    fn parse(text: &str) -> Step<Glob> {
        Ok(Glob {
            chars: text.chars().collect(),
        })
    }

    /// Whether the pattern matches a whole name.
    fn matches(&self, text: &str, ignore_case: bool) -> bool {
        let name: Vec<char> = text.chars().collect();
        self.at(&self.chars, &name, ignore_case)
    }

    fn at(&self, pattern: &[char], name: &[char], ignore_case: bool) -> bool {
        let Some(&first) = pattern.first() else {
            return name.is_empty();
        };
        match first {
            '*' => {
                let rest = &pattern[1..];
                (0..=name.len()).any(|skip| self.at(rest, &name[skip..], ignore_case))
            }
            '?' => !name.is_empty() && self.at(&pattern[1..], &name[1..], ignore_case),
            '[' => match read_glob_class(pattern) {
                Some((class, used)) => {
                    !name.is_empty()
                        && class.holds(name[0])
                        && self.at(&pattern[used..], &name[1..], ignore_case)
                }
                // An unclosed bracket is the character itself.
                None => {
                    !name.is_empty()
                        && same_char('[', name[0], ignore_case)
                        && self.at(&pattern[1..], &name[1..], ignore_case)
                }
            },
            '\\' if pattern.len() > 1 => {
                !name.is_empty()
                    && same_char(pattern[1], name[0], ignore_case)
                    && self.at(&pattern[2..], &name[1..], ignore_case)
            }
            other => {
                !name.is_empty()
                    && same_char(other, name[0], ignore_case)
                    && self.at(&pattern[1..], &name[1..], ignore_case)
            }
        }
    }
}

/// Whether two characters are the same one under a case rule.
fn same_char(left: char, right: char, ignore_case: bool) -> bool {
    if ignore_case {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

/// The character class a `[` starts in a glob, and how many chars it used.
fn read_glob_class(pattern: &[char]) -> Option<(Class, usize)> {
    let mut at = 1;
    let mut negated = false;
    if pattern.get(at) == Some(&'^') || pattern.get(at) == Some(&'!') {
        negated = true;
        at += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    while let Some(&ch) = pattern.get(at) {
        if ch == ']' && !first {
            return Some((Class { ranges, negated }, at + 1));
        }
        first = false;
        if pattern.get(at + 1) == Some(&'-') && pattern.get(at + 2).is_some_and(|&end| end != ']') {
            ranges.push((ch, pattern[at + 2]));
            at += 3;
            continue;
        }
        ranges.push((ch, ch));
        at += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicBool, Ordering};

    use tempfile::TempDir;

    /// An environment built from pairs, so a test says only what it means.
    fn env_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    /// What the caller sees for one line.
    pub(super) fn attempt(
        cwd: &Path,
        line: &str,
        table: &BTreeMap<String, String>,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Option<Result<Outcome>> {
        try_run(&Request {
            command: line,
            cwd,
            env: table,
            timeout,
            cancel,
        })
    }

    /// A line that has to be answered here, and has to work.
    fn run(cwd: &Path, line: &str) -> Outcome {
        let empty = BTreeMap::new();
        attempt(cwd, line, &empty, Duration::from_secs(10), None)
            .unwrap_or_else(|| panic!("`{line}` should be handled in process"))
            .unwrap_or_else(|error| panic!("`{line}` failed: {error}"))
    }

    /// The same, with an environment.
    fn run_with(cwd: &Path, line: &str, table: &BTreeMap<String, String>) -> Outcome {
        attempt(cwd, line, table, Duration::from_secs(10), None)
            .unwrap_or_else(|| panic!("`{line}` should be handled in process"))
            .unwrap_or_else(|error| panic!("`{line}` failed: {error}"))
    }

    /// The stdout of a line that works.
    fn printed(cwd: &Path, line: &str) -> String {
        run(cwd, line).stdout
    }

    /// A line that has to be handed back, with an environment.
    fn handed_back(cwd: &Path, line: &str, table: &BTreeMap<String, String>) {
        let empty = BTreeMap::new();
        let table = if table.is_empty() { &empty } else { table };
        assert!(
            attempt(cwd, line, table, Duration::from_secs(10), None).is_none(),
            "`{line}` should be handed back to the real shell"
        );
    }

    /// Write a text fixture.
    fn write(dir: &TempDir, name: &str, contents: &str) -> PathBuf {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("fixture directory");
        }
        fs::write(&path, contents.as_bytes()).expect("fixture");
        path
    }

    /// A directory with a couple of files in it.
    fn fixture() -> TempDir {
        let dir = TempDir::new().expect("temp dir");
        write(&dir, "notes.txt", "banana\napple\ncherry\n");
        write(&dir, "words.txt", "one two three\nfour five\n");
        write(&dir, "sub/inside.txt", "needle\n");
        dir
    }

    // ------------------------------------------------------------------- words

    #[test]
    fn a_double_quoted_run_keeps_its_spaces() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo \"a  b   c\""), "a  b   c\n");
    }

    #[test]
    fn a_single_quoted_run_keeps_everything_but_the_quotes() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo 'x  $HOME * .'"), "x  $HOME * .\n");
    }

    #[test]
    fn an_empty_quoted_run_is_an_argument_of_its_own() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "printf '[%s][%s]' '' x"), "[][x]");
    }

    #[test]
    fn a_backslash_quotes_one_character() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo a\\ b"), "a b\n");
    }

    // -------------------------------------------------------------- expansions

    #[test]
    fn a_variable_reads_the_callers_environment_in_both_spellings() {
        let dir = fixture();
        let table = env_of(&[("NAME", "world"), ("GREETING", "hi")]);
        assert_eq!(
            run_with(dir.path(), "echo $GREETING ${NAME}", &table).stdout,
            "hi world\n"
        );
    }

    #[test]
    fn a_value_set_earlier_on_the_line_is_visible_to_a_later_stage() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "export WHO=agent; echo $WHO"),
            "agent\n"
        );
    }

    #[test]
    fn a_quoted_expansion_with_spaces_stays_one_word() {
        let dir = fixture();
        let table = env_of(&[("LIST", "a b")]);
        assert_eq!(
            run_with(dir.path(), "echo \"$LIST\"", &table).stdout,
            "a b\n"
        );
    }

    #[test]
    fn an_unquoted_expansion_a_shell_would_split_is_handed_back() {
        let dir = fixture();
        let table = env_of(&[("LIST", "a b")]);
        handed_back(dir.path(), "echo $LIST", &table);
    }

    #[test]
    fn an_empty_unquoted_expansion_leaves_the_line() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo a $MISSING b"), "a b\n");
    }

    #[test]
    fn a_special_parameter_is_handed_back() {
        let dir = fixture();
        handed_back(dir.path(), "echo $?", &BTreeMap::new());
        handed_back(dir.path(), "echo $1", &BTreeMap::new());
    }

    // ---------------------------------------------------------------- separators

    #[test]
    fn a_semicolon_runs_every_command_in_order() {
        let dir = fixture();
        let outcome = run(dir.path(), "echo one; echo two");
        assert_eq!(outcome.stdout, "one\ntwo\n");
        assert_eq!(outcome.code, 0);
    }

    #[test]
    fn a_newline_separates_commands_like_a_semicolon() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo one\necho two"), "one\ntwo\n");
    }

    #[test]
    fn and_runs_the_next_command_only_after_a_success() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "true && echo yes"), "yes\n");
        assert_eq!(printed(dir.path(), "false && echo no"), "");
    }

    #[test]
    fn or_runs_the_next_command_only_after_a_failure() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "false || echo yes"), "yes\n");
        assert_eq!(printed(dir.path(), "true || echo no"), "");
    }

    #[test]
    fn a_chain_reports_the_status_of_the_last_command_that_ran() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "false || true").code, 0);
        assert_eq!(run(dir.path(), "true && false").code, 1);
        assert_eq!(run(dir.path(), "false; true").code, 0);
        assert_eq!(run(dir.path(), "false").code, 1);
    }

    // ------------------------------------------------------------------ pipes

    #[test]
    fn a_pipeline_feeds_one_stage_to_the_next() {
        let dir = fixture();
        let outcome = run(dir.path(), "echo \"hello world\" | wc -w");
        assert_eq!(outcome.stdout.trim(), "2");
        assert_eq!(outcome.code, 0);
    }

    #[test]
    fn a_pipeline_of_three_stages_threads_the_text_through() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "printf 'b\\na\\nc\\n' | sort | head -2"),
            "a\nb\n"
        );
    }

    #[test]
    fn a_pipeline_reports_its_last_stage() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "echo x | grep absent").code, 1);
        assert_eq!(run(dir.path(), "echo x | grep x").code, 0);
        assert_eq!(run(dir.path(), "echo x | wc -l").stdout.trim(), "1");
    }

    // ----------------------------------------------------------- redirections

    #[test]
    fn a_redirect_writes_a_file_and_prints_nothing() {
        let dir = fixture();
        let outcome = run(dir.path(), "echo hello > out.txt");
        assert_eq!(outcome.stdout, "");
        assert_eq!(
            fs::read_to_string(dir.path().join("out.txt")).expect("read back"),
            "hello\n"
        );
    }

    #[test]
    fn an_appending_redirect_extends_the_file() {
        let dir = fixture();
        run(dir.path(), "echo one > log.txt");
        run(dir.path(), "echo two >> log.txt");
        assert_eq!(
            fs::read_to_string(dir.path().join("log.txt")).expect("read back"),
            "one\ntwo\n"
        );
    }

    #[test]
    fn an_input_redirect_feeds_the_first_stage() {
        let dir = fixture();
        let outcome = run(dir.path(), "wc -l < notes.txt");
        assert_eq!(outcome.stdout.trim(), "3");
    }

    #[test]
    fn a_merged_descriptor_sends_the_error_to_stdout() {
        let dir = fixture();
        let outcome = run(dir.path(), "cat missing.txt 2>&1");
        assert!(
            outcome.stdout.contains("missing.txt"),
            "stdout was {:?}",
            outcome.stdout
        );
        assert_eq!(outcome.stderr, "");
        assert_eq!(outcome.code, 1);
    }

    #[test]
    fn a_merged_descriptor_inside_a_redirect_writes_both_to_the_file() {
        let dir = fixture();
        run(dir.path(), "cat missing.txt > both.txt 2>&1");
        let written = fs::read_to_string(dir.path().join("both.txt")).expect("read back");
        assert!(written.contains("missing.txt"), "wrote {written:?}");
    }

    // ------------------------------------------------------------------ builtins

    #[test]
    fn echo_prints_its_words() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo hello world"), "hello world\n");
        assert_eq!(printed(dir.path(), "echo"), "\n");
    }

    #[test]
    fn echo_flags_take_the_shapes_it_accepts() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo -n hello"), "hello");
        assert_eq!(printed(dir.path(), "echo -e 'a\\tb'"), "a\tb\n");
        assert_eq!(printed(dir.path(), "echo -ne 'a\\nb'"), "a\nb");
        assert_eq!(printed(dir.path(), "echo -E 'a\\tb'"), "a\\tb\n");
        assert_eq!(printed(dir.path(), "echo -x"), "-x\n");
    }

    #[test]
    fn printf_reads_its_format_and_arguments() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "printf '%s-%d\\n' x 7"), "x-7\n");
        assert_eq!(printed(dir.path(), "printf '[%5s]' ab"), "[   ab]");
        assert_eq!(printed(dir.path(), "printf '[%-5s]' ab"), "[ab   ]");
        assert_eq!(printed(dir.path(), "printf '%.2f' 3.14159"), "3.14");
        assert_eq!(printed(dir.path(), "printf '%05d' 42"), "00042");
        assert_eq!(printed(dir.path(), "printf '%x %o' 255 8"), "ff 10");
        assert_eq!(printed(dir.path(), "printf '%%'"), "%");
    }

    #[test]
    fn printf_reads_its_format_again_when_arguments_are_left_over() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "printf '<%s>' a b c"), "<a><b><c>");
    }

    #[test]
    fn printf_hands_back_a_conversion_it_does_not_render() {
        let dir = fixture();
        handed_back(dir.path(), "printf '%e' 1.5", &BTreeMap::new());
        handed_back(dir.path(), "printf '%g' 1.5", &BTreeMap::new());
    }

    #[test]
    fn seq_counts_in_the_shapes_it_accepts() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "seq 3"), "1\n2\n3\n");
        assert_eq!(printed(dir.path(), "seq 2 4"), "2\n3\n4\n");
        assert_eq!(printed(dir.path(), "seq 1 2 6"), "1\n3\n5\n");
        assert_eq!(printed(dir.path(), "seq 3 1"), "");
        assert_eq!(printed(dir.path(), "seq -s , 1 3"), "1,2,3\n");
        assert_eq!(printed(dir.path(), "seq 0.5 0.5 1.5"), "0.5\n1.0\n1.5\n");
        assert_eq!(printed(dir.path(), "seq -w 8 11"), "08\n09\n10\n11\n");
    }

    #[test]
    fn seq_hands_back_options_it_does_not_make() {
        let dir = fixture();
        handed_back(dir.path(), "seq -f %.2f 3", &BTreeMap::new());
        handed_back(dir.path(), "seq x", &BTreeMap::new());
    }

    #[test]
    fn pwd_prints_the_directory_the_run_was_given() {
        let dir = fixture();
        let outcome = run(dir.path(), "pwd");
        assert_eq!(
            outcome.stdout.trim_end(),
            slashify(dir.path()),
            "pwd answers with the request's own directory"
        );
    }

    #[test]
    fn cd_moves_the_run_and_nothing_else() {
        let dir = fixture();
        let before = std::env::current_dir().expect("process directory");
        let outcome = run(dir.path(), "cd sub && pwd");
        assert!(
            outcome.stdout.trim_end().ends_with("/sub"),
            "answered {:?}",
            outcome.stdout
        );
        assert_eq!(
            std::env::current_dir().expect("process directory"),
            before,
            "the module must not move the process"
        );
        // The next run starts where its request says, not where the last one
        // ended.
        assert_eq!(
            run(dir.path(), "pwd").stdout.trim_end(),
            slashify(dir.path())
        );
    }

    #[test]
    fn cd_without_an_operand_uses_home() {
        let dir = fixture();
        let sub = dir.path().join("sub");
        let table = env_of(&[("HOME", &slashify(&sub))]);
        let outcome = run_with(dir.path(), "cd && pwd", &table);
        assert!(outcome.stdout.trim_end().ends_with("/sub"));
    }

    #[test]
    fn cd_to_something_that_is_not_a_directory_fails_the_stage() {
        let dir = fixture();
        let outcome = run(dir.path(), "cd notes.txt; pwd");
        assert_eq!(outcome.code, 0);
        assert!(
            outcome.stderr.contains("not a directory"),
            "{:?}",
            outcome.stderr
        );
    }

    #[test]
    fn export_and_unset_change_only_this_run() {
        let dir = fixture();
        let outcome = run(
            dir.path(),
            "export MARK=1; printenv MARK; unset MARK; printenv MARK",
        );
        assert_eq!(outcome.stdout, "1\n");
        assert_eq!(outcome.code, 1, "the second lookup found nothing");
        assert!(
            std::env::var_os("MARK").is_none(),
            "the process is untouched"
        );
    }

    #[test]
    fn export_prints_the_table_when_it_is_asked_for_nothing() {
        let dir = fixture();
        let table = env_of(&[("A", "1")]);
        let outcome = run_with(dir.path(), "export", &table);
        assert!(outcome.stdout.contains("A=\"1\""), "{:?}", outcome.stdout);
    }

    #[test]
    fn env_and_printenv_read_the_table() {
        let dir = fixture();
        let table = env_of(&[("B", "2"), ("A", "1")]);
        assert_eq!(run_with(dir.path(), "env", &table).stdout, "A=1\nB=2\n");
        assert_eq!(run_with(dir.path(), "printenv B", &table).stdout, "2\n");
        assert_eq!(run_with(dir.path(), "printenv Z", &table).code, 1);
    }

    #[test]
    fn true_false_and_the_colon_report_their_status() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "true").code, 0);
        assert_eq!(run(dir.path(), ":").code, 0);
        assert_eq!(run(dir.path(), "false").code, 1);
        assert_eq!(run(dir.path(), "true").stdout, "");
    }

    #[test]
    fn test_reads_strings_numbers_and_files() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "test -f notes.txt").code, 0);
        assert_eq!(run(dir.path(), "test -d notes.txt").code, 1);
        assert_eq!(run(dir.path(), "test -d sub").code, 0);
        assert_eq!(run(dir.path(), "test -z ''").code, 0);
        assert_eq!(run(dir.path(), "test -n abc").code, 0);
        assert_eq!(run(dir.path(), "test a = a").code, 0);
        assert_eq!(run(dir.path(), "test a = b").code, 1);
        assert_eq!(run(dir.path(), "test 3 -gt 2").code, 0);
        assert_eq!(run(dir.path(), "test ! -f absent").code, 0);
    }

    #[test]
    fn the_bracket_form_wants_its_closing_bracket() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "[ -f notes.txt ]").code, 0);
        let missing = run(dir.path(), "[ -f notes.txt");
        assert_eq!(missing.code, 2);
        assert!(missing.stderr.contains("missing"), "{:?}", missing.stderr);
    }

    #[test]
    fn hostname_and_whoami_answer_from_the_environment() {
        let dir = fixture();
        let table = env_of(&[("COMPUTERNAME", "box"), ("USERNAME", "ann")]);
        assert_eq!(run_with(dir.path(), "hostname", &table).stdout, "box\n");
        assert_eq!(run_with(dir.path(), "whoami", &table).stdout, "ann\n");
        handed_back(dir.path(), "hostname", &BTreeMap::new());
        handed_back(dir.path(), "whoami", &BTreeMap::new());
    }

    #[test]
    fn date_prints_a_moment_in_the_zone_it_can_compute() {
        let dir = fixture();
        let utc = env_of(&[("TZ", "UTC0")]);
        let fixed = run_with(dir.path(), "date -u +%Y-%m-%d", &utc);
        assert_eq!(fixed.stdout.trim().len(), 10, "answered {:?}", fixed.stdout);
        assert!(fixed.stdout.trim().starts_with("20"));

        let shifted = run_with(
            dir.path(),
            "date +%Y-%m-%dT%H:%M",
            &env_of(&[("TZ", "ICT-7")]),
        );
        assert_eq!(shifted.stdout.trim().len(), 16, "{:?}", shifted.stdout);

        let zone = run_with(dir.path(), "date '+%Z %z'", &env_of(&[("TZ", "ICT-7")]));
        assert_eq!(zone.stdout.trim(), "ICT +0700");

        // A local zone nobody named is one this run will not invent.
        handed_back(dir.path(), "date", &BTreeMap::new());
    }

    #[test]
    fn date_refuses_a_field_it_does_not_format() {
        let dir = fixture();
        let utc = env_of(&[("TZ", "UTC0")]);
        let outcome = run_with(dir.path(), "date -u +%Q", &utc);
        assert_eq!(outcome.code, 1);
        assert!(outcome.stderr.contains("%Q"), "{:?}", outcome.stderr);
    }

    #[test]
    fn exit_ends_the_line_with_the_status_it_names() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "exit 3").code, 3);
        assert_eq!(run(dir.path(), "exit 3; echo after").stdout, "");
        assert_eq!(run(dir.path(), "false; exit").code, 1);
        assert_eq!(run(dir.path(), "exit 256").code, 0);
    }

    #[test]
    fn sleep_waits_and_stops_when_it_is_asked_to() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "sleep 0").code, 0);
        assert_eq!(run(dir.path(), "sleep 0.01s").code, 0);
        let bad = run(dir.path(), "sleep soon");
        assert_eq!(bad.code, 1);
        assert!(bad.stderr.contains("invalid time interval"));
    }

    #[test]
    fn a_stop_flag_ends_a_sleep_that_is_still_waiting() {
        let dir = fixture();
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let setter = flag.clone();
        let watcher = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            setter.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let empty = BTreeMap::new();
        let outcome = attempt(
            dir.path(),
            "sleep 10",
            &empty,
            Duration::from_secs(30),
            Some(&flag),
        )
        .expect("handled");
        watcher.join().expect("watcher");
        assert_eq!(
            outcome.expect_err("stopped").to_string(),
            "cancelled",
            "a stopped run says what every other stopped operation says"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the flag has to be seen while the wait is still going"
        );
    }

    #[test]
    fn an_empty_line_runs_nothing_and_succeeds() {
        let dir = fixture();
        let outcome = run(dir.path(), "");
        assert_eq!(outcome.stdout, "");
        assert_eq!(outcome.code, 0);
    }

    // ------------------------------------------------------------ text commands

    #[test]
    fn cat_prints_a_file_and_a_pipe() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "cat notes.txt"),
            "banana\napple\ncherry\n"
        );
        assert_eq!(printed(dir.path(), "echo x | cat"), "x\n");
        assert_eq!(
            printed(dir.path(), "cat notes.txt words.txt")
                .lines()
                .count(),
            5
        );
    }

    #[test]
    fn head_and_tail_take_both_spellings_of_a_count() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "head -2 notes.txt"), "banana\napple\n");
        assert_eq!(printed(dir.path(), "head -n 1 notes.txt"), "banana\n");
        assert_eq!(printed(dir.path(), "tail -1 notes.txt"), "cherry\n");
        assert_eq!(
            printed(dir.path(), "printf 'a\\nb\\nc\\n' | head -2"),
            "a\nb\n"
        );
        assert_eq!(
            printed(dir.path(), "printf 'a\\nb\\nc\\n' | tail -2"),
            "b\nc\n"
        );
    }

    #[test]
    fn head_hands_back_a_shape_it_does_not_cut() {
        let dir = fixture();
        handed_back(dir.path(), "head -c 4 notes.txt", &BTreeMap::new());
        handed_back(dir.path(), "head -2 notes.txt words.txt", &BTreeMap::new());
    }

    #[test]
    fn wc_counts_the_columns_it_is_asked_for() {
        let dir = fixture();
        assert_eq!(
            run(dir.path(), "wc -l notes.txt").stdout.trim(),
            "3 notes.txt"
        );
        assert_eq!(
            run(dir.path(), "wc -w words.txt").stdout.trim(),
            "5 words.txt"
        );
        let counted = run(dir.path(), "cat words.txt | wc -l");
        assert_eq!(counted.stdout.trim(), "2");
        let bytes = run(dir.path(), "wc -c words.txt").stdout;
        assert!(bytes.trim().starts_with("24 "), "answered {bytes:?}");
    }

    #[test]
    fn nl_numbers_its_input() {
        let dir = fixture();
        let numbered = printed(dir.path(), "nl notes.txt");
        assert!(numbered.starts_with("     1\tbanana\n"), "{numbered:?}");
        assert!(numbered.contains("     3\tcherry\n"));
        let piped = printed(dir.path(), "printf 'a\\nb\\n' | nl");
        assert_eq!(piped, "     1\ta\n     2\tb\n");
    }

    #[test]
    fn sort_orders_a_file_and_a_pipe_the_same_way() {
        let dir = fixture();
        let from_file = printed(dir.path(), "sort notes.txt");
        let from_pipe = printed(dir.path(), "cat notes.txt | sort");
        assert_eq!(from_file, "apple\nbanana\ncherry\n");
        assert_eq!(
            from_file, from_pipe,
            "the kernel and the in-module ordering have to agree"
        );
        assert_eq!(
            printed(dir.path(), "sort -r notes.txt"),
            "cherry\nbanana\napple\n"
        );
        assert_eq!(
            printed(dir.path(), "printf '10\\n9\\n' | sort -n"),
            "9\n10\n"
        );
    }

    #[test]
    fn sort_hands_back_a_key_it_does_not_model() {
        let dir = fixture();
        handed_back(dir.path(), "sort -k2 notes.txt", &BTreeMap::new());
    }

    #[test]
    fn uniq_collapses_runs_of_equal_lines() {
        let dir = fixture();
        write(&dir, "runs.txt", "a\na\nb\n");
        assert_eq!(printed(dir.path(), "uniq runs.txt"), "a\nb\n");
        assert_eq!(
            printed(dir.path(), "uniq -c runs.txt"),
            "      2 a\n      1 b\n"
        );
        assert_eq!(printed(dir.path(), "printf 'x\\nx\\n' | uniq"), "x\n");
    }

    #[test]
    fn cut_picks_columns() {
        let dir = fixture();
        write(&dir, "cols.txt", "a:b:c\nd:e:f\n");
        assert_eq!(printed(dir.path(), "cut -d: -f2 cols.txt"), "b\ne\n");
        assert_eq!(printed(dir.path(), "cut -d: -f1,3 cols.txt"), "a:c\nd:f\n");
        assert_eq!(printed(dir.path(), "printf 'p:q\\n' | cut -d: -f2"), "q\n");
        let bad = run(dir.path(), "cut -d: -f0 cols.txt");
        assert_eq!(bad.code, 1);
        assert!(bad.stderr.contains("numbered from 1"), "{:?}", bad.stderr);
    }

    #[test]
    fn tr_translates_deletes_and_squeezes() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "tr a-z A-Z < notes.txt"),
            "BANANA\nAPPLE\nCHERRY\n"
        );
        assert_eq!(printed(dir.path(), "printf 'banana\\n' | tr -d a"), "bnn\n");
        assert_eq!(printed(dir.path(), "printf 'aaab\\n' | tr -s a"), "ab\n");
        handed_back(
            dir.path(),
            "tr -d '[:digit:]' < notes.txt",
            &BTreeMap::new(),
        );
    }

    #[test]
    fn awk_runs_a_field_program() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "awk '{print $1}' words.txt"),
            "one\nfour\n"
        );
        assert_eq!(
            printed(dir.path(), "printf 'a:b\\n' | awk -F: '{print $2}'"),
            "b\n"
        );
    }

    #[test]
    fn jq_answers_a_filter_over_a_document() {
        let dir = fixture();
        write(&dir, "doc.json", "{\"name\":\"sample\",\"tags\":[1,2]}\n");
        assert_eq!(printed(dir.path(), "jq .name doc.json"), "\"sample\"\n");
        assert_eq!(printed(dir.path(), "jq '.tags | length' doc.json"), "2\n");
        handed_back(dir.path(), "jq -r .name doc.json", &BTreeMap::new());
    }

    #[test]
    fn iconv_converts_a_file_it_can_read() {
        let dir = fixture();
        let path = dir.path().join("latin.txt");
        fs::write(&path, [b'c', b'a', 0x66, 0xe9, b'\n']).expect("fixture");
        assert_eq!(
            printed(dir.path(), "iconv -f latin1 -t utf-8 latin.txt"),
            "café\n"
        );
    }

    #[test]
    fn stat_answers_with_the_files_facts() {
        let dir = fixture();
        let outcome = run(dir.path(), "stat notes.txt");
        assert_eq!(outcome.code, 0);
        assert!(outcome.stdout.contains("  File:"), "{:?}", outcome.stdout);
        assert!(outcome.stdout.contains("Size: 20"), "{:?}", outcome.stdout);
    }

    #[test]
    fn diff_reports_its_status_and_its_hunks() {
        let dir = fixture();
        write(&dir, "left.txt", "a\nb\n");
        write(&dir, "right.txt", "a\nc\n");
        let outcome = run(dir.path(), "diff left.txt right.txt");
        assert_eq!(outcome.code, 1, "a difference is a status of one");
        assert!(outcome.stdout.contains("-b"), "{:?}", outcome.stdout);
        assert!(outcome.stdout.contains("+c"), "{:?}", outcome.stdout);
        assert_eq!(run(dir.path(), "diff left.txt left.txt").code, 0);
    }

    #[test]
    fn the_checksum_names_digest_a_file() {
        let dir = fixture();
        let expected = crate::hash::hash_file(&dir.path().join("notes.txt"), Algorithm::Md5, None)
            .expect("digest");
        let digest = expected.split_whitespace().next().expect("digest");
        assert_eq!(
            printed(dir.path(), "md5sum notes.txt"),
            format!("{digest}  notes.txt\n"),
            "the line names the file the way the command did"
        );
        let sha = crate::hash::hash_file(&dir.path().join("notes.txt"), Algorithm::Sha256, None)
            .expect("digest")
            .split_whitespace()
            .next()
            .expect("digest")
            .to_string();
        assert_eq!(
            printed(dir.path(), "sha256sum notes.txt"),
            format!("{sha}  notes.txt\n")
        );
    }

    #[test]
    fn the_path_utilities_answer_with_a_path() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "basename sub/inside.txt"),
            "inside.txt\n"
        );
        assert_eq!(printed(dir.path(), "dirname sub/inside.txt"), "sub\n");
        let resolved = run(dir.path(), "realpath sub");
        assert_eq!(
            resolved.stdout.trim_end(),
            slashify(&fs::canonicalize(dir.path().join("sub")).expect("canonical"))
        );
        handed_back(dir.path(), "realpath absent", &BTreeMap::new());
    }

    #[test]
    fn du_reports_a_size_and_the_name_it_was_given() {
        let dir = fixture();
        let outcome = run(dir.path(), "du notes.txt");
        assert_eq!(outcome.stdout.trim(), "1\tnotes.txt");
        let tree = run(dir.path(), "du .");
        assert!(tree.stdout.ends_with("\t.\n"), "{:?}", tree.stdout);
    }

    // -------------------------------------------------------------- the file tree

    #[test]
    fn ls_prints_one_name_per_line() {
        let dir = fixture();
        let listed = printed(dir.path(), "ls");
        assert_eq!(listed, "notes.txt\nsub\nwords.txt\n");
        assert_eq!(printed(dir.path(), "ls sub"), "inside.txt\n");
        let hidden = write(&dir, ".hidden", "x");
        assert!(!printed(dir.path(), "ls").contains(".hidden"));
        assert!(printed(dir.path(), "ls -a").contains(".hidden"));
        assert!(hidden.exists());
    }

    #[test]
    fn ls_reports_a_path_it_cannot_reach() {
        let dir = fixture();
        let outcome = run(dir.path(), "ls absent");
        assert_eq!(outcome.code, 2);
        assert!(
            outcome.stderr.contains("cannot access"),
            "{:?}",
            outcome.stderr
        );
    }

    #[test]
    fn find_walks_a_tree() {
        let dir = fixture();
        let found = printed(dir.path(), "find . -name '*.txt'");
        assert!(found.contains("./notes.txt"), "{found:?}");
        assert!(found.contains("./sub/inside.txt"), "{found:?}");
        let typed = printed(dir.path(), "find sub -type f");
        assert_eq!(typed, "sub/inside.txt\n");
        let shallow = printed(dir.path(), "find . -maxdepth 1 -type f -name '*.txt'");
        assert!(!shallow.contains("sub/"), "{shallow:?}");
    }

    #[test]
    fn find_hands_back_an_expression_it_does_not_speak() {
        let dir = fixture();
        handed_back(dir.path(), "find . -name '*.txt' -delete", &BTreeMap::new());
        handed_back(dir.path(), "find . -name a -o -name b", &BTreeMap::new());
    }

    #[test]
    fn which_finds_a_builtin_and_a_program() {
        let dir = fixture();
        // A bare name becomes a program by its extension on Windows and by its
        // execute bit on Unix, so each host gets the fixture it would recognise.
        #[cfg(windows)]
        let (program, extensions) = ("tool.exe", ".exe;.cmd");
        #[cfg(not(windows))]
        let (program, extensions) = ("tool", "");
        let placed = dir.path().join("bin").join(program);
        fs::create_dir_all(placed.parent().expect("a fixture directory"))
            .expect("fixture directory");
        fs::write(&placed, "").expect("fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&placed, fs::Permissions::from_mode(0o755))
                .expect("an executable fixture");
        }
        let table = env_of(&[
            ("PATH", &slashify(&dir.path().join("bin"))),
            ("PATHEXT", extensions),
        ]);
        assert_eq!(
            run_with(dir.path(), "which echo", &table).stdout,
            "echo: built-in\n"
        );
        let found = run_with(dir.path(), "which tool", &table).stdout;
        assert!(
            found.trim_end().ends_with(&format!("/{program}")),
            "{found:?}"
        );
        let missing = run_with(dir.path(), "which absent", &table);
        assert_eq!(missing.code, 1);
        assert!(missing.stderr.contains("not found"));
    }

    // ------------------------------------------------------------------ grep

    #[test]
    fn grep_searches_a_file_and_a_pipe() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "grep banana notes.txt"), "banana\n");
        assert_eq!(printed(dir.path(), "grep -n app notes.txt"), "2:apple\n");
        assert_eq!(printed(dir.path(), "cat notes.txt | grep -c a"), "2\n");
        assert_eq!(run(dir.path(), "grep absent notes.txt").code, 1);
    }

    #[test]
    fn grep_reads_a_fixed_string_and_a_simple_pattern() {
        let dir = fixture();
        write(&dir, "code.rs", "fn alpha() {}\nlet beta = 1;\n");
        assert_eq!(
            printed(dir.path(), "grep -F 'fn alpha' code.rs"),
            "fn alpha() {}\n"
        );
        assert_eq!(
            printed(dir.path(), "grep 'fn [a-z]*(.*)' code.rs"),
            "fn alpha() {}\n"
        );
        assert_eq!(
            printed(dir.path(), "grep -E 'beta|gamma' code.rs"),
            "let beta = 1;\n"
        );
        assert_eq!(
            printed(dir.path(), "rg '^let' code.rs"),
            "2:let beta = 1;\n",
            "the second line is the one that starts with `let`"
        );
        assert_eq!(
            printed(dir.path(), "rg -N 'beta' code.rs"),
            "let beta = 1;\n",
            "and it can be told not to number"
        );
        assert_eq!(
            printed(dir.path(), "grep -i ALPHA code.rs"),
            "fn alpha() {}\n"
        );
        assert_eq!(printed(dir.path(), "grep -v fn code.rs"), "let beta = 1;\n");
    }

    #[test]
    fn grep_hands_back_a_pattern_it_cannot_read() {
        let dir = fixture();
        // An escaped interval is one, and this matcher does not expand them.
        handed_back(dir.path(), "grep 'a\\{2,3\\}' notes.txt", &BTreeMap::new());
        handed_back(dir.path(), "grep '(a)\\1' notes.txt", &BTreeMap::new());
        handed_back(dir.path(), "rg 'ab{c}' notes.txt", &BTreeMap::new());
        handed_back(dir.path(), "grep '[[:alpha:]]' notes.txt", &BTreeMap::new());
    }

    #[test]
    fn grep_walks_a_tree_when_it_is_asked_to() {
        let dir = fixture();
        let found = printed(dir.path(), "grep -r needle .");
        assert!(found.contains("sub/inside.txt:needle"), "{found:?}");
    }

    // --------------------------------------------------------------- handing back

    #[test]
    fn an_external_program_is_handed_back() {
        let dir = fixture();
        handed_back(dir.path(), "git status", &BTreeMap::new());
        handed_back(dir.path(), "node --version", &BTreeMap::new());
    }

    #[test]
    fn a_construct_outside_the_subset_is_handed_back() {
        let dir = fixture();
        let empty = BTreeMap::new();
        for line in [
            "echo $(pwd)",
            "echo `pwd`",
            "echo a & ",
            "for i in 1 2; do echo $i; done",
            "if true; then echo x; fi",
            "echo *.txt",
            "echo {a,b}",
            "echo ~",
            "cat <<EOF",
            "set -e",
            "echo a 1>&2",
            "echo a &> f",
            "(echo x)",
            "! true",
            "VALUE=1 echo x",
            "echo ${NAME:-x}",
            "echo 'unbalanced",
        ] {
            handed_back(dir.path(), line, &empty);
        }
    }

    #[test]
    fn an_input_the_run_was_not_given_is_handed_back() {
        let dir = fixture();
        handed_back(dir.path(), "cat", &BTreeMap::new());
        handed_back(dir.path(), "sort", &BTreeMap::new());
        handed_back(dir.path(), "grep x", &BTreeMap::new());
    }

    #[test]
    fn a_binary_payload_is_handed_back() {
        let dir = fixture();
        fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3, 0, 9]).expect("fixture");
        handed_back(dir.path(), "cat blob.bin", &BTreeMap::new());
        handed_back(dir.path(), "head -1 blob.bin", &BTreeMap::new());
    }

    #[test]
    fn a_write_command_works_and_says_nothing() {
        let dir = fixture();
        assert_eq!(run(dir.path(), "mkdir out").stdout, "");
        assert!(dir.path().join("out").is_dir());
        run(dir.path(), "mkdir -p deep/deeper");
        assert!(dir.path().join("deep/deeper").is_dir());

        run(dir.path(), "touch fresh.txt");
        assert!(dir.path().join("fresh.txt").is_file());

        run(dir.path(), "cp notes.txt copy.txt");
        assert_eq!(
            fs::read_to_string(dir.path().join("copy.txt")).expect("read back"),
            "banana\napple\ncherry\n"
        );
        run(dir.path(), "cp -r sub second");
        assert!(dir.path().join("second/inside.txt").is_file());

        run(dir.path(), "mv copy.txt moved.txt");
        assert!(dir.path().join("moved.txt").is_file());
        assert!(!dir.path().join("copy.txt").exists());

        run(dir.path(), "rm moved.txt");
        assert!(!dir.path().join("moved.txt").exists());
        // `-f` makes nothing to remove a success.
        assert_eq!(run(dir.path(), "rm -f absent.txt").code, 0);
    }

    #[test]
    fn a_write_command_reports_the_failure_its_command_reports() {
        let dir = fixture();
        let removed = run(dir.path(), "rm sub");
        assert_eq!(removed.code, 1);
        assert!(!removed.stderr.is_empty(), "a refusal has to say why");
        assert!(dir.path().join("sub").is_dir(), "and it removed nothing");
        let copied = run(dir.path(), "cp sub tree");
        assert_eq!(copied.code, 1, "a directory needs to be asked for");
        assert_eq!(run(dir.path(), "mkdir").code, 1);
    }

    #[test]
    fn a_write_command_and_a_later_cd_are_handed_back() {
        let dir = fixture();
        // The directory the `cd` names may be about to appear, so a path
        // resolved while the line is read would be a guess.
        handed_back(
            dir.path(),
            "mkdir -p later; cd later; pwd",
            &BTreeMap::new(),
        );
        // Without a `cd` the same line is fine.
        assert_eq!(run(dir.path(), "mkdir -p later").code, 0);
        assert!(dir.path().join("later").is_dir());
    }

    #[test]
    fn a_command_with_no_kernel_is_still_handed_back() {
        let dir = fixture();
        handed_back(dir.path(), "tee out.txt", &BTreeMap::new());
        handed_back(dir.path(), "sed -i s/a/b/ notes.txt", &BTreeMap::new());
        handed_back(dir.path(), "xargs rm", &BTreeMap::new());
    }

    // ------------------------------------------------------------- time and stop

    /// A deadline that has already run out is not an answer: nothing has been
    /// done, so the line goes back to the caller's real shell, which runs it on
    /// its own clock and turns a command that outlives that one into a job.
    #[test]
    fn a_spent_deadline_hands_the_line_back() {
        let dir = fixture();
        let empty = BTreeMap::new();
        assert!(
            attempt(dir.path(), "echo hello", &empty, Duration::ZERO, None).is_none(),
            "nothing ran, so nothing is answered for"
        );
    }

    /// `sleep` is a builtin, so the wait happens in this engine and really has to
    /// end near the deadline — by handing the line back, not by waiting out the
    /// five seconds and not by failing a command the caller wanted to keep.
    #[test]
    fn a_wait_that_runs_out_of_time_hands_the_line_back() {
        let dir = fixture();
        let empty = BTreeMap::new();
        let started = Instant::now();
        assert!(
            attempt(
                dir.path(),
                "sleep 5",
                &empty,
                Duration::from_millis(50),
                None
            )
            .is_none(),
            "the deadline is honoured by handing back"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the wait has to end near the deadline"
        );
    }

    #[test]
    fn a_wide_character_is_never_split() {
        let dir = fixture();
        write(&dir, "names.txt", "Nguyễn Văn Ánh\nTrần Thị Bích\n");
        assert_eq!(printed(dir.path(), "head -1 names.txt"), "Nguyễn Văn Ánh\n");
        assert_eq!(
            printed(dir.path(), "cut -d' ' -f1 names.txt"),
            "Nguyễn\nTrần\n"
        );
        assert_eq!(
            printed(dir.path(), "grep Bích names.txt"),
            "Trần Thị Bích\n"
        );
        assert_eq!(
            printed(dir.path(), "tr a-z A-Z < names.txt")
                .lines()
                .count(),
            2
        );
    }

    #[test]
    fn a_windows_path_and_a_relative_operand_both_work() {
        let dir = fixture();
        let absolute = slashify(&dir.path().join("notes.txt"));
        let literal = format!("cat \"{absolute}\"");
        assert_eq!(printed(dir.path(), &literal), "banana\napple\ncherry\n");
        assert_eq!(printed(dir.path(), "cat sub/inside.txt"), "needle\n");
        assert_eq!(
            printed(dir.path(), "cat ./sub/../notes.txt"),
            "banana\napple\ncherry\n"
        );
    }

    #[test]
    fn a_missing_path_is_a_failure_and_never_a_panic() {
        let dir = fixture();
        let outcome = run(dir.path(), "cat absent.txt");
        assert_eq!(outcome.code, 1);
        assert!(
            outcome.stderr.contains("absent.txt"),
            "{:?}",
            outcome.stderr
        );
    }
    #[test]
    fn a_state_change_behind_a_conditional_is_handed_back() {
        let dir = fixture();
        let empty = BTreeMap::new();
        // The plan cannot know whether `cd` runs, and every later path depends
        // on the answer, so the line belongs to the real shell.
        handed_back(dir.path(), "false && cd sub; cat notes.txt", &empty);
        handed_back(dir.path(), "true || export A=1; echo $A", &empty);
        // A change nothing may skip is carried, as it has to be.
        assert_eq!(printed(dir.path(), "cd sub; pwd").lines().count(), 1);
    }

    #[test]
    fn a_redirected_error_joins_what_the_output_opened() {
        let dir = fixture();
        run(dir.path(), "echo hi > both.txt 2>&1");
        assert_eq!(
            fs::read_to_string(dir.path().join("both.txt")).expect("read back"),
            "hi\n",
            "one file, one truncation, both streams in it"
        );
    }

    #[test]
    fn output_that_would_not_fit_is_handed_back_or_reported() {
        let dir = fixture();
        let empty = BTreeMap::new();
        let huge = "seq 1 1200000";
        assert!(
            attempt(dir.path(), huge, &empty, Duration::from_secs(60), None).is_none(),
            "nothing has been written, so the line can go back"
        );
        let reported = attempt(
            dir.path(),
            "echo x > marker.txt; seq 1 1200000",
            &empty,
            Duration::from_secs(60),
            None,
        )
        .expect("handled, because a file has been written");
        let error = reported.expect_err("reported rather than silently cut");
        assert!(
            error.to_string().contains("in-process limit"),
            "answered {error}"
        );
    }

    #[test]
    fn a_window_of_no_lines_is_empty() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "head -n 0 notes.txt"), "");
        assert_eq!(printed(dir.path(), "tail -n 0 notes.txt"), "");
    }

    #[test]
    fn wc_totals_several_files() {
        let dir = fixture();
        let outcome = run(dir.path(), "wc -l notes.txt words.txt");
        assert_eq!(outcome.stdout.lines().count(), 3);
        assert!(
            outcome.stdout.trim_end().ends_with("total"),
            "answered {:?}",
            outcome.stdout
        );
    }

    #[test]
    fn ls_takes_several_operands_with_a_header_each() {
        let dir = fixture();
        assert_eq!(
            printed(dir.path(), "ls notes.txt sub"),
            "notes.txt\n\nsub:\ninside.txt\n"
        );
    }

    #[test]
    fn printf_reads_the_b_conversion_for_its_escapes() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "printf '%b' 'a\\tb'"), "a\tb");
    }

    #[test]
    fn the_iso_precisions_have_the_shapes_they_name() {
        let dir = fixture();
        let utc = env_of(&[("TZ", "UTC0")]);
        let seconds = run_with(dir.path(), "date -u -Iseconds", &utc).stdout;
        assert_eq!(seconds.trim().len(), 20, "answered {seconds:?}");
        assert!(seconds.trim().ends_with('Z'), "answered {seconds:?}");
        let minutes = run_with(dir.path(), "date -u -Iminutes", &utc).stdout;
        assert_eq!(minutes.trim().len(), 17, "answered {minutes:?}");
        let day = run_with(dir.path(), "date -u -I", &utc).stdout;
        assert_eq!(day.trim().len(), 10, "answered {day:?}");
    }
    #[test]
    fn a_count_is_printed_even_when_it_is_nothing() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "grep -c absent notes.txt"), "0\n");
        assert_eq!(printed(dir.path(), "cat notes.txt | grep -c absent"), "0\n");
    }

    #[test]
    fn a_zone_without_a_sign_is_read_as_a_fixed_offset() {
        let dir = fixture();
        let utc = env_of(&[("TZ", "UTC0")]);
        assert_eq!(
            run_with(dir.path(), "date '+%Z %z'", &utc).stdout.trim(),
            "UTC +0000"
        );
    }

    #[test]
    fn sort_can_check_an_order_instead_of_making_one() {
        let dir = fixture();
        let outcome = run(dir.path(), "sort -c notes.txt");
        assert_eq!(outcome.code, 1, "the file is not in order");
        assert!(outcome.stderr.contains("disorder"), "{:?}", outcome.stderr);
        write(&dir, "ordered.txt", "apple\\nbanana\\n");
        assert_eq!(run(dir.path(), "sort -c ordered.txt").code, 0);
    }
    #[test]
    fn a_command_substitution_inside_quotes_is_handed_back() {
        let dir = fixture();
        let empty = BTreeMap::new();
        handed_back(dir.path(), "printf '%s' \"$(pwd)\"", &empty);
        handed_back(dir.path(), "echo \"`pwd`\"", &empty);
        handed_back(dir.path(), "echo $((1 + 1))", &empty);
        handed_back(dir.path(), "echo \"$1\"", &empty);
    }

    #[test]
    fn an_apostrophe_inside_a_word_works() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), r"echo 'it'\''s'"), "it's\n");
        assert_eq!(printed(dir.path(), r#"echo "it's""#), "it's\n");
    }

    #[test]
    fn a_lone_digit_is_an_argument_until_a_descriptor_makes_it_one() {
        let dir = fixture();
        assert_eq!(printed(dir.path(), "echo 2"), "2\n");
        assert_eq!(printed(dir.path(), "echo 2 > f.txt; cat f.txt"), "2\n");
        // Touching the `>` is what names a descriptor, and only `2>&1` is in the
        // subset.
        handed_back(dir.path(), "echo a 2>f.txt", &BTreeMap::new());
    }

    #[test]
    fn a_redirect_target_may_be_quoted_or_expanded() {
        let dir = fixture();
        run(dir.path(), "echo x > 'two words.txt'");
        assert_eq!(
            fs::read_to_string(dir.path().join("two words.txt")).expect("read back"),
            "x\n"
        );
        let table = env_of(&[("TARGET", "expanded.txt")]);
        run_with(dir.path(), "echo y > $TARGET", &table);
        assert_eq!(
            fs::read_to_string(dir.path().join("expanded.txt")).expect("read back"),
            "y\n"
        );
    }
    #[test]
    fn a_number_too_large_for_its_purpose_is_refused_and_never_a_panic() {
        let dir = fixture();
        let empty = BTreeMap::new();
        assert_eq!(run(dir.path(), "sleep 1e30").code, 1);
        assert_eq!(run(dir.path(), "printf '%.999999999999f' 1").code, 0);
        assert_eq!(printed(dir.path(), "seq 1e309"), "");
        handed_back(
            dir.path(),
            "head -n 999999999999999999999 notes.txt",
            &empty,
        );
        handed_back(dir.path(), "nl -w x notes.txt", &empty);
        handed_back(dir.path(), "find . -maxdepth x", &empty);
        let cut = run(dir.path(), "cut -f 1-x notes.txt");
        assert_eq!(cut.code, 1);
        handed_back(dir.path(), "grep '[' notes.txt", &empty);
        handed_back(dir.path(), "printf '%s' $((1/0))", &empty);
        assert_eq!(printed(dir.path(), r"echo -e 'a\'"), "a\\\n");
        assert_eq!(run(dir.path(), "test a b c d e").code, 2);
    }

    #[test]
    fn a_line_of_only_redirections_is_its_own_kind_of_command() {
        let dir = fixture();
        let outcome = run(dir.path(), "> made.txt");
        assert_eq!(outcome.code, 0);
        assert_eq!(
            fs::read_to_string(dir.path().join("made.txt")).expect("read back"),
            ""
        );
    }
}
