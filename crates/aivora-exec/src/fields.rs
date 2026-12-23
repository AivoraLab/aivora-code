//! Field programs: one small `pattern { action }` program run over the records
//! of a text, printing what the action asks for.
//!
//! The language here is a documented subset of the classic record/field
//! language — the one that made `$1, $3`, `NF`, `NR`, `BEGIN` and `END` the
//! ordinary way to pull columns out of a listing. A full implementation is out
//! of scope for this crate: what a caller of `process_fields` needs is "print
//! these fields of the lines that match this", and a construct outside the
//! subset is refused with an error that names it rather than guessed at. That
//! refusal is the contract: nothing here silently does something other than
//! what a reader familiar with the language would expect of the subset.
//!
//! # Records
//!
//! The text is cut into records at `\n`, and trailing carriage returns are
//! dropped, so a CRLF file reads the same as an LF one. A last line with no
//! terminator is a record; empty text is no records at all (an empty file
//! therefore runs `BEGIN` and `END` and nothing else). `NR` counts the records
//! from 1.
//!
//! # Fields
//!
//! With no separator the fields of a record are its runs of white space, and
//! there are no empty fields: `"  a  b "` has two. With a separator character
//! every split counts, empty fields included: `a::b` has three, and a record
//! that is empty has none (`NF` is 0). A separator of a single space means
//! white-space runs, so the two spellings of the default agree.
//!
//! `$0` is the record exactly as it was read, `$1`… `$NF` are its fields, an
//! index past `NF` reads as the empty value, and `NF` / `NR` are what they are
//! in every record language.
//!
//! # The program
//!
//! A program is a list of rules, separated by new lines or `;`. A rule is one
//! of: `BEGIN { … }` (runs once, before the first record), `END { … }` (runs
//! once, after the last), `pattern { … }` (runs on the records the pattern
//! selects), `pattern` (the same, printing the whole record through an implied
//! `print`), and `{ … }` (every record). `#` starts a comment that runs to the
//! end of the line. An empty program is legal and prints nothing.
//!
//! An action holds one or more `print` statements, separated by new lines or
//! `;`. `print` on its own writes the record; `print a, b` writes the
//! comma-separated values separated by a single space. That output separator is
//! always one space — unlike the input separator, it is not something the tools
//! pass in — and values are never trimmed, so `print $1, $2` on a one-field
//! record ends with the separator still on the line.
//!
//! # Expressions
//!
//! Supported, in the usual precedence order:
//!
//! - `$0`, `$n`, `$NF`, `$( … )` — a field by index; a negative, fractional or
//!   non-numeric index reads as `$0`;
//! - `NR`, `NF`, a number (`12`, `-3`, `1.5`, `.5`, `1e3`) and a string
//!   (`"text"`, with `\\ \" \/ \n \t \r \a \b \f \v` escapes);
//! - `/regex/` as a value, meaning "this record matches";
//! - `== != < <= > >=` comparisons, `~ !~` regular-expression matches, `&&`
//!   `||`, `!`, and a leading `-`;
//! - `( … )` for grouping.
//!
//! A comparison is numeric when both sides read as numbers, and textual
//! otherwise; a field counts as a number when it reads as one, and keeps the
//! text it was written with, so `$1 == 7` matches a field `007` and `print $1`
//! prints `007`. A comparison yields `1` or `0`, and so does a `/regex/` value:
//! a number prints as an integer when it is within 1e-12 of one and below 1e15
//! in size, and in its shortest exact form otherwise.
//!
//! # What is refused
//!
//! Each of these fails with an error naming the construct and the line it is
//! on, rather than being accepted and misread:
//!
//! - assignment (`=`, `+=`, `++`) and every variable except `NR` and `NF`;
//! - arithmetic (`+ - * / % ^`) other than a leading `-`;
//! - string concatenation by juxtaposition (`print $1 $2`);
//! - `printf` and every function call (`toupper($1)`);
//! - `if`, `else`, `for`, `while`, `do`, `next`, `nextfile`, `exit`, `delete`,
//!   `getline`, `break`, `continue`, `return`, `function`;
//! - arrays and `in`, ranges of patterns (`p1, p2`), a block inside an action,
//!   and any statement that is not `print`;
//! - redirection (`print > "f"`) and pipes (`print | "cmd"`); a comparison
//!   needs parentheses inside a print list, since `print $1 > 9` would be a
//!   redirection in the language this subset comes from;
//! - a comma inside parentheses (`print ($1, $2)`);
//! - octal and hexadecimal escapes in a string, and an unclosed string,
//!   regular expression, `{` or `(`.
//!
//! # Regular expressions
//!
//! The engine is part of this module because the crate has no
//! regular-expression dependency, and it is deliberately small. Supported:
//! literal characters, `.`, classes `[abc]` `[a-z]` `[^a-z]`, the repetitions
//! `* + ?`, alternation `|`, groups `( … )`, the anchors `^` and `$` (at the
//! ends of a branch, as in POSIX), the escapes `\n \t \r \f \v \a` and the
//! character sets `\d \D \w \W \s \S`, and a backslash before punctuation for
//! the character itself. Matching is unanchored: a pattern matches when it
//! occurs anywhere in the subject.
//!
//! Refused: intervals `{m,n}`, back-references `\1`, word boundaries `\b \B`,
//! the anchors `\A \z \Z`, Unicode classes `\p{…}`, group extensions `(?…)`,
//! named classes `[[:alpha:]]`, a set escape inside a class, `\x`/`\u` and octal
//! escapes, an empty class, and a pattern longer than 512 characters. Matching
//! walks a compiled automaton over the subject once, so no pattern can make it
//! backtrack exponentially.
//!
//! # Where this differs from the reference
//!
//! Deliberate departures, each of them a refusal or a point documented above:
//!
//! - the reference command accepts a much larger language (assignment,
//!   arithmetic, arrays, `printf`, control flow, functions, ranges of patterns).
//!   Here each of those is an error naming the construct, because a tool that
//!   answers a question must not answer a different one;
//! - `print $1 > 9` compares in the reference and is a redirection in the
//!   language being subsetted; this refuses it and asks for parentheses;
//! - a whole number prints as an integer here, as it does there, but a value
//!   that is not exact keeps Rust's shortest round-trip form instead of the
//!   reference's own formatting, which is the more useful answer for a caller
//!   that feeds the output back in;
//! - the reference lets the separator be a multi-character string or a regular
//!   expression; `field_sep` here is one character or white space, and nothing
//!   else;
//! - the reference opens files itself and takes several of them, resetting its
//!   per-file record counter between them; here the caller hands over one text,
//!   so `NR` counts the records of that text and there is no per-file counter.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::atomic::AtomicBool;

use anyhow::{anyhow, Result};

use crate::cancel;

/// How the records of a text are cut into fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Split {
    /// Runs of white space, with no empty fields.
    Runs,
    /// One character, with every split kept, empty fields included.
    Exact(char),
}

/// How deeply an expression may nest before it is refused.
///
/// A program is model-written text, so the parser must not be a way to exhaust
/// the stack with `((((…`.
const MAX_EXPRESSION_DEPTH: usize = 32;

/// Run `program` over the records of `text` and return what it prints.
///
/// `field_sep` is the separator a caller asked for: `None` (or a space) splits
/// on runs of white space, and any other character splits on every occurrence
/// of it. The returned text is exactly what the program printed, with a `\n`
/// after every `print`; it carries no trimming and no budget — the caller
/// decides how much of it to show.
///
/// A program this subset does not cover is an error naming the construct, and
/// so is unreadable text in a string or a regular expression. Nothing here
/// reads a file: the caller reads through the crate's verified reader, which is
/// what refuses a binary sample and reports a missing path.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn process_fields(
    text: &str,
    program: &str,
    field_sep: Option<char>,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    cancel::check(cancel)?;
    let tokens = tokenize(program)?;
    let rules = Parser::new(&tokens).program()?;
    let mut run = Run::new(split_for(field_sep));
    run.execute(&rules, text, cancel)
}

/// The splitting rule `field_sep` asks for.
fn split_for(field_sep: Option<char>) -> Split {
    match field_sep {
        None | Some(' ') => Split::Runs,
        Some(separator) => Split::Exact(separator),
    }
}

/// `line N: message`, the shape of every error this module reports.
fn line_error(line: usize, message: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("line {line}: {message}")
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// What an expression evaluates to.
///
/// The four cases are the four states the language distinguishes, and keeping
/// them apart is what makes comparisons behave: a field written as a number
/// compares as one but still prints as written, and a field that is not there
/// is neither the empty string nor zero until something asks for one of them.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    /// A field past `NF`: empty as text, zero as a number.
    Missing,
    /// A value computed here, or a number literal.
    Number(f64),
    /// Text that is not a number, and a string literal.
    Text(String),
    /// Text read from the input that spells a number: the text and the number.
    Written(String, f64),
}

impl Value {
    /// The value of a piece of input: a written number or text.
    fn from_input(text: &str) -> Self {
        match number_in_full(text) {
            Some(number) => Value::Written(text.to_owned(), number),
            None => Value::Text(text.to_owned()),
        }
    }

    /// The value as a number, reading text the way the language does.
    fn number(&self) -> f64 {
        match self {
            Value::Missing => 0.0,
            Value::Number(number) => *number,
            Value::Written(_, number) => *number,
            Value::Text(text) => number_at_start(text),
        }
    }

    /// The value as text, printing a number the way the language does.
    fn text(&self) -> Cow<'_, str> {
        match self {
            Value::Missing => Cow::Borrowed(""),
            Value::Number(number) => Cow::Owned(print_number(*number)),
            Value::Text(text) | Value::Written(text, _) => Cow::Borrowed(text),
        }
    }

    /// Whether the value compares as a number rather than as text.
    fn compares_as_number(&self) -> bool {
        matches!(self, Value::Number(_) | Value::Written(..))
    }

    /// Whether the value selects a record when used as a pattern.
    fn selects(&self) -> bool {
        match self {
            Value::Missing => false,
            Value::Number(number) | Value::Written(_, number) => *number != 0.0 && !number.is_nan(),
            Value::Text(text) => !text.is_empty(),
        }
    }
}

/// `value` with a negative zero folded into zero, so equal values print alike.
fn plain_zero(value: f64) -> f64 {
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

/// A number as the language prints it.
///
/// A value within a rounding error of a whole number below 1e15 prints without
/// a fractional part, which is what makes `print 3.0` say `3`; anything else
/// keeps Rust's shortest form, which round-trips exactly. The rounding window
/// is the reference's, so whole-number output agrees with it.
fn print_number(value: f64) -> String {
    let value = plain_zero(value);
    if value.is_finite() && (value - value.round()).abs() < 1e-12 && value.abs() < 1e15 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value}")
    }
}

/// The number `text` spells in full, or `None` when it spells something else.
fn number_in_full(text: &str) -> Option<f64> {
    let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
    let (number, taken) = number_span(trimmed)?;
    if taken == trimmed.len() {
        Some(number)
    } else {
        None
    }
}

/// The number `text` begins with, or zero when it begins with none.
fn number_at_start(text: &str) -> f64 {
    number_span(text).map_or(0.0, |(number, _)| number)
}

/// The number at the start of `text`, with the number of bytes it spanned.
///
/// Only ASCII digits, `.`, an exponent and a sign are read, so a value such as
/// `NaN` or `inf`, which Rust's parser would accept, is not a number here.
fn number_span(text: &str) -> Option<(f64, usize)> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    let start = at;
    if at < bytes.len() && (bytes[at] == b'+' || bytes[at] == b'-') {
        at += 1;
    }
    let mut digits = false;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        at += 1;
        digits = true;
    }
    if at < bytes.len() && bytes[at] == b'.' {
        at += 1;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
            digits = true;
        }
    }
    if !digits {
        return None;
    }
    if at < bytes.len() && (bytes[at] == b'e' || bytes[at] == b'E') {
        let mut scan = at + 1;
        if scan < bytes.len() && (bytes[scan] == b'+' || bytes[scan] == b'-') {
            scan += 1;
        }
        let exponent = scan;
        while scan < bytes.len() && bytes[scan].is_ascii_digit() {
            scan += 1;
        }
        if scan > exponent {
            at = scan;
        }
    }
    let number: f64 = text.get(start..at)?.parse().ok()?;
    if number.is_finite() {
        Some((plain_zero(number), at))
    } else {
        None
    }
}

/// How two values order against each other.
///
/// Two numeric values compare as numbers; anything else compares as text. A
/// missing value is the empty text against text and zero against a number, so
/// `$9 == 0` holds on a record with fewer than nine fields and `$9 == ""` holds
/// too.
fn compare(left: &Value, right: &Value) -> Ordering {
    if left.compares_as_number() && right.compares_as_number() {
        return plain_zero(left.number()).total_cmp(&plain_zero(right.number()));
    }
    match (left, right) {
        (Value::Missing, Value::Missing) => Ordering::Equal,
        (Value::Missing, other) if other.compares_as_number() => {
            plain_zero(0.0).total_cmp(&plain_zero(other.number()))
        }
        (other, Value::Missing) if other.compares_as_number() => {
            plain_zero(other.number()).total_cmp(&plain_zero(0.0))
        }
        (Value::Missing, other) => "".cmp(other.text().as_ref()),
        (other, Value::Missing) => other.text().as_ref().cmp(""),
        _ => left.text().cmp(&right.text()),
    }
}

// ---------------------------------------------------------------------------
// The program
// ---------------------------------------------------------------------------

/// One rule: when it runs and what it prints.
#[derive(Debug)]
struct Rule {
    /// The records the rule selects.
    pattern: Pattern,
    /// Its statements: one entry per `print`, holding that print's arguments.
    action: Action,
}

/// The statements of one block, one entry per `print`.
type Action = Vec<Vec<Expr>>;

/// When a rule runs.
#[derive(Debug)]
enum Pattern {
    /// `BEGIN`: before the first record.
    Start,
    /// `END`: after the last record.
    Finish,
    /// `{ … }`: every record.
    Every,
    /// A pattern: the records its expression selects.
    Test(Expr),
}

/// A comparison operator, and how it reads an ordering.
#[derive(Clone, Copy, Debug)]
enum CompareOp {
    /// `==`
    Equal,
    /// `!=`
    Unequal,
    /// `<`
    Less,
    /// `<=`
    LessEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterEqual,
}

impl CompareOp {
    /// Whether `ordering` satisfies this operator.
    fn holds(self, ordering: Ordering) -> bool {
        match self {
            CompareOp::Equal => ordering.is_eq(),
            CompareOp::Unequal => !ordering.is_eq(),
            CompareOp::Less => ordering.is_lt(),
            CompareOp::LessEqual => !ordering.is_gt(),
            CompareOp::Greater => ordering.is_gt(),
            CompareOp::GreaterEqual => !ordering.is_lt(),
        }
    }
}

/// What `~` and `!~` search for.
#[derive(Debug)]
enum Needle {
    /// A `/regex/` written in the program, compiled once.
    Written(matcher::Matcher),
    /// An expression whose text is a pattern, compiled when it is used.
    Computed(Box<Expr>),
}

/// An expression, and what it computes.
#[derive(Debug)]
enum Expr {
    /// `$0`, `$3`, `$NF`, `$( … )`.
    Field(Box<Expr>),
    /// `NR`.
    RecordNumber,
    /// `NF`.
    FieldCount,
    /// A literal written in the program.
    Constant(Value),
    /// A `/regex/` used as a value: whether the record matches it.
    RecordMatches(matcher::Matcher),
    /// `left op right`.
    Compare {
        /// The operator.
        op: CompareOp,
        /// Its left side.
        left: Box<Expr>,
        /// Its right side.
        right: Box<Expr>,
    },
    /// `subject ~ needle` or `subject !~ needle`.
    MatchOf {
        /// Whether the match is inverted (`!~`).
        negated: bool,
        /// The text searched.
        subject: Box<Expr>,
        /// What it is searched for.
        needle: Needle,
    },
    /// `left && right` or `left || right`.
    Logic {
        /// Whether this is `&&` rather than `||`.
        both: bool,
        /// The left side, always evaluated.
        left: Box<Expr>,
        /// The right side, evaluated when the left side does not settle it.
        right: Box<Expr>,
    },
    /// `!value`.
    Not(Box<Expr>),
    /// `-value`.
    Negated(Box<Expr>),
}

// ---------------------------------------------------------------------------
// Running a program
// ---------------------------------------------------------------------------

/// The records of a text, cut as the module documentation describes.
struct Records<'a> {
    /// The text not yet cut.
    rest: &'a str,
    /// Whether the last record has been handed out.
    spent: bool,
}

impl<'a> Records<'a> {
    /// The records of `text`.
    fn new(text: &'a str) -> Self {
        Records {
            rest: text,
            spent: false,
        }
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.spent {
            return None;
        }
        match self.rest.find('\n') {
            Some(end) => {
                let record = &self.rest[..end];
                self.rest = &self.rest[end + 1..];
                Some(record.trim_end_matches('\r'))
            }
            None => {
                self.spent = true;
                if self.rest.is_empty() {
                    None
                } else {
                    Some(self.rest.trim_end_matches('\r'))
                }
            }
        }
    }
}

/// The state one program runs against.
struct Run {
    /// How a record is cut into fields.
    split: Split,
    /// `$0`.
    record: String,
    /// `$1` … `$NF`.
    fields: Vec<String>,
    /// `NR`.
    records: usize,
    /// Everything printed so far.
    printed: String,
}

impl Run {
    /// A run with nothing read yet.
    fn new(split: Split) -> Self {
        Run {
            split,
            record: String::new(),
            fields: Vec::new(),
            records: 0,
            printed: String::new(),
        }
    }

    /// Run `rules` over `text` and return what they printed.
    fn execute(
        &mut self,
        rules: &[Rule],
        text: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<String> {
        let mut openings = Vec::new();
        let mut on_record = Vec::new();
        let mut closings = Vec::new();
        for rule in rules {
            match rule.pattern {
                Pattern::Start => openings.push(rule),
                Pattern::Finish => closings.push(rule),
                _ => on_record.push(rule),
            }
        }
        for rule in openings {
            self.action(&rule.action)?;
        }
        // An `END`-only program reads the records as well, because `NR` and
        // `NF` are what it prints.
        if !on_record.is_empty() || !closings.is_empty() {
            for record in Records::new(text) {
                // One poll per record: a program over a million records spends
                // its time here, and one load beside one record is nothing.
                cancel::check(cancel)?;
                self.start_record(record);
                for rule in &on_record {
                    if self.selects(&rule.pattern)? {
                        self.action(&rule.action)?;
                    }
                }
            }
        }
        for rule in closings {
            self.action(&rule.action)?;
        }
        Ok(std::mem::take(&mut self.printed))
    }

    /// Take the next record: cut it into fields and count it.
    fn start_record(&mut self, record: &str) {
        self.records += 1;
        self.record.clear();
        self.record.push_str(record);
        self.fields.clear();
        match self.split {
            Split::Runs => self
                .fields
                .extend(record.split_whitespace().map(str::to_owned)),
            Split::Exact(separator) => {
                if !record.is_empty() {
                    self.fields
                        .extend(record.split(separator).map(str::to_owned));
                }
            }
        }
    }

    /// Whether `pattern` selects the current record.
    fn selects(&self, pattern: &Pattern) -> Result<bool> {
        match pattern {
            Pattern::Start | Pattern::Finish => Ok(false),
            Pattern::Every => Ok(true),
            Pattern::Test(expr) => Ok(self.value(expr)?.selects()),
        }
    }

    /// Run the statements of one action.
    fn action(&mut self, action: &Action) -> Result<()> {
        for arguments in action {
            if arguments.is_empty() {
                self.printed.push_str(&self.record);
                self.printed.push('\n');
                continue;
            }
            let mut line = String::new();
            for (position, argument) in arguments.iter().enumerate() {
                if position > 0 {
                    line.push(' ');
                }
                line.push_str(&self.value(argument)?.text());
            }
            self.printed.push_str(&line);
            self.printed.push('\n');
        }
        Ok(())
    }

    /// The value of the field at `slot`, where 0 is the whole record.
    fn field(&self, slot: usize) -> Value {
        if slot == 0 {
            return Value::from_input(&self.record);
        }
        match self.fields.get(slot - 1) {
            Some(text) => Value::from_input(text),
            None => Value::Missing,
        }
    }

    /// Compute `expr` against the current record.
    fn value(&self, expr: &Expr) -> Result<Value> {
        Ok(match expr {
            Expr::Field(index) => {
                let wanted = self.value(index)?.number();
                let slot = if wanted.is_finite() && wanted > 0.0 {
                    wanted as usize
                } else {
                    0
                };
                self.field(slot)
            }
            Expr::RecordNumber => Value::Number(self.records as f64),
            Expr::FieldCount => Value::Number(self.fields.len() as f64),
            Expr::Constant(value) => value.clone(),
            Expr::RecordMatches(pattern) => {
                Value::Number(if pattern.find(&self.record) { 1.0 } else { 0.0 })
            }
            Expr::Compare { op, left, right } => {
                let ordering = compare(&self.value(left)?, &self.value(right)?);
                Value::Number(if op.holds(ordering) { 1.0 } else { 0.0 })
            }
            Expr::MatchOf {
                negated,
                subject,
                needle,
            } => {
                let subject = self.value(subject)?.text().into_owned();
                let found = match needle {
                    Needle::Written(pattern) => pattern.find(&subject),
                    Needle::Computed(expr) => {
                        let source = self.value(expr)?.text().into_owned();
                        let pattern = matcher::compile(&source).map_err(|e| {
                            anyhow!("the pattern \"{source}\" is not supported: {e}")
                        })?;
                        pattern.find(&subject)
                    }
                };
                Value::Number(if found != *negated { 1.0 } else { 0.0 })
            }
            Expr::Logic { both, left, right } => {
                let decided = self.value(left)?.selects();
                if decided != *both {
                    Value::Number(if decided { 1.0 } else { 0.0 })
                } else {
                    Value::Number(if self.value(right)?.selects() {
                        1.0
                    } else {
                        0.0
                    })
                }
            }
            Expr::Not(inner) => Value::Number(if self.value(inner)?.selects() {
                0.0
            } else {
                1.0
            }),
            Expr::Negated(inner) => Value::Number(-self.value(inner)?.number()),
        })
    }
}

// ---------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------

/// An operator this subset reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// `==`
    Equal,
    /// `!=`
    Unequal,
    /// `<`
    Less,
    /// `<=`
    LessEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterEqual,
    /// `~`
    Contains,
    /// `!~`
    Excludes,
    /// `&&`
    Both,
    /// `||`
    Either,
    /// `!`
    Negate,
    /// `-`
    Minus,
}

impl Op {
    /// The operator as it is written.
    fn spelling(self) -> &'static str {
        match self {
            Op::Equal => "==",
            Op::Unequal => "!=",
            Op::Less => "<",
            Op::LessEqual => "<=",
            Op::Greater => ">",
            Op::GreaterEqual => ">=",
            Op::Contains => "~",
            Op::Excludes => "!~",
            Op::Both => "&&",
            Op::Either => "||",
            Op::Negate => "!",
            Op::Minus => "-",
        }
    }
}

/// One token of a program.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// The end of a line, which separates rules and statements.
    Newline,
    /// `{`
    Open,
    /// `}`
    Close,
    /// `;`
    Semi,
    /// `,`
    Comma,
    /// `(`
    Left,
    /// `)`
    Right,
    /// `$`
    Dollar,
    /// A number literal.
    Number(f64),
    /// A string literal, escapes resolved.
    Text(String),
    /// A `/regex/`, its source kept for compiling.
    Regex(String),
    /// A name: `NR`, `NF`, `print`, `BEGIN` and so on.
    Name(String),
    /// An operator.
    Op(Op),
}

impl Tok {
    /// The token as an error message names it.
    fn describe(&self) -> String {
        match self {
            Tok::Newline => "the end of the line".to_owned(),
            Tok::Open => "`{`".to_owned(),
            Tok::Close => "`}`".to_owned(),
            Tok::Semi => "`;`".to_owned(),
            Tok::Comma => "`,`".to_owned(),
            Tok::Left => "`(`".to_owned(),
            Tok::Right => "`)`".to_owned(),
            Tok::Dollar => "`$`".to_owned(),
            Tok::Number(number) => format!("the number {number}"),
            Tok::Text(text) => format!("the string \"{text}\""),
            Tok::Regex(source) => format!("the pattern /{source}/"),
            Tok::Name(name) => format!("`{name}`"),
            Tok::Op(op) => format!("`{}`", op.spelling()),
        }
    }
}

/// A token with the line it was written on.
#[derive(Clone, Debug, PartialEq)]
struct Token {
    /// What it is.
    kind: Tok,
    /// Which line of the program it is on, from 1.
    line: usize,
}

/// Cut `source` into tokens.
fn tokenize(source: &str) -> Result<Vec<Token>> {
    let source: Vec<char> = source.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut at = 0;
    let mut line = 1;
    // Whether a value has just been read, which decides whether `/` divides or
    // opens a pattern.
    let mut after_value = false;
    while at < source.len() {
        let character = source[at];
        match character {
            '\n' => {
                tokens.push(Token {
                    kind: Tok::Newline,
                    line,
                });
                line += 1;
                at += 1;
                after_value = false;
            }
            c if c.is_whitespace() => at += 1,
            '#' => {
                while at < source.len() && source[at] != '\n' {
                    at += 1;
                }
            }
            '{' => {
                tokens.push(Token {
                    kind: Tok::Open,
                    line,
                });
                at += 1;
                after_value = false;
            }
            '}' => {
                tokens.push(Token {
                    kind: Tok::Close,
                    line,
                });
                at += 1;
                // A pattern may follow a block, so `/` opens a pattern here.
                after_value = false;
            }
            ';' => {
                tokens.push(Token {
                    kind: Tok::Semi,
                    line,
                });
                at += 1;
                after_value = false;
            }
            ',' => {
                tokens.push(Token {
                    kind: Tok::Comma,
                    line,
                });
                at += 1;
                after_value = false;
            }
            '(' => {
                tokens.push(Token {
                    kind: Tok::Left,
                    line,
                });
                at += 1;
                after_value = false;
            }
            ')' => {
                tokens.push(Token {
                    kind: Tok::Right,
                    line,
                });
                at += 1;
                after_value = true;
            }
            '$' => {
                tokens.push(Token {
                    kind: Tok::Dollar,
                    line,
                });
                at += 1;
                after_value = false;
            }
            '"' => {
                let (text, next) = read_string(&source, at + 1, line)?;
                tokens.push(Token {
                    kind: Tok::Text(text),
                    line,
                });
                at = next;
                after_value = true;
            }
            '/' if !after_value => {
                let (pattern, next) = read_regex(&source, at + 1, line)?;
                tokens.push(Token {
                    kind: Tok::Regex(pattern),
                    line,
                });
                at = next;
                after_value = true;
            }
            '/' => return Err(line_error(line, "division is not supported")),
            c if c.is_ascii_digit()
                || (c == '.' && source.get(at + 1).is_some_and(|next| next.is_ascii_digit())) =>
            {
                let (number, next) = read_number(&source, at, line)?;
                tokens.push(Token {
                    kind: Tok::Number(number),
                    line,
                });
                at = next;
                after_value = true;
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut next = at;
                while next < source.len()
                    && (source[next].is_ascii_alphanumeric() || source[next] == '_')
                {
                    next += 1;
                }
                let name: String = source[at..next].iter().collect();
                // `print /re/` holds a pattern, while `NR / 2` would be a
                // division: a word that takes a value as its argument is one of
                // these, and every other word is a value.
                after_value = !matches!(
                    name.as_str(),
                    "print" | "printf" | "else" | "return" | "do" | "in"
                );
                tokens.push(Token {
                    kind: Tok::Name(name),
                    line,
                });
                at = next;
            }
            _ => {
                let (kind, next) = read_operator(&source, at, line)?;
                tokens.push(Token { kind, line });
                at = next;
                after_value = false;
            }
        }
    }
    Ok(tokens)
}

/// Read the string literal whose body starts at `start`, resolving escapes.
fn read_string(source: &[char], start: usize, line: usize) -> Result<(String, usize)> {
    let mut text = String::new();
    let mut scan = start;
    loop {
        let Some(&character) = source.get(scan) else {
            return Err(line_error(line, "the string has no closing `\"`"));
        };
        scan += 1;
        match character {
            '"' => return Ok((text, scan)),
            '\\' => {
                let Some(&escape) = source.get(scan) else {
                    return Err(line_error(line, "the string has no closing `\"`"));
                };
                scan += 1;
                match escape {
                    '\\' => text.push('\\'),
                    '"' => text.push('"'),
                    '/' => text.push('/'),
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    'r' => text.push('\r'),
                    'a' => text.push('\u{7}'),
                    'b' => text.push('\u{8}'),
                    'f' => text.push('\u{c}'),
                    'v' => text.push('\u{b}'),
                    'x' | 'u' | 'U' => {
                        return Err(line_error(
                            line,
                            format!(
                                "the escape `\\{escape}` is not supported in a string; write the character itself"
                            ),
                        ))
                    }
                    '0'..='7' => {
                        return Err(line_error(
                            line,
                            format!(
                                "the octal escape `\\{escape}` is not supported in a string; write the character itself"
                            ),
                        ))
                    }
                    other => text.push(other),
                }
            }
            other => text.push(other),
        }
    }
}

/// Read the regular expression whose source starts at `start`.
///
/// A `/` inside a class does not close the pattern, so `/[/]/` is the pattern
/// that matches one slash.
fn read_regex(source: &[char], start: usize, line: usize) -> Result<(String, usize)> {
    let mut pattern = String::new();
    let mut scan = start;
    let mut in_class = false;
    loop {
        let Some(&character) = source.get(scan) else {
            return Err(line_error(line, "the pattern has no closing `/`"));
        };
        scan += 1;
        match character {
            '\\' => {
                pattern.push('\\');
                let Some(&next) = source.get(scan) else {
                    return Err(line_error(line, "the pattern has no closing `/`"));
                };
                pattern.push(next);
                scan += 1;
            }
            '/' if !in_class => return Ok((pattern, scan)),
            '[' if !in_class => {
                in_class = true;
                pattern.push(character);
            }
            ']' if in_class => {
                in_class = false;
                pattern.push(character);
            }
            other => pattern.push(other),
        }
    }
}

/// Read the number literal starting at `start`.
fn read_number(source: &[char], start: usize, line: usize) -> Result<(f64, usize)> {
    let mut scan = start;
    let opens_with_point = source.get(scan) == Some(&'.');
    if opens_with_point {
        scan += 1;
    }
    while scan < source.len() && source[scan].is_ascii_digit() {
        scan += 1;
    }
    if !opens_with_point && source.get(scan) == Some(&'.') {
        scan += 1;
        while scan < source.len() && source[scan].is_ascii_digit() {
            scan += 1;
        }
    }
    if matches!(source.get(scan), Some('e' | 'E')) {
        scan += 1;
        if matches!(source.get(scan), Some('+' | '-')) {
            scan += 1;
        }
        let exponent = scan;
        while scan < source.len() && source[scan].is_ascii_digit() {
            scan += 1;
        }
        if scan == exponent {
            let written: String = source[start..scan].iter().collect();
            return Err(line_error(
                line,
                format!("the number literal `{written}` has no exponent digits"),
            ));
        }
    }
    let written: String = source[start..scan].iter().collect();
    let number: f64 = written
        .parse()
        .map_err(|_| line_error(line, format!("`{written}` is not a number")))?;
    Ok((number, scan))
}

/// Read the operator starting at `start`.
///
/// Everything the wider language spells and this subset does not is refused
/// here, by name, so that the message is about the operator the program used.
fn read_operator(source: &[char], start: usize, line: usize) -> Result<(Tok, usize)> {
    let character = source[start];
    let next = source.get(start + 1).copied();
    let pair = match (character, next) {
        ('=', Some('=')) => Some(Tok::Op(Op::Equal)),
        ('!', Some('=')) => Some(Tok::Op(Op::Unequal)),
        ('!', Some('~')) => Some(Tok::Op(Op::Excludes)),
        ('<', Some('=')) => Some(Tok::Op(Op::LessEqual)),
        ('>', Some('=')) => Some(Tok::Op(Op::GreaterEqual)),
        ('&', Some('&')) => Some(Tok::Op(Op::Both)),
        ('|', Some('|')) => Some(Tok::Op(Op::Either)),
        _ => None,
    };
    if let Some(kind) = pair {
        return Ok((kind, start + 2));
    }
    let refused = match (character, next) {
        ('+', Some('+')) => Some("`++` is not supported"),
        ('-', Some('-')) => Some("`--` is not supported"),
        ('+', Some('=')) => Some("`+=` is not supported"),
        ('-', Some('=')) => Some("`-=` is not supported"),
        ('*', Some('=')) => Some("`*=` is not supported"),
        ('/', Some('=')) => Some("`/=` is not supported"),
        ('%', Some('=')) => Some("`%=` is not supported"),
        ('^', Some('=')) => Some("`^=` is not supported"),
        ('>', Some('>')) => Some("`>>` is not supported"),
        ('<', Some('<')) => Some("`<<` is not supported"),
        ('&', Some(_)) => Some("`&` is not supported; `&&` is the only conjunction"),
        ('|', Some(_)) => Some("`|` is not supported; `||` is the only pipe-shaped operator"),
        _ => None,
    };
    if let Some(message) = refused {
        return Err(line_error(line, message));
    }
    match character {
        '<' => Ok((Tok::Op(Op::Less), start + 1)),
        '>' => Ok((Tok::Op(Op::Greater), start + 1)),
        '~' => Ok((Tok::Op(Op::Contains), start + 1)),
        '!' => Ok((Tok::Op(Op::Negate), start + 1)),
        '-' => Ok((Tok::Op(Op::Minus), start + 1)),
        '=' => Err(line_error(
            line,
            "assignment is not supported; only `NR` and `NF` are read",
        )),
        '+' | '*' | '%' | '^' => Err(line_error(
            line,
            format!("arithmetic is not supported; only a leading `-` is (found `{character}`)"),
        )),
        _ => Err(line_error(
            line,
            format!("the operator `{character}` is not supported"),
        )),
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// A reader over the tokens of one program.
struct Parser<'a> {
    /// The program's tokens.
    tokens: &'a [Token],
    /// Where the reader is.
    at: usize,
    /// How deeply expressions are nested at this point.
    nesting: usize,
}

impl<'a> Parser<'a> {
    /// A reader at the start of `tokens`.
    fn new(tokens: &'a [Token]) -> Self {
        Parser {
            tokens,
            at: 0,
            nesting: 0,
        }
    }

    /// The line of the token the reader is at.
    fn line(&self) -> usize {
        match self.tokens.get(self.at) {
            Some(token) => token.line,
            None => self.tokens.last().map_or(1, |token| token.line),
        }
    }

    /// `line N: message` for the token the reader is at.
    fn refuse(&self, message: impl std::fmt::Display) -> anyhow::Error {
        line_error(self.line(), message)
    }

    /// The token the reader is at, if any.
    fn kind(&self) -> Option<&'a Tok> {
        self.tokens.get(self.at).map(|token| &token.kind)
    }

    /// What the reader is at, as a message names it.
    fn found(&self) -> String {
        match self.kind() {
            Some(kind) => kind.describe(),
            None => "the end of the program".to_owned(),
        }
    }

    /// Step over one token.
    fn bump(&mut self) {
        self.at += 1;
    }

    /// Whether every token has been read.
    fn spent(&self) -> bool {
        self.at >= self.tokens.len()
    }

    /// Step over new lines and `;`, which separate rules and statements.
    fn skip_separators(&mut self) {
        while matches!(self.kind(), Some(Tok::Newline) | Some(Tok::Semi)) {
            self.bump();
        }
    }

    /// The whole program: a list of rules.
    fn program(&mut self) -> Result<Vec<Rule>> {
        let mut rules = Vec::new();
        loop {
            self.skip_separators();
            if self.spent() {
                break;
            }
            let pattern = self.pattern()?;
            let action = self.action()?;
            rules.push(Rule { pattern, action });
        }
        Ok(rules)
    }

    /// The pattern of one rule.
    fn pattern(&mut self) -> Result<Pattern> {
        match self.kind() {
            Some(Tok::Close) => Err(self.refuse("`}` closes nothing")),
            Some(Tok::Name(name)) if name == "BEGIN" => {
                self.bump();
                self.expect_open("BEGIN")?;
                Ok(Pattern::Start)
            }
            Some(Tok::Name(name)) if name == "END" => {
                self.bump();
                self.expect_open("END")?;
                Ok(Pattern::Finish)
            }
            Some(Tok::Open) => Ok(Pattern::Every),
            _ => {
                let expr = self.expression(true)?;
                if matches!(self.kind(), Some(Tok::Comma)) {
                    return Err(self.refuse("a range of patterns (`start, stop`) is not supported"));
                }
                Ok(Pattern::Test(expr))
            }
        }
    }

    /// Check that a block follows `keyword`, and leave `{` for the action.
    fn expect_open(&mut self, keyword: &str) -> Result<()> {
        while matches!(self.kind(), Some(Tok::Newline)) {
            self.bump();
        }
        if matches!(self.kind(), Some(Tok::Open)) {
            return Ok(());
        }
        Err(self.refuse(format!(
            "{keyword} needs an action block `{{ … }}`, found {}",
            self.found()
        )))
    }

    /// The action of one rule: its statements, or an implied `print`.
    fn action(&mut self) -> Result<Action> {
        if !matches!(self.kind(), Some(Tok::Open)) {
            // A pattern with no block prints the record.
            return Ok(vec![Vec::new()]);
        }
        self.bump();
        let statements = self.statements()?;
        self.expect_close()?;
        Ok(statements)
    }

    /// The statements up to the closing `}` of the block the reader is in.
    fn statements(&mut self) -> Result<Action> {
        let mut statements = Vec::new();
        loop {
            self.skip_separators();
            match self.kind() {
                None => return Err(self.refuse("the program ends inside an action")),
                Some(Tok::Close) => break,
                Some(Tok::Open) => {
                    return Err(self.refuse("a block inside an action is not supported"));
                }
                Some(Tok::Name(name)) => {
                    if name != "print" {
                        let name = name.clone();
                        let message = if name == "printf" {
                            "`printf` is not supported; `print` takes a comma list and separates with one space"
                                .to_owned()
                        } else {
                            format!(
                                "the statement `{name}` is not supported; an action holds only `print`"
                            )
                        };
                        return Err(self.refuse(message));
                    }
                    self.bump();
                    statements.push(self.print_arguments()?);
                }
                Some(other) => {
                    let other = other.describe();
                    return Err(self.refuse(format!(
                        "an action holds only `print` statements, found {other}"
                    )));
                }
            }
        }
        Ok(statements)
    }

    /// The arguments of one `print`, or none for the whole record.
    fn print_arguments(&mut self) -> Result<Vec<Expr>> {
        let mut arguments = Vec::new();
        if matches!(
            self.kind(),
            None | Some(Tok::Newline) | Some(Tok::Semi) | Some(Tok::Close)
        ) {
            return Ok(arguments);
        }
        loop {
            arguments.push(self.expression(false)?);
            match self.kind() {
                Some(Tok::Comma) => self.bump(),
                None | Some(Tok::Newline) | Some(Tok::Semi) | Some(Tok::Close) => break,
                Some(Tok::Op(Op::Greater)) => {
                    return Err(self.refuse(
                        "redirecting a print is not supported; a comparison belongs in parentheses",
                    ));
                }
                Some(Tok::Op(Op::Minus)) => {
                    return Err(self.refuse(
                        "arithmetic is not supported between print arguments; only a leading `-` is",
                    ));
                }
                Some(other) => {
                    let other = other.describe();
                    return Err(self.refuse(format!(
                        "expected `,` between print arguments, found {other}"
                    )));
                }
            }
        }
        Ok(arguments)
    }

    /// Check the closing `}` of a block.
    fn expect_close(&mut self) -> Result<()> {
        match self.kind() {
            Some(Tok::Close) => {
                self.bump();
                Ok(())
            }
            None => Err(self.refuse("`}` is missing at the end of the program")),
            Some(_) => {
                let found = self.found();
                Err(self.refuse(format!("expected `}}`, found {found}")))
            }
        }
    }

    /// An expression, guarding the nesting depth.
    fn expression(&mut self, allow_greater: bool) -> Result<Expr> {
        if self.nesting >= MAX_EXPRESSION_DEPTH {
            return Err(self.refuse(format!(
                "expressions nest deeper than {MAX_EXPRESSION_DEPTH}"
            )));
        }
        self.nesting += 1;
        let outcome = self.either_side(allow_greater);
        self.nesting -= 1;
        outcome
    }

    /// A chain of `||`.
    fn either_side(&mut self, allow_greater: bool) -> Result<Expr> {
        let mut left = self.both_side(allow_greater)?;
        while matches!(self.kind(), Some(Tok::Op(Op::Either))) {
            self.bump();
            let right = self.both_side(allow_greater)?;
            left = Expr::Logic {
                both: false,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// A chain of `&&`.
    fn both_side(&mut self, allow_greater: bool) -> Result<Expr> {
        let mut left = self.comparison(allow_greater)?;
        while matches!(self.kind(), Some(Tok::Op(Op::Both))) {
            self.bump();
            let right = self.comparison(allow_greater)?;
            left = Expr::Logic {
                both: true,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// One comparison or match, at most.
    fn comparison(&mut self, allow_greater: bool) -> Result<Expr> {
        let left = self.unary(allow_greater)?;
        let operator = match self.kind() {
            Some(Tok::Op(Op::Equal)) => Some(CompareOp::Equal),
            Some(Tok::Op(Op::Unequal)) => Some(CompareOp::Unequal),
            Some(Tok::Op(Op::Less)) => Some(CompareOp::Less),
            Some(Tok::Op(Op::LessEqual)) => Some(CompareOp::LessEqual),
            // `>` is left unread for a print argument to refuse, because in this
            // language a `>` after `print` begins a redirection.
            Some(Tok::Op(Op::Greater)) if allow_greater => Some(CompareOp::Greater),
            Some(Tok::Op(Op::GreaterEqual)) => Some(CompareOp::GreaterEqual),
            Some(Tok::Op(Op::Contains)) | Some(Tok::Op(Op::Excludes)) => {
                let negated = matches!(self.kind(), Some(Tok::Op(Op::Excludes)));
                self.bump();
                let needle = match self.kind() {
                    Some(Tok::Regex(source)) => {
                        let source = source.clone();
                        self.bump();
                        Needle::Written(matcher::compile(&source).map_err(|e| {
                            self.refuse(format!("the pattern /{source}/ is not supported: {e}"))
                        })?)
                    }
                    _ => Needle::Computed(Box::new(self.unary(allow_greater)?)),
                };
                return Ok(Expr::MatchOf {
                    negated,
                    subject: Box::new(left),
                    needle,
                });
            }
            _ => None,
        };
        let Some(operator) = operator else {
            return Ok(left);
        };
        self.bump();
        let right = self.unary(allow_greater)?;
        if matches!(
            self.kind(),
            Some(Tok::Op(
                Op::Equal
                    | Op::Unequal
                    | Op::Less
                    | Op::LessEqual
                    | Op::Greater
                    | Op::GreaterEqual
                    | Op::Contains
                    | Op::Excludes
            ))
        ) {
            return Err(self.refuse(
                "comparisons do not chain; put the one that goes with the other in parentheses",
            ));
        }
        Ok(Expr::Compare {
            op: operator,
            left: Box::new(left),
            right: Box::new(right),
        })
    }

    /// A value with any leading `!` or `-` applied.
    fn unary(&mut self, allow_greater: bool) -> Result<Expr> {
        if self.nesting >= MAX_EXPRESSION_DEPTH {
            return Err(self.refuse(format!(
                "expressions nest deeper than {MAX_EXPRESSION_DEPTH}"
            )));
        }
        self.nesting += 1;
        let outcome = self.unary_operand(allow_greater);
        self.nesting -= 1;
        outcome
    }

    /// A leading `!` or `-`, or a bare value.
    fn unary_operand(&mut self, allow_greater: bool) -> Result<Expr> {
        match self.kind() {
            Some(Tok::Op(Op::Negate)) => {
                self.bump();
                Ok(Expr::Not(Box::new(self.unary(allow_greater)?)))
            }
            Some(Tok::Op(Op::Minus)) => {
                self.bump();
                Ok(Expr::Negated(Box::new(self.unary(allow_greater)?)))
            }
            _ => self.primary(),
        }
    }

    /// One value: a literal, a field, `NR`, `NF` or a parenthesised expression.
    ///
    /// A field index cannot begin a redirection, so `>` is not special here and
    /// no flag is carried: only a print argument list cares about it.
    fn primary(&mut self) -> Result<Expr> {
        let Some(kind) = self.kind() else {
            return Err(self.refuse("an expression ends where a value belongs"));
        };
        match kind {
            Tok::Number(number) => {
                let number = *number;
                self.bump();
                Ok(Expr::Constant(Value::Number(number)))
            }
            Tok::Text(text) => {
                let text = text.clone();
                self.bump();
                Ok(Expr::Constant(Value::Text(text)))
            }
            Tok::Regex(source) => {
                let source = source.clone();
                self.bump();
                Ok(Expr::RecordMatches(matcher::compile(&source).map_err(
                    |e| self.refuse(format!("the pattern /{source}/ is not supported: {e}")),
                )?))
            }
            Tok::Dollar => {
                self.bump();
                Ok(Expr::Field(Box::new(self.primary()?)))
            }
            Tok::Left => {
                self.bump();
                let inner = self.expression(true)?;
                match self.kind() {
                    Some(Tok::Comma) => Err(self
                        .refuse("a comma inside parentheses is not supported; write `print a, b`")),
                    Some(Tok::Right) => {
                        self.bump();
                        Ok(inner)
                    }
                    _ => {
                        let found = self.found();
                        Err(self.refuse(format!("`)` is missing, found {found}")))
                    }
                }
            }
            Tok::Name(name) => {
                let name = name.clone();
                self.bump();
                match name.as_str() {
                    "NR" => Ok(Expr::RecordNumber),
                    "NF" => Ok(Expr::FieldCount),
                    other => {
                        if matches!(self.kind(), Some(Tok::Left)) {
                            return Err(
                                self.refuse(format!("the function `{other}` is not supported"))
                            );
                        }
                        Err(self.refuse(format!(
                            "the variable `{other}` is not supported; only `NR` and `NF` can be read"
                        )))
                    }
                }
            }
            other => {
                let other = other.describe();
                Err(self.refuse(format!("expected a value, found {other}")))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Regular expressions
// ---------------------------------------------------------------------------

mod matcher {
    //! The small regular-expression engine behind a `/pattern/`.
    //!
    //! A pattern is read into a tree, then compiled into the automaton that
    //! [`Matcher::find`] walks. Walking a set of states rather than backtracking
    //! over the tree is what keeps a pattern such as `(a*)*b` from taking
    //! exponential time on a long record: every position of the subject is
    //! visited once, holding the set of states reachable there.
    //!
    //! Which syntax is read and which is refused is stated in the module
    //! documentation of `fields`.

    use anyhow::{bail, Result};

    /// The longest pattern source a program may carry.
    const MAX_SOURCE: usize = 512;
    /// The deepest group nesting a pattern may carry.
    const MAX_NESTING: usize = 32;
    /// The largest compiled program, as a guard rather than a user-facing cap.
    const MAX_STATES: usize = 4096;

    /// A compiled pattern.
    #[derive(Debug)]
    pub struct Matcher {
        /// Where the automaton is entered.
        entry: usize,
        /// Its instructions.
        states: Vec<State>,
    }

    impl Matcher {
        /// Whether the pattern occurs anywhere in `text`.
        pub fn find(&self, text: &str) -> bool {
            let input: Vec<char> = text.chars().collect();
            let length = input.len();
            let mut seen = vec![false; self.states.len()];
            let mut current: Vec<usize> = Vec::new();
            self.spawn(&mut current, &mut seen, self.entry, 0, length);
            let mut position = 0;
            loop {
                if current
                    .iter()
                    .any(|&state| matches!(self.states.get(state), Some(State::Matched)))
                {
                    return true;
                }
                let Some(&character) = input.get(position) else {
                    return false;
                };
                let mut next: Vec<usize> = Vec::new();
                seen.fill(false);
                for &state in &current {
                    let onward = match self.states.get(state) {
                        Some(State::Take { what, next }) if *what == character => Some(*next),
                        Some(State::Any { next }) => Some(*next),
                        Some(State::Set {
                            negated,
                            ranges,
                            next,
                        }) => {
                            let inside = ranges
                                .iter()
                                .any(|&(low, high)| low <= character && character <= high);
                            if inside == *negated {
                                None
                            } else {
                                Some(*next)
                            }
                        }
                        _ => None,
                    };
                    if let Some(onward) = onward {
                        self.spawn(&mut next, &mut seen, onward, position + 1, length);
                    }
                }
                // Unanchored: a match may begin at any character.
                self.spawn(&mut next, &mut seen, self.entry, position + 1, length);
                current = next;
                position += 1;
            }
        }

        /// Add `state` and everything reachable from it without consuming a
        /// character to `thread`, standing at `position` of `length`.
        fn spawn(
            &self,
            thread: &mut Vec<usize>,
            seen: &mut [bool],
            state: usize,
            position: usize,
            length: usize,
        ) {
            if seen.get(state).copied().unwrap_or(true) {
                return;
            }
            seen[state] = true;
            match self.states.get(state) {
                Some(State::Step { then }) => self.spawn(thread, seen, *then, position, length),
                Some(State::Split { left, right }) => {
                    self.spawn(thread, seen, *left, position, length);
                    self.spawn(thread, seen, *right, position, length);
                }
                Some(State::AtStart { next }) => {
                    if position == 0 {
                        self.spawn(thread, seen, *next, position, length);
                    }
                }
                Some(State::AtEnd { next }) => {
                    if position == length {
                        self.spawn(thread, seen, *next, position, length);
                    }
                }
                Some(
                    State::Take { .. } | State::Any { .. } | State::Set { .. } | State::Matched,
                ) => thread.push(state),
                None => {}
            }
        }
    }

    /// One instruction of a compiled pattern.
    #[derive(Debug)]
    enum State {
        /// Consume one character equal to `what`, then continue at `next`.
        Take { what: char, next: usize },
        /// Consume any one character, then continue at `next`.
        Any { next: usize },
        /// Consume one character of the set, then continue at `next`.
        Set {
            negated: bool,
            ranges: Vec<(char, char)>,
            next: usize,
        },
        /// Continue at `then` without consuming.
        Step { then: usize },
        /// Continue at both without consuming.
        Split { left: usize, right: usize },
        /// Continue only at the start of the subject.
        AtStart { next: usize },
        /// Continue only at the end of the subject.
        AtEnd { next: usize },
        /// The pattern has matched.
        Matched,
    }

    /// A successor of an instruction a piece leaves open.
    ///
    /// Only two are ever open: the successor of a one-way instruction, and the
    /// exit of a split that holds the loop of a repetition. The other successor
    /// of a split is always an instruction that already exists.
    #[derive(Clone, Copy, Debug)]
    enum Port {
        /// The successor of a one-way instruction.
        Next,
        /// The successor a repetition continues from.
        Forward,
    }

    /// A successor not yet known.
    #[derive(Clone, Copy, Debug)]
    struct Open {
        /// The instruction that holds it.
        state: usize,
        /// Which of its successors it is.
        port: Port,
    }

    /// A built piece of automaton: where it starts and what is still open.
    struct Piece {
        /// Its first instruction.
        start: usize,
        /// The successors a later piece fills in.
        opens: Vec<Open>,
    }

    /// A pattern as written.
    #[derive(Debug)]
    enum Node {
        /// Nothing: an empty branch or an empty pattern.
        Nothing,
        /// One character.
        Take(char),
        /// Any character.
        Any,
        /// One character of a set.
        Set {
            negated: bool,
            ranges: Vec<(char, char)>,
        },
        /// The start of the subject.
        AtStart,
        /// The end of the subject.
        AtEnd,
        /// One after another.
        Series(Vec<Node>),
        /// One or another.
        Either(Vec<Node>),
        /// Zero or more.
        Star(Box<Node>),
        /// One or more.
        Plus(Box<Node>),
        /// Zero or one.
        Maybe(Box<Node>),
    }

    /// Compile `source` into an automaton.
    pub fn compile(source: &str) -> Result<Matcher> {
        let chars: Vec<char> = source.chars().collect();
        if chars.len() > MAX_SOURCE {
            bail!("the pattern is longer than {MAX_SOURCE} characters");
        }
        let node = Reader {
            chars,
            at: 0,
            nesting: 0,
        }
        .whole()?;
        let mut builder = Builder { states: Vec::new() };
        let piece = builder.build(&node);
        let matched = builder.push(State::Matched);
        for open in piece.opens {
            builder.link(open, matched);
        }
        if builder.states.len() > MAX_STATES {
            bail!("the pattern compiles to more instructions than this engine takes");
        }
        Ok(Matcher {
            entry: piece.start,
            states: builder.states,
        })
    }

    /// Turns a pattern tree into instructions.
    struct Builder {
        /// The instructions built so far.
        states: Vec<State>,
    }

    impl Builder {
        /// Append one instruction and answer with its index.
        fn push(&mut self, state: State) -> usize {
            self.states.push(state);
            self.states.len() - 1
        }

        /// Point the successor `open` names at `target`.
        fn link(&mut self, open: Open, target: usize) {
            let Some(state) = self.states.get_mut(open.state) else {
                return;
            };
            match (state, open.port) {
                (State::Take { next, .. }, Port::Next)
                | (State::Any { next }, Port::Next)
                | (State::Set { next, .. }, Port::Next)
                | (State::Step { then: next }, Port::Next)
                | (State::AtStart { next }, Port::Next)
                | (State::AtEnd { next }, Port::Next) => *next = target,
                (State::Split { right, .. }, Port::Forward) => *right = target,
                _ => {}
            }
        }

        /// Build `node`, leaving its exits open for whoever follows it.
        fn build(&mut self, node: &Node) -> Piece {
            match node {
                Node::Nothing => self.one_way(State::Step { then: usize::MAX }),
                Node::Take(what) => self.one_way(State::Take {
                    what: *what,
                    next: usize::MAX,
                }),
                Node::Any => self.one_way(State::Any { next: usize::MAX }),
                Node::Set { negated, ranges } => self.one_way(State::Set {
                    negated: *negated,
                    ranges: ranges.clone(),
                    next: usize::MAX,
                }),
                Node::AtStart => self.one_way(State::AtStart { next: usize::MAX }),
                Node::AtEnd => self.one_way(State::AtEnd { next: usize::MAX }),
                Node::Series(parts) => {
                    let mut pieces = parts.iter();
                    let Some(first) = pieces.next() else {
                        return self.one_way(State::Step { then: usize::MAX });
                    };
                    let mut piece = self.build(first);
                    for part in pieces {
                        let next = self.build(part);
                        for open in std::mem::take(&mut piece.opens) {
                            self.link(open, next.start);
                        }
                        piece.opens = next.opens;
                    }
                    piece
                }
                Node::Either(branches) => {
                    let mut pieces = branches.iter();
                    let Some(first) = pieces.next() else {
                        return self.one_way(State::Step { then: usize::MAX });
                    };
                    let mut piece = self.build(first);
                    for branch in pieces {
                        let other = self.build(branch);
                        let state = self.push(State::Split {
                            left: piece.start,
                            right: other.start,
                        });
                        piece.opens.extend(other.opens);
                        piece.start = state;
                    }
                    piece
                }
                Node::Star(inner) => {
                    let body = self.build(inner);
                    let state = self.push(State::Split {
                        left: body.start,
                        right: usize::MAX,
                    });
                    for open in body.opens {
                        self.link(open, state);
                    }
                    Piece {
                        start: state,
                        opens: vec![Open {
                            state,
                            port: Port::Forward,
                        }],
                    }
                }
                Node::Plus(inner) => {
                    let body = self.build(inner);
                    let state = self.push(State::Split {
                        left: body.start,
                        right: usize::MAX,
                    });
                    for open in body.opens {
                        self.link(open, state);
                    }
                    Piece {
                        start: body.start,
                        opens: vec![Open {
                            state,
                            port: Port::Forward,
                        }],
                    }
                }
                Node::Maybe(inner) => {
                    let body = self.build(inner);
                    let state = self.push(State::Split {
                        left: body.start,
                        right: usize::MAX,
                    });
                    let mut opens = body.opens;
                    opens.push(Open {
                        state,
                        port: Port::Forward,
                    });
                    Piece {
                        start: state,
                        opens,
                    }
                }
            }
        }

        /// An instruction with one successor, still open.
        fn one_way(&mut self, state: State) -> Piece {
            let start = self.push(state);
            Piece {
                start,
                opens: vec![Open {
                    state: start,
                    port: Port::Next,
                }],
            }
        }
    }

    /// A reader over the characters of a pattern.
    struct Reader {
        /// The pattern.
        chars: Vec<char>,
        /// Where the reader is.
        at: usize,
        /// How deeply groups are nested at this point.
        nesting: usize,
    }

    impl Reader {
        /// The character the reader is at.
        fn peek(&self) -> Option<char> {
            self.chars.get(self.at).copied()
        }

        /// The character `offset` places after the reader.
        fn peek_past(&self, offset: usize) -> Option<char> {
            self.chars.get(self.at + offset).copied()
        }

        /// Step over one character and answer with it.
        fn advance(&mut self) -> Option<char> {
            let character = self.peek();
            if character.is_some() {
                self.at += 1;
            }
            character
        }

        /// The whole pattern.
        fn whole(mut self) -> Result<Node> {
            let node = self.branches()?;
            if self.at < self.chars.len() {
                let message = if self.peek() == Some(']') {
                    "`]` closes nothing"
                } else if self.peek() == Some(')') {
                    "`)` closes nothing"
                } else {
                    "the pattern has a character left over"
                };
                bail!("{message}");
            }
            Ok(node)
        }

        /// Branches separated by `|`.
        fn branches(&mut self) -> Result<Node> {
            let mut parts = vec![self.series()?];
            while self.peek() == Some('|') {
                self.advance();
                parts.push(self.series()?);
            }
            if parts.len() == 1 {
                Ok(parts.remove(0))
            } else {
                Ok(Node::Either(parts))
            }
        }

        /// One branch: pieces one after another.
        fn series(&mut self) -> Result<Node> {
            let mut items: Vec<Node> = Vec::new();
            while let Some(character) = self.peek() {
                if character == ')' || character == '|' {
                    break;
                }
                let first = items.is_empty();
                items.push(self.piece(first)?);
            }
            match items.len() {
                0 => Ok(Node::Nothing),
                1 => Ok(items.remove(0)),
                _ => Ok(Node::Series(items)),
            }
        }

        /// One piece with its repetitions applied.
        fn piece(&mut self, first: bool) -> Result<Node> {
            let mut node = self.atom(first)?;
            loop {
                match self.peek() {
                    Some('*') => {
                        self.advance();
                        node = Node::Star(Box::new(node));
                    }
                    Some('+') => {
                        self.advance();
                        node = Node::Plus(Box::new(node));
                    }
                    Some('?') => {
                        self.advance();
                        node = Node::Maybe(Box::new(node));
                    }
                    _ => break,
                }
                if matches!(self.peek(), Some('*' | '+' | '?')) {
                    bail!("a repetition cannot be repeated; group it first");
                }
            }
            Ok(node)
        }

        /// One atom: a character, a set, a group or an anchor.
        fn atom(&mut self, first: bool) -> Result<Node> {
            let Some(character) = self.advance() else {
                bail!("the pattern ends where a character belongs");
            };
            Ok(match character {
                '(' => {
                    if self.peek() == Some('?') {
                        bail!("the group extension `(?…)` is not supported");
                    }
                    self.nesting += 1;
                    if self.nesting > MAX_NESTING {
                        bail!("groups nest deeper than {MAX_NESTING}");
                    }
                    let inner = self.branches()?;
                    self.nesting -= 1;
                    if self.advance() != Some(')') {
                        bail!("`(` has no matching `)`");
                    }
                    inner
                }
                '.' => Node::Any,
                '[' => self.set()?,
                '^' if first => Node::AtStart,
                '$' if matches!(self.peek(), None | Some(')' | '|')) => Node::AtEnd,
                '\\' => self.escaped()?,
                '{' => bail!("an interval `{{…}}` is not supported; use `*`, `+` or `?`"),
                '*' | '+' | '?' => bail!("the repetition `{character}` has nothing to repeat"),
                other => Node::Take(other),
            })
        }

        /// An escape outside a class.
        fn escaped(&mut self) -> Result<Node> {
            let Some(character) = self.advance() else {
                bail!("the pattern ends with `\\`");
            };
            Ok(match character {
                'n' => Node::Take('\n'),
                't' => Node::Take('\t'),
                'r' => Node::Take('\r'),
                'f' => Node::Take('\u{c}'),
                'v' => Node::Take('\u{b}'),
                'a' => Node::Take('\u{7}'),
                'd' => digits(false),
                'D' => digits(true),
                'w' => words(false),
                'W' => words(true),
                's' => spaces(false),
                'S' => spaces(true),
                '1'..='9' => bail!("the back-reference `\\{character}` is not supported"),
                'b' | 'B' => bail!("the word boundary `\\{character}` is not supported"),
                'A' | 'z' | 'Z' | 'G' => bail!("the anchor `\\{character}` is not supported"),
                'p' | 'P' => bail!("the Unicode class `\\{character}{{…}}` is not supported"),
                'x' | 'u' | 'U' => {
                    bail!("the escape `\\{character}` is not supported; write the character itself")
                }
                '0' => bail!("the octal escape `\\0` is not supported; write the character itself"),
                other => Node::Take(other),
            })
        }

        /// A class: `[abc]`, `[a-z]`, `[^a-z]`.
        fn set(&mut self) -> Result<Node> {
            let negated = if self.peek() == Some('^') {
                self.advance();
                true
            } else {
                false
            };
            let mut ranges: Vec<(char, char)> = Vec::new();
            loop {
                let Some(character) = self.advance() else {
                    bail!("`[` has no matching `]`");
                };
                if character == ']' {
                    if ranges.is_empty() {
                        bail!("an empty class is not supported; write the `]` as `\\]`");
                    }
                    break;
                }
                let low = if character == '\\' {
                    self.class_escape()?
                } else {
                    character
                };
                if low == '[' && self.peek() == Some(':') {
                    bail!("the named class `[[:…:]]` is not supported");
                }
                let makes_range =
                    self.peek() == Some('-') && !matches!(self.peek_past(1), None | Some(']'));
                if makes_range {
                    self.advance();
                    let Some(character) = self.advance() else {
                        bail!("the class ends with `-`");
                    };
                    let high = if character == '\\' {
                        self.class_escape()?
                    } else {
                        character
                    };
                    if high < low {
                        bail!("the class range `{low}-{high}` runs backwards");
                    }
                    ranges.push((low, high));
                } else {
                    ranges.push((low, low));
                }
            }
            Ok(Node::Set { negated, ranges })
        }

        /// An escape inside a class: one character, and never a set.
        fn class_escape(&mut self) -> Result<char> {
            let Some(character) = self.advance() else {
                bail!("the pattern ends with `\\`");
            };
            Ok(match character {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'f' => '\u{c}',
                'v' => '\u{b}',
                'a' => '\u{7}',
                'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                    bail!("the set `\\{character}` cannot be used inside a class")
                }
                other => other,
            })
        }
    }

    /// The set `\d`, or its complement.
    fn digits(negated: bool) -> Node {
        Node::Set {
            negated,
            ranges: vec![('0', '9')],
        }
    }

    /// The set `\w`, or its complement.
    fn words(negated: bool) -> Node {
        Node::Set {
            negated,
            ranges: vec![('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')],
        }
    }

    /// The set `\s`, or its complement.
    fn spaces(negated: bool) -> Node {
        Node::Set {
            negated,
            ranges: vec![('\t', '\r'), (' ', ' '), ('\u{b}', '\u{c}')],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    /// An empty directory that goes away with the test.
    fn scratch() -> TempDir {
        tempfile::tempdir().expect("a temporary directory")
    }

    /// Write `body` to `name` inside `dir` and answer with its path.
    fn fixture(dir: &TempDir, name: &str, body: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, body).expect("the fixture is written");
        path
    }

    /// A file's text, read the way the tools read it.
    ///
    /// This module never opens a file: the verified reader is where a missing
    /// path and a binary sample are decided, so the tests go through it.
    fn text_of(path: &Path) -> Result<String> {
        Ok(crate::text::read_text(path)?.text)
    }

    // ---- records and fields -------------------------------------------

    #[test]
    fn a_column_of_each_record_is_printed() {
        let dir = scratch();
        let path = fixture(
            &dir,
            "fields.txt",
            b"alpha beta gamma\ndelta epsilon\n\nzeta\n",
        );
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print $2 }", None, None).unwrap(),
            "beta\nepsilon\n\n\n"
        );
        assert_eq!(
            process_fields(&text, "{ print }", None, None).unwrap(),
            text,
            "a bare print reproduces the records"
        );
    }

    #[test]
    fn the_record_count_and_the_field_count_are_read() {
        let dir = scratch();
        let path = fixture(
            &dir,
            "fields.txt",
            b"alpha beta gamma\ndelta epsilon\n\nzeta\n",
        );
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print NR, NF, $NF }", None, None).unwrap(),
            "1 3 gamma\n2 2 epsilon\n3 0 \n4 1 zeta\n"
        );
    }

    #[test]
    fn a_separator_keeps_empty_fields() {
        let text = "a:b:c\nx::y\n:lead\n\nlast:\n";
        assert_eq!(
            process_fields(text, "{ print NF, $1, $NF }", Some(':'), None).unwrap(),
            "3 a c\n3 x y\n2  lead\n0  \n2 last \n"
        );
    }

    #[test]
    fn a_tab_separator_splits_tab_separated_records() {
        let text = "name\tage\tcity\nAn\t30\tHue\n";
        assert_eq!(
            process_fields(text, "{ print $2 }", Some('\t'), None).unwrap(),
            "age\n30\n"
        );
        assert_eq!(
            process_fields(text, "{ print $2 }", None, None).unwrap(),
            "age\n30\n",
            "a tab is white space, so the default splits there too"
        );
    }

    #[test]
    fn a_separator_does_not_become_the_output_separator() {
        assert_eq!(
            process_fields("a:b\n", "{ print $1, $2 }", Some(':'), None).unwrap(),
            "a b\n"
        );
    }

    #[test]
    fn an_index_past_the_last_field_reads_as_nothing() {
        let text = "one two\n";
        assert!(
            process_fields(text, "{ print \"[\" $9 }", None, None).is_err(),
            "juxtaposition is refused, so a field has to be asked for on its own"
        );
        assert_eq!(
            process_fields(text, "{ print $9 }", None, None).unwrap(),
            "\n"
        );
        assert_eq!(
            process_fields(text, "{ print $9 == 0, $9 == \"\" }", None, None).unwrap(),
            "1 1\n",
            "a missing field is zero against a number and empty against text"
        );
        assert_eq!(
            process_fields(text, "{ print $(NF), $(2) }", None, None).unwrap(),
            "two two\n"
        );
    }

    // ---- patterns -----------------------------------------------------

    #[test]
    fn a_pattern_selects_records() {
        let text = "alpha beta gamma\ndelta epsilon\n\nzeta\n";
        assert_eq!(
            process_fields(text, "NR==2", None, None).unwrap(),
            "delta epsilon\n"
        );
        assert_eq!(
            process_fields(text, "NR>2 { print $1 }", None, None).unwrap(),
            "\nzeta\n"
        );
        assert_eq!(
            process_fields(text, "$1==\"delta\" { print $2 }", None, None).unwrap(),
            "epsilon\n"
        );
        assert_eq!(
            process_fields(text, "/epsi/ { print NR }", None, None).unwrap(),
            "2\n"
        );
        assert_eq!(
            process_fields(text, "{ }", None, None).unwrap(),
            "",
            "an empty action prints nothing"
        );
        assert_eq!(
            process_fields(text, "NR<=1 || NR>=4 { print \"n\", NR }", None, None).unwrap(),
            "n 1\nn 4\n"
        );
        assert_eq!(
            process_fields(text, "NF==0 && NR==3 { print \"blank\" }", None, None).unwrap(),
            "blank\n"
        );
    }

    #[test]
    fn numbers_compare_as_numbers_and_words_as_words() {
        let text = "007\n 10 \n1e3\n-0.5\n+7\n.5\n";
        assert_eq!(
            process_fields(text, "$1 == 7 { print $1 }", None, None).unwrap(),
            "007\n+7\n",
            "a field that reads as a number compares as one"
        );
        assert_eq!(
            process_fields(text, "$1 > 9 { print $1 }", None, None).unwrap(),
            "10\n1e3\n"
        );
        assert_eq!(
            process_fields(text, "$1 == \"007\" { print NR }", None, None).unwrap(),
            "1\n",
            "text stays text against a string"
        );
        assert_eq!(
            process_fields(text, "{ print 1.5, 2, 0.1, -3 }", None, None).unwrap(),
            "1.5 2 0.1 -3\n".repeat(6)
        );
    }

    #[test]
    fn a_comparison_prints_as_one_or_zero() {
        assert_eq!(
            process_fields("a b\n", "{ print ($1 == \"a\"), !$3 }", None, None).unwrap(),
            "1 1\n"
        );
    }

    // ---- blocks -------------------------------------------------------

    #[test]
    fn begin_and_end_run_once() {
        let text = "10\n20\n3\n";
        assert_eq!(
            process_fields(
                text,
                "BEGIN { print \"b\" } { print $1 } END { print \"e\", NR, NF }",
                None,
                None
            )
            .unwrap(),
            "b\n10\n20\n3\ne 3 1\n"
        );
        assert_eq!(
            process_fields(text, "BEGIN { print NR, NF }", None, None).unwrap(),
            "0 0\n",
            "nothing has been read yet"
        );
        assert_eq!(
            process_fields(text, "END { print NR }", None, None).unwrap(),
            "3\n"
        );
    }

    #[test]
    fn several_rules_and_statements_run_in_order() {
        let text = "a b\nc d\n";
        assert_eq!(
            process_fields(text, "{ print $1 } NR==2 { print $2 }", None, None).unwrap(),
            "a\nc\nd\n"
        );
        assert_eq!(
            process_fields(text, "{ print $1; print $2 }", None, None).unwrap(),
            "a\nb\nc\nd\n"
        );
        assert_eq!(
            process_fields(
                text,
                "BEGIN {\n  print \"one\"\n  print \"two\"\n}\n",
                None,
                None
            )
            .unwrap(),
            "one\ntwo\n"
        );
    }

    #[test]
    fn a_comment_and_a_blank_line_are_skipped() {
        assert_eq!(
            process_fields("a b\n", "# the second column\n\n{ print $2 }\n", None, None).unwrap(),
            "b\n"
        );
    }

    // ---- text shapes --------------------------------------------------

    #[test]
    fn an_empty_text_prints_nothing_but_still_runs_end() {
        let dir = scratch();
        let path = fixture(&dir, "empty.txt", b"");
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print $1 }", None, None).unwrap(),
            ""
        );
        assert_eq!(
            process_fields(&text, "END { print NR, NF }", None, None).unwrap(),
            "0 0\n"
        );
        assert_eq!(
            process_fields(&text, "{ print }", None, None).unwrap(),
            "",
            "no records means no print"
        );
    }

    #[test]
    fn carriage_returns_do_not_reach_a_field() {
        let dir = scratch();
        let path = fixture(&dir, "crlf.txt", b"one\r\ntwo three\r\n\r\n");
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print $1 }", None, None).unwrap(),
            "one\ntwo\n\n"
        );
        assert_eq!(
            process_fields(&text, "{ print $0 }", None, None).unwrap(),
            "one\ntwo three\n\n"
        );
    }

    #[test]
    fn vietnamese_text_survives_a_column_and_a_pattern() {
        let dir = scratch();
        let body = "Tôi đang làm việc ở đây\nDòng thứ hai có dấu\n";
        let path = fixture(&dir, "vi.txt", body.as_bytes());
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print $2 }", None, None).unwrap(),
            "đang\nthứ\n"
        );
        assert_eq!(
            process_fields(&text, "/việc/ { print NR }", None, None).unwrap(),
            "1\n"
        );
        assert_eq!(
            process_fields(&text, "{ print $0 }", None, None).unwrap(),
            body
        );
    }

    #[test]
    fn a_multi_byte_separator_is_one_character() {
        assert_eq!(
            process_fields("việc\n", "{ print NF, $1, $2 }", Some('ệ'), None).unwrap(),
            "2 vi c\n",
            "the split lands between the characters around ệ"
        );
        assert_eq!(
            process_fields("Tôi đang làm việc ở đây\n", "{ print $2 }", Some('ệ'), None).unwrap(),
            "c ở đây\n"
        );
    }

    #[test]
    fn a_missing_file_is_reported_by_the_reader() {
        let dir = scratch();
        let path = dir.path().join("gone.txt");
        let error = text_of(&path).unwrap_err().to_string();
        assert!(
            error.starts_with(&format!("cannot read {}: ", path.display())),
            "the caller prefixes its tool name: {error}"
        );
    }

    #[test]
    fn a_binary_file_is_refused_before_a_program_sees_it() {
        let dir = scratch();
        let path = fixture(&dir, "binary.bin", &[b'a', b'b', 0x00, 0xff, b'\n']);
        let error = text_of(&path).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("{} looks like a binary file (5 bytes)", path.display())
        );
    }

    #[test]
    fn a_very_long_record_is_split_without_losing_a_field() {
        let dir = scratch();
        let mut body = String::new();
        for field in 0..12_000 {
            if field > 0 {
                body.push(' ');
            }
            body.push_str("value");
            body.push_str(&field.to_string());
        }
        body.push('\n');
        let path = fixture(&dir, "long.txt", body.as_bytes());
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print NF, $NF }", None, None).unwrap(),
            "12000 value11999\n"
        );
        assert_eq!(
            process_fields(&text, "{ print $12000 }", None, None).unwrap(),
            "value11999\n"
        );
        assert_eq!(
            process_fields(&text, "{ print $0 }", None, None).unwrap(),
            body,
            "a long record is handed back whole"
        );
    }

    #[test]
    fn a_record_with_no_terminator_is_still_a_record() {
        let dir = scratch();
        let path = fixture(&dir, "bare.txt", b"one two");
        let text = text_of(&path).unwrap();
        assert_eq!(
            process_fields(&text, "{ print NR, $2 } END { print NR }", None, None).unwrap(),
            "1 two\n1\n"
        );
    }

    #[test]
    fn a_lone_newline_is_one_empty_record() {
        assert_eq!(
            process_fields("\n", "{ print NR, NF }", None, None).unwrap(),
            "1 0\n"
        );
        assert_eq!(process_fields("", "{ print NR }", None, None).unwrap(), "");
    }

    // ---- regular expressions ------------------------------------------

    #[test]
    fn the_pattern_subset_matches_what_it_says() {
        let text = "alpha\nbeta\ngamma delta\n42 items\n";
        let cases = [
            ("/^beta/ { print NR }", "2\n"),
            ("/delta$/ { print NR }", "3\n"),
            ("/^(al|be)ta/ { print NR }", "2\n"),
            ("/a.*a/ { print NR }", "1\n3\n"),
            ("/[gm]amma/ { print NR }", "3\n"),
            ("/[^a-z0-9 ]/ { print NR }", ""),
            ("/\\d+/ { print NR }", "4\n"),
            ("/\\sitems/ { print NR }", "4\n"),
            ("$1 ~ /^a/ { print NR }", "1\n"),
            ("$1 !~ /^a/ { print NR }", "2\n3\n4\n"),
            ("$2 ~ \"el\" { print NR }", "3\n"),
            ("{ print /a/ }", "1\n1\n1\n0\n"),
            ("/al.*a$/ { print NR }", "1\n"),
            ("/A|4/ { print NR }", "4\n"),
            ("/^$/ { print \"empty\" }", ""),
            ("{ print NF }", "1\n1\n2\n2\n"),
        ];
        for (program, expected) in cases {
            assert_eq!(
                process_fields(text, program, None, None).unwrap(),
                expected,
                "program {program}"
            );
        }
    }

    #[test]
    fn a_pattern_outside_the_engine_is_refused() {
        for program in [
            "/a{2,3}/ { print }",
            "/\\1/ { print }",
            "/\\bword/ { print }",
            "/[[:alpha:]]/ { print }",
            "/(?i)a/ { print }",
            "/[a-/ { print }",
            "/[]/ { print }",
            "/\\p{L}/ { print }",
            "/a**/ { print }",
            "/[z-a]/ { print }",
            "/a/z { print }",
        ] {
            let error = process_fields("a\n", program, None, None)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("not supported")
                    || error.contains("closes nothing")
                    || error.contains("no matching")
                    || error.contains("runs backwards")
                    || error.contains("cannot be repeated")
                    || error.contains("closing"),
                "program {program} gave: {error}"
            );
        }
    }

    // ---- refusals -----------------------------------------------------

    #[test]
    fn a_program_outside_the_subset_is_refused_by_name() {
        let cases = [
            ("{ printf \"%s\\n\", $1 }", "printf"),
            ("{ print NR = 1 }", "assignment"),
            ("{ i++ }", "`++`"),
            ("{ print $1 + $2 }", "arithmetic"),
            ("{ print $1, $2 } { print $1 \"x\" }", "expected `,`"),
            ("{ print toupper($1) }", "function"),
            ("{ if ($1) print $1 }", "if"),
            ("{ while (1) print }", "while"),
            ("{ next }", "next"),
            ("{ count = 1 }", "assignment"),
            ("{ print $1 > \"out.txt\" }", "redirecting"),
            ("{ print ($1, $2) }", "comma inside parentheses"),
            ("NR==1,NR==2 { print }", "range of patterns"),
            ("{ { print } }", "block inside an action"),
            ("{ print $1", "ends inside an action"),
            ("END print", "action block"),
            ("{ print \"unclosed }", "closing"),
            ("{ print /unclosed }", "closing"),
            ("{ print $* }", "arithmetic"),
            ("{ print 1/2 }", "division"),
            ("{ print \"\\x41\" }", "\\x"),
            ("{ print NR == 1 == 2 }", "chain"),
            ("}", "closes nothing"),
            ("{ print 1 2 }", "expected `,`"),
            ("{ print - }", "expected a value"),
            ("{ print 1e }", "exponent"),
        ];
        for (program, needle) in cases {
            let error = process_fields("a b\n", program, None, None)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(needle),
                "program {program} should mention {needle}, gave: {error}"
            );
        }
        assert_eq!(
            process_fields("a b\n", "{ print ($1 == 1) }", None, None).unwrap(),
            "0\n",
            "a comparison in parentheses is read, not refused"
        );
    }

    #[test]
    fn an_empty_program_is_legal_and_prints_nothing() {
        for program in ["", "   ", "\n\n", "# only a comment\n"] {
            assert_eq!(
                process_fields("a b\nc d\n", program, None, None).unwrap(),
                "",
                "program {program:?}"
            );
        }
    }

    #[test]
    fn deeply_nested_expressions_are_refused_rather_than_overflowing() {
        let program = format!("{{ print {}1{} }}", "(".repeat(200), ")".repeat(200));
        let error = process_fields("a\n", &program, None, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("nest deeper"), "gave: {error}");
    }

    // ---- the turn's cancel flag -----------------------------------------

    use std::sync::atomic::Ordering as AtomicOrdering;
    use std::sync::Arc;
    use std::thread;

    /// A flag that is already set: the operation is asked to stop before it starts.
    fn stopped_flag() -> AtomicBool {
        AtomicBool::new(true)
    }

    /// A flag another thread sets a moment from now.
    /// A flag another thread sets, joined before the operation starts.
    ///
    /// The join is the point: the test proves that a write from another thread
    /// is seen, rather than racing the work. A host fast enough to finish
    /// before the setter ran would otherwise decide the result by timing, which
    /// is exactly how this test failed on the Windows runner.
    fn flag_set_elsewhere() -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let setter = {
            let flag = Arc::clone(&flag);
            thread::spawn(move || flag.store(true, AtomicOrdering::Relaxed))
        };
        setter.join().expect("the setter");
        flag
    }

    #[test]
    fn a_stopped_field_program_answers_cancelled() {
        let flag = stopped_flag();
        assert_eq!(
            process_fields("alpha beta\n", "{print $2}", None, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
        // Even a program that prints only on the way out is stopped first.
        assert_eq!(
            process_fields("alpha beta\n", "END {print NR}", None, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_field_program_stops_when_the_flag_is_set_from_another_thread() {
        // Records are what a program costs, so the flag has to be noticed between
        // them: a fifth of a million is long enough to outlast the setter.
        let text = "alpha beta gamma\n".repeat(200_000);
        let flag = flag_set_elsewhere();
        let error = process_fields(&text, "{print $2}", None, Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }
}
