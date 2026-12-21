//! JSON queries: one filter expression over one JSON document, printed the way
//! a jq-style filter prints it.
//!
//! [`query_json`] takes the path of a JSON file and a filter, and answers with
//! the text the filter produces: pretty-printed JSON, one result per formatted
//! block. A filter that is outside the subset below is refused — it never
//! quietly returns the document unchanged.
//!
//! # Why a path and not the text
//!
//! The document is read through [`crate::text::read_text`], which is this
//! crate's one read-and-decode pair (verified cache, byte-to-text rules, the
//! binary sample). A JSON file therefore arrives here decoded exactly as the
//! line readers decode it, and the "looks like a binary file" verdict lives in
//! one place instead of being re-derived per module. Errors name the file:
//! `{path}: {error}` for a read failure, `{path}: JSON parse error: ... at line
//! {l} column {c}` for a document that is not JSON, and `{path} looks like a
//! binary file ({n} bytes)` for a payload that is not text at all.
//!
//! The filter is compiled *before* the file is opened. A caller that mistypes
//! both the filter and the path hears about the filter first, which is the
//! order that lets a caller fix the interesting mistake first.
//!
//! # The supported subset
//!
//! Paths over the current value:
//!
//! - `.` — the value itself.
//! - `.name` — a field of an object (`[A-Za-z_][A-Za-z0-9_]*`). On `null` it
//!   yields `null`; on any other non-object it is an error.
//! - `."a b"` and `.["a b"]` — a field whose name is not an identifier.
//! - `.[0]`, `.[-1]` — an array element; a negative index counts from the end,
//!   an index outside the array yields `null`.
//! - `.[1:3]`, `.[:2]`, `.[2:]`, `.[-2:]` — a slice of an array, or of a string
//!   measured in characters. Bounds are clamped; an empty range yields an empty
//!   result of the same kind.
//! - `.[]` — every element of an array, or every value of an object in document
//!   order.
//!
//! Chaining and combining:
//!
//! - `a | b` — feed every result of `a` to `b`. Any length of pipe works.
//! - `a, b` — both results, `a`'s first.
//! - `.a == 3`, `.a != 3`, `<`, `<=`, `>`, `>=` — one comparison of two paths,
//!   yielding `true` or `false`. A comparison is not chainable.
//! - `[ ... ]` — gather every result of the inner filter into one array.
//!   `[]` is the empty array.
//! - `( ... )` — grouping.
//! - Literals `null`, `true`, `false`, numbers and `"strings"`, usable as a
//!   filter of their own or on the right of a comparison.
//!
//! Functions, each applied to the value flowing into it:
//!
//! - `keys` — an object's field names, sorted; an array's indices.
//! - `length` — characters of a string, elements of an array, fields of an
//!   object, `0` for `null`, a number unchanged.
//! - `type` — `"null"`, `"boolean"`, `"number"`, `"string"`, `"array"`,
//!   `"object"`.
//! - `values` — the value itself, except that `null` produces nothing.
//! - `tostring` — a string unchanged, anything else as one line of JSON.
//! - `tonumber` — a number unchanged; a string trimmed and read as a number.
//! - `sort`, `unique` — an array ordered by jq's own ordering, and the same with
//!   duplicates dropped. That ordering is by type first — `null`, `false`,
//!   `true`, numbers, strings, arrays, objects — and by value inside a type,
//!   with an array compared element by element and an object by its sorted field
//!   names and then their values. Anything that is not an array passes through
//!   unchanged, which is what the reference builtin does (jq itself errors).
//! - `add` — an array's elements summed: numbers added, strings and arrays
//!   concatenated, objects merged, `null` as the identity element.
//! - `select(cond)` — the value itself for every truthy result of `cond`,
//!   nothing otherwise.
//!
//! # What a filter may cost
//!
//! An evaluation has a ceiling: at most 1,000,000 values may be produced by it,
//! and one comparison may pair at most that many values against each other. The
//! subset has no loop in it, so the only way to ask for more is a cross product —
//! `[.[] == .[]]` over a 20 000-element array would compare 400 million values,
//! half a minute of one core — and that is refused instead of run:
//!
//! ```text
//! filter `[.[] == .[]]` is too expensive: this evaluation would compare
//! 400,000,000 values (limit 1,000,000)
//! ```
//!
//! A million values is far more than any filter over a realistic document
//! produces, so the whole subset below stays usable, including a comparison of a
//! few hundred elements against a few hundred.
//!
//! # What is refused, and how
//!
//! Everything else fails with one error shape:
//!
//! ```text
//! filter `map(.a)` is not supported: `map` is outside the subset (supported:
//! ...)
//! ```
//!
//! The whole filter is quoted in the message, so a caller is told which
//! expression was rejected, and the reason names the construct that was found.
//! Refused constructs include: `map`, `map_values`, `reduce`, `foreach`, `def`,
//! `if`/`then`/`else`/`end`, `try`/`catch`, `as`, `label`, `break`, `import`,
//! `include`, `module`, `del`, `paths`, `env`, `input`, `ltrimstr`, `rtrimstr`,
//! `split`, `join`, `startswith`, `endswith`, `has`, `contains`, `test`,
//! `tojson`, `fromjson`, `to_entries`, `from_entries`, `min`, `max`, `reverse`,
//! `not`, `any`, `all`, `flatten`, `sort_by`, `group_by`, `empty`, `error`, and
//! every other name; arithmetic and other operators (`+`, `-`, `*`, `/`, `%`,
//! `//`, `and`, `or`); assignment and update (`=`, `|=`, `+=`, `-=`, `*=`,
//! `/=`, `%=`, `//=`); recursive descent `..`; variables (`$name`, `$ENV`);
//! format strings (`@csv`, `@tsv`, `@json`, ...); object construction
//! (`{a: 1}`); string interpolation (`"\(.a)"`); the optional and alternative
//! markers `?` and `//`; computed indices and slices (`.[$i]`, `.[.a:.b]`);
//! and a second filter after `;`. A filter that is empty, of only whitespace, or
//! not well formed (`.[`, `.a )`, `.a = = 1`) is refused through the same
//! message with a reason that says what the reader was expecting.
//!
//! # What it prints
//!
//! - One block per result, in the order the filter produced them. A filter that
//!   produces nothing (`.[]` over `[]`, `values` of `null`, `select` that never
//!   holds) prints nothing at all, and the answer is an empty string.
//! - Blocks are indented by two spaces per level, exactly as the reference
//!   prints them, with `[]` and `{}` kept on one line.
//! - A string result is printed as JSON — quoted and escaped — because this
//!   core has no `-r`/`--raw-output` to ask for: the tool signature is a path
//!   and a filter, so there is no flag to carry. A caller that wants the raw
//!   text of a string result unwraps the JSON itself.
//! - Strings escape like JSON requires: `\"`, `\\`, `\b`, `\t`, `\n`, `\f`,
//!   `\r`, `\u00XX` for the other control characters, and every other character
//!   as itself — Vietnamese and CJK text, and DEL, are not escaped.
//! - Numbers keep the reference's shape: a whole number inside `i64`/`u64`
//!   prints exactly as written (`-0` is the exception: it is the float `-0.0`,
//!   as in the reference); anything with a fraction or an exponent, and every
//!   whole number too large for `i64`/`u64`, becomes a float and prints in its
//!   shortest round-tripping form, in plain decimal while the exponent is
//!   between `-5` and `15` and as `1.5e+16` / `2.5e-10` outside it, with `.0`
//!   kept on a float that happens to be whole.
//!
//! # What a document may be
//!
//! One file may hold several values one after another, and each is fed to the
//! filter in turn — that is how the reference reads a file. A leading UTF-8
//! byte-order mark is dropped. Carriage returns around the JSON are whitespace
//! like any other, so a CRLF file parses. Nesting is limited to 128 levels, the
//! depth a general-purpose JSON reader uses, and a deeper document is refused
//! rather than risking the stack.
//!
//! # Where this was written differently
//!
//! - No JSON crate is carried by this crate's manifest, so the reader, the value
//!   model, the printer and the filter language here are all this module's own.
//!   That is why the number model has two cases (`Whole` for a literal that fits
//!   an integer, `Fraction` otherwise) instead of a general-purpose number, and
//!   why the float printer derives its digits from the standard library's
//!   shortest representation and then chooses decimal or exponent form itself.
//! - An object keeps the order its fields had in the document. Sorted output is
//!   a flag in the reference (`-S`), not the default, and `.[]` iterates in
//!   document order.
//! - `sort` and `unique` order by jq's type-rank rule. A build that compares
//!   arrays and mixed types as JSON text — which is what this environment's
//!   shell has — disagrees with it on exactly those inputs, and agreeing would
//!   have meant writing an ordering jq does not have.
//! - A filter is parsed with an explicit node budget and a nesting limit, so a
//!   pathologically long filter is refused instead of recursing.
//! - Errors are `anyhow` values for a caller to prefix, not exit codes: a
//!   failure in reading, parsing or filtering is one error, and this core never
//!   prints a partial answer next to it.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{anyhow, Result};

use crate::cancel;

use crate::text::read_text;

/// How deeply a document may nest before it is refused.
///
/// A JSON reader needs a limit somewhere: the parser, the printer and the
/// comparators all recurse once per level, and a hostile or broken file of a
/// million `[` must come back as an error rather than as a stack overflow.
const MAX_DOCUMENT_DEPTH: usize = 128;

/// How deeply a filter may nest inside `( ... )` and `[ ... ]`.
const MAX_FILTER_DEPTH: usize = 32;

/// How many steps one filter may hold.
///
/// A chain is as deep as it is long, so the count of nodes is what bounds the
/// evaluation recursion; the nesting limit alone would let `.a.a.a...` grow.
const MAX_FILTER_NODES: usize = 256;

/// The one-line reminder of the subset that every refusal carries.
const SUBSET: &str = "supported: `.a`, `.a.b`, `.[\"key\"]`, `.[0]`, `.[1:3]`, `.[]`, `|`, `,`, \
                      comparisons, `[ ... ]`, `keys`, `length`, `type`, `values`, `tostring`, \
                      `tonumber`, `sort`, `unique`, `add`, `select(...)`";

/// Run `filter` over the JSON document in the file at `path`.
///
/// `Ok` carries the text the filter prints — pretty-printed JSON, one block per
/// result, and an empty string when the filter produces nothing. `Err` carries
/// a message for the caller to prefix with its tool name; see the module
/// documentation for the three shapes it can take.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn query_json(path: &Path, filter: &str, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    let query = compile(filter)?;
    let document = read_text(path)?;
    // A byte-order mark is not JSON, and a file written on Windows may carry
    // one; the decoder keeps it so that a caller can see it was there, so it is
    // dropped here.
    let body = document
        .text
        .strip_prefix('\u{feff}')
        .unwrap_or(&document.text);
    let values =
        parse_documents(body).map_err(|e| anyhow!("{}: {}", path.display(), e.describe(body)))?;

    let mut out = String::new();
    let mut cost = Cost::new(filter, cancel);
    for value in &values {
        for result in run(&query, value, &mut cost)? {
            write_value(&result, 0, true, &mut out);
            out.push('\n');
        }
    }
    Ok(out)
}

// ============================================================================
// The document: an insertion-ordered JSON value, its reader, and its printer
// ============================================================================

/// A JSON value.
#[derive(Clone, Debug)]
enum Datum {
    Null,
    Bool(bool),
    Number(Num),
    Text(String),
    List(Vec<Datum>),
    Map(Members),
}

/// A JSON number.
///
/// `Whole` holds every literal that fits an integer without losing a digit, and
/// `Fraction` holds everything else: a literal with a fraction or an exponent,
/// and a whole literal too large for `i128`. Keeping the two apart is what lets
/// `keys` print `0`, `1`, `2` instead of `0.0`, `1.0`, `2.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Num {
    Whole(i128),
    Fraction(f64),
}

/// The fields of a JSON object, in document order.
///
/// A `Vec` of pairs rather than a map: objects in JSON documents are small, the
/// order has to survive a round trip, and a linear lookup costs nothing at the
/// sizes a tool reads. A repeated field name keeps its first position and takes
/// the last value, which is what a JSON reader that drops the older duplicate
/// does.
#[derive(Clone, Debug, Default)]
struct Members(Vec<(String, Datum)>);

impl Members {
    fn get(&self, key: &str) -> Option<&Datum> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    fn insert(&mut self, key: String, value: Datum) {
        match self.0.iter_mut().find(|(name, _)| *name == key) {
            Some((_, existing)) => *existing = value,
            None => self.0.push((key, value)),
        }
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|(name, _)| name)
    }

    fn values(&self) -> impl Iterator<Item = &Datum> {
        self.0.iter().map(|(_, value)| value)
    }

    fn iter(&self) -> impl Iterator<Item = &(String, Datum)> {
        self.0.iter()
    }
}

/// What the value is, in the words jq uses for it.
fn type_name(value: &Datum) -> &'static str {
    match value {
        Datum::Null => "null",
        Datum::Bool(_) => "boolean",
        Datum::Number(_) => "number",
        Datum::Text(_) => "string",
        Datum::List(_) => "array",
        Datum::Map(_) => "object",
    }
}

/// A document that is not JSON, and where in the text it stopped being JSON.
struct JsonError {
    message: String,
    offset: usize,
}

impl JsonError {
    fn describe(&self, text: &str) -> String {
        let (line, column) = line_and_column(text, self.offset);
        format!(
            "JSON parse error: {} at line {line} column {column}",
            self.message
        )
    }
}

/// The one-based line and column of a byte offset, the way a JSON reader
/// reports it: lines count `\n`, and a column counts bytes from the start of its
/// line.
fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let upto = offset.min(bytes.len());
    let line = 1 + bytes[..upto].iter().filter(|byte| **byte == b'\n').count();
    let line_start = bytes[..upto]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    (line, upto - line_start + 1)
}

/// Read every value the text holds, one after another.
fn parse_documents(text: &str) -> std::result::Result<Vec<Datum>, JsonError> {
    Reader { text, at: 0 }.read_stream()
}

/// A cursor over the document's bytes.
struct Reader<'t> {
    text: &'t str,
    at: usize,
}

impl<'t> Reader<'t> {
    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn byte_at(&self, offset: usize) -> Option<u8> {
        self.text.as_bytes().get(offset).copied()
    }

    fn fail(&self, message: impl Into<String>) -> JsonError {
        JsonError {
            message: message.into(),
            offset: self.at,
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(byte) = self.byte() {
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' => self.at += 1,
                _ => return,
            }
        }
    }

    /// Every value in the text, in order. Nothing but whitespace between them.
    fn read_stream(mut self) -> std::result::Result<Vec<Datum>, JsonError> {
        let mut values = Vec::new();
        loop {
            self.skip_whitespace();
            if self.byte().is_none() {
                return Ok(values);
            }
            values.push(self.read_value(0)?);
        }
    }

    fn read_value(&mut self, depth: usize) -> std::result::Result<Datum, JsonError> {
        if depth > MAX_DOCUMENT_DEPTH {
            return Err(self.fail(format!(
                "the document nests deeper than {MAX_DOCUMENT_DEPTH} levels"
            )));
        }
        self.skip_whitespace();
        match self.byte() {
            None => Err(self.fail("the document ends where a value was expected")),
            Some(b'{') => self.read_object(depth),
            Some(b'[') => self.read_array(depth),
            Some(b'"') => self.read_string().map(Datum::Text),
            Some(b't') => self.read_word("true", Datum::Bool(true)),
            Some(b'f') => self.read_word("false", Datum::Bool(false)),
            Some(b'n') => self.read_word("null", Datum::Null),
            Some(b'-' | b'0'..=b'9') => self.read_number(),
            Some(_) => Err(self.fail("expected a value")),
        }
    }

    /// `true`, `false` or `null`, spelled out.
    fn read_word(&mut self, word: &str, value: Datum) -> std::result::Result<Datum, JsonError> {
        if self.text[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(self.fail("expected a value"))
        }
    }

    fn read_object(&mut self, depth: usize) -> std::result::Result<Datum, JsonError> {
        self.at += 1; // the opening brace
        let mut members = Members::default();
        self.skip_whitespace();
        if self.byte() == Some(b'}') {
            self.at += 1;
            return Ok(Datum::Map(members));
        }
        loop {
            self.skip_whitespace();
            if self.byte() != Some(b'"') {
                return Err(self.fail("an object's field name must be a string"));
            }
            let key = self.read_string()?;
            self.skip_whitespace();
            if self.byte() != Some(b':') {
                return Err(self.fail("a field name must be followed by `:`"));
            }
            self.at += 1;
            let value = self.read_value(depth + 1)?;
            members.insert(key, value);
            self.skip_whitespace();
            match self.byte() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Datum::Map(members));
                }
                None => return Err(self.fail("the document ends inside an object")),
                Some(_) => return Err(self.fail("expected `,` or `}`")),
            }
        }
    }

    fn read_array(&mut self, depth: usize) -> std::result::Result<Datum, JsonError> {
        self.at += 1; // the opening bracket
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.byte() == Some(b']') {
            self.at += 1;
            return Ok(Datum::List(items));
        }
        loop {
            items.push(self.read_value(depth + 1)?);
            self.skip_whitespace();
            match self.byte() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Datum::List(items));
                }
                None => return Err(self.fail("the document ends inside an array")),
                Some(_) => return Err(self.fail("expected `,` or `]`")),
            }
        }
    }

    /// A string, with its escapes resolved.
    ///
    /// Both ends are ASCII, so slicing between them never cuts a character, and
    /// the run of plain bytes between escapes is copied whole instead of
    /// character by character.
    fn read_string(&mut self) -> std::result::Result<String, JsonError> {
        self.at += 1; // the opening quote
        let mut text = String::new();
        let mut run = self.at;
        loop {
            match self.byte() {
                None => return Err(self.fail("the document ends inside a string")),
                Some(b'"') => {
                    text.push_str(&self.text[run..self.at]);
                    self.at += 1;
                    return Ok(text);
                }
                Some(b'\\') => {
                    text.push_str(&self.text[run..self.at]);
                    self.at += 1;
                    self.read_escape(&mut text)?;
                    run = self.at;
                }
                Some(byte) if byte < 0x20 => {
                    return Err(self
                        .fail("control character (\\u0000-\\u001F) found while parsing a string"));
                }
                Some(_) => self.at += 1,
            }
        }
    }

    fn read_escape(&mut self, out: &mut String) -> std::result::Result<(), JsonError> {
        let Some(byte) = self.byte() else {
            return Err(self.fail("the document ends inside a string"));
        };
        self.at += 1;
        let character = match byte {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.read_unicode_escape(out),
            _ => return Err(self.fail("invalid escape")),
        };
        out.push(character);
        Ok(())
    }

    /// A `\uXXXX` escape, joining a surrogate pair when it finds one.
    fn read_unicode_escape(&mut self, out: &mut String) -> std::result::Result<(), JsonError> {
        let unit = self.read_hex4()?;
        let character = if (0xD800..0xDC00).contains(&unit) {
            // A leading surrogate is only a character together with the
            // trailing one that completes it.
            if self.byte() != Some(b'\\') || self.byte_at(self.at + 1) != Some(b'u') {
                return Err(self.fail("lone leading surrogate in hex escape"));
            }
            self.at += 2;
            let trailing = self.read_hex4()?;
            if !(0xDC00..0xE000).contains(&trailing) {
                return Err(self.fail("lone leading surrogate in hex escape"));
            }
            let code = 0x1_0000 + ((unit - 0xD800) << 10) + (trailing - 0xDC00);
            match char::from_u32(code) {
                Some(character) => character,
                None => return Err(self.fail("invalid hex escape")),
            }
        } else if (0xDC00..0xE000).contains(&unit) {
            return Err(self.fail("lone trailing surrogate in hex escape"));
        } else {
            match char::from_u32(unit) {
                Some(character) => character,
                None => return Err(self.fail("invalid hex escape")),
            }
        };
        out.push(character);
        Ok(())
    }

    fn read_hex4(&mut self) -> std::result::Result<u32, JsonError> {
        let mut unit = 0u32;
        for _ in 0..4 {
            let Some(byte) = self.byte() else {
                return Err(self.fail("the document ends inside a hex escape"));
            };
            let digit = match byte {
                b'0'..=b'9' => u32::from(byte - b'0'),
                b'a'..=b'f' => u32::from(byte - b'a') + 10,
                b'A'..=b'F' => u32::from(byte - b'A') + 10,
                _ => return Err(self.fail("invalid hex digit in an escape")),
            };
            unit = unit * 16 + digit;
            self.at += 1;
        }
        Ok(unit)
    }

    /// A number, in the shape JSON allows: no leading `+`, no leading zero, no
    /// bare `.`, no empty exponent.
    fn read_number(&mut self) -> std::result::Result<Datum, JsonError> {
        let start = self.at;
        let negative = self.byte() == Some(b'-');
        if negative {
            self.at += 1;
        }
        match self.byte() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.fail("expected a value")),
        }
        let mut fractional = false;
        if self.byte() == Some(b'.') {
            fractional = true;
            self.at += 1;
            if !self.digits() {
                return Err(JsonError {
                    message: "expected a digit after `.`".to_string(),
                    offset: start,
                });
            }
        }
        if matches!(self.byte(), Some(b'e' | b'E')) {
            fractional = true;
            self.at += 1;
            if matches!(self.byte(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !self.digits() {
                return Err(JsonError {
                    message: "expected a digit in the exponent".to_string(),
                    offset: start,
                });
            }
        }
        let literal = &self.text[start..self.at];
        let out_of_range = |offset| JsonError {
            message: "number out of range".to_string(),
            offset,
        };

        if !fractional {
            // A whole literal stays whole while it fits; a magnitude that does
            // not fit falls through to the float below, losing digits exactly as
            // the reference does.
            let digits = if negative { &literal[1..] } else { literal };
            if let Ok(magnitude) = digits.parse::<u64>() {
                if !negative {
                    return Ok(Datum::Number(Num::Whole(i128::from(magnitude))));
                }
                if magnitude == 0 {
                    // The reference reads `-0` as the float `-0.0`, and prints
                    // it that way, so the sign is not dropped here.
                    return Ok(Datum::Number(Num::Fraction(-0.0)));
                }
                if magnitude <= 1 << 63 {
                    return Ok(Datum::Number(Num::Whole(-i128::from(magnitude))));
                }
            }
        }
        match literal.parse::<f64>() {
            Ok(value) if value.is_finite() => Ok(Datum::Number(Num::Fraction(value))),
            _ => Err(out_of_range(start)),
        }
    }

    /// Consume a run of digits, answering whether there was at least one.
    fn digits(&mut self) -> bool {
        let start = self.at;
        while matches!(self.byte(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at > start
    }
}

/// Write one value as JSON.
///
/// `pretty` chooses between the two shapes this module needs: the indented block
/// a result is printed as, and the single line `tostring` produces.
fn write_value(value: &Datum, depth: usize, pretty: bool, out: &mut String) {
    match value {
        Datum::Null => out.push_str("null"),
        Datum::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Datum::Number(number) => write_number(*number, out),
        Datum::Text(text) => write_text(text, out),
        Datum::List(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if pretty {
                    out.push('\n');
                    write_indent(depth + 1, out);
                }
                write_value(item, depth + 1, pretty, out);
            }
            if pretty {
                out.push('\n');
                write_indent(depth, out);
            }
            out.push(']');
        }
        Datum::Map(members) => {
            if members.len() == 0 {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in members.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if pretty {
                    out.push('\n');
                    write_indent(depth + 1, out);
                }
                write_text(key, out);
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                write_value(item, depth + 1, pretty, out);
            }
            if pretty {
                out.push('\n');
                write_indent(depth, out);
            }
            out.push('}');
        }
    }
}

fn write_indent(depth: usize, out: &mut String) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// A JSON string: quoted, with the escapes JSON requires and no others.
///
/// Nothing above U+001F is escaped, so Vietnamese, CJK text and DEL reach the
/// caller as themselves.
fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            control if (control as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn write_number(number: Num, out: &mut String) {
    match number {
        Num::Whole(value) => {
            let _ = write!(out, "{value}");
        }
        Num::Fraction(value) => write_fraction(value, out),
    }
}

/// A float in the shortest form that reads back as the same value.
///
/// The digits come from the standard library's shortest round-tripping
/// representation, and the shape around them is chosen here: plain decimal while
/// the exponent is between `-5` and `15`, an exponent form outside that, and a
/// `.0` on a value that is whole either way. That is the shape the reference
/// prints, which is why `1e-5` is `0.00001` while `1e-6` is `1e-6`.
fn write_fraction(value: f64, out: &mut String) {
    if !value.is_finite() {
        // Arithmetic that overflows becomes `null` before it reaches the
        // printer, so this is only a belt on the braces.
        out.push_str("null");
        return;
    }
    if value.is_sign_negative() {
        out.push('-');
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = match scientific.split_once('e') {
        Some(parts) => parts,
        None => (scientific.as_str(), "0"),
    };
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let width = digits.len() as i32;
    if (-5..=15).contains(&exponent) {
        if exponent >= width - 1 {
            out.push_str(&digits);
            for _ in 0..exponent - (width - 1) {
                out.push('0');
            }
            out.push_str(".0");
        } else if exponent >= 0 {
            let split = (exponent + 1) as usize;
            out.push_str(&digits[..split]);
            out.push('.');
            out.push_str(&digits[split..]);
        } else {
            out.push_str("0.");
            for _ in 0..-exponent - 1 {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if exponent >= 0 {
            out.push('+');
        }
        let _ = write!(out, "{exponent}");
    }
}

// ============================================================================
// The filter: its tokens, its tree, and the checks that keep it small
// ============================================================================

/// One piece of a filter.
#[derive(Clone, Debug)]
enum Query {
    /// `.` — the value itself.
    Identity,
    /// A literal written in the filter.
    Literal(Datum),
    /// `.name` — one field of an object.
    Field(String),
    /// `.[n]` — one element of an array.
    Index(i64),
    /// `.[a:b]` — a run of an array or a string.
    Slice(Option<i64>, Option<i64>),
    /// `.[]` — every element, or every field value.
    Iterate,
    /// `left | right`.
    Chain(Box<Query>, Box<Query>),
    /// `left, right`.
    Both(Box<Query>, Box<Query>),
    /// `left <op> right`.
    Compare(Box<Query>, Comparison, Box<Query>),
    /// A function applied to the value flowing in.
    Function(Function),
    /// `select(cond)`.
    Select(Box<Query>),
    /// `[ inner ]`, or `[]` when there is no inner filter.
    Gather(Option<Box<Query>>),
}

/// A function of the value flowing into it.
#[derive(Clone, Copy, Debug)]
enum Function {
    Keys,
    Length,
    Kind,
    Values,
    ToString,
    ToNumber,
    Sort,
    Unique,
    Add,
}

#[derive(Clone, Copy, Debug)]
enum Comparison {
    Same,
    Different,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

/// Compile a filter, or explain why it cannot be compiled.
///
/// Every failure has the same shape and quotes the filter, because the whole
/// expression is what the caller has to fix:
/// ``filter `map(.a)` is not supported: ...``.
fn compile(filter: &str) -> Result<Query> {
    let refuse =
        |reason: String| anyhow!("filter `{filter}` is not supported: {reason} ({SUBSET})");
    if filter.trim().is_empty() {
        return Err(refuse("the filter is empty".to_string()));
    }
    let tokens = tokenize(filter).map_err(refuse)?;
    let mut parser = Parser {
        tokens,
        at: 0,
        nodes: 0,
    };
    let query = parser.parse_pipe(0).map_err(refuse)?;
    if let Some(token) = parser.peek().cloned() {
        // Something is left over where the filter was already complete. Naming
        // it is what turns `map(.a)` and `.a and .b` into an answer a caller can
        // act on.
        let reason = match &token {
            Token::Name(name) => format!(
                "`{name}` cannot follow a complete filter (only `|`, `,` or a comparison may)"
            ),
            other => format!(
                "{} cannot follow a complete filter (only `|`, `,` or a comparison may)",
                other.describe()
            ),
        };
        return Err(refuse(reason));
    }
    Ok(query)
}

/// One written piece of a filter.
#[derive(Clone, Debug, PartialEq)]
enum Token {
    Dot,
    Name(String),
    Text(String),
    Number(Num),
    OpenBracket,
    CloseBracket,
    OpenParen,
    CloseParen,
    Pipe,
    Comma,
    Colon,
    Same,
    Different,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Token::Dot => "`.`".to_string(),
            Token::Name(name) => format!("`{name}`"),
            Token::Text(text) => format!("`\"{text}\"`"),
            Token::Number(number) => match number {
                Num::Whole(value) => format!("`{value}`"),
                Num::Fraction(value) => format!("`{value}`"),
            },
            Token::OpenBracket => "`[`".to_string(),
            Token::CloseBracket => "`]`".to_string(),
            Token::OpenParen => "`(`".to_string(),
            Token::CloseParen => "`)`".to_string(),
            Token::Pipe => "`|`".to_string(),
            Token::Comma => "`,`".to_string(),
            Token::Colon => "`:`".to_string(),
            Token::Same => "`==`".to_string(),
            Token::Different => "`!=`".to_string(),
            Token::Less => "`<`".to_string(),
            Token::LessOrEqual => "`<=`".to_string(),
            Token::Greater => "`>`".to_string(),
            Token::GreaterOrEqual => "`>=`".to_string(),
        }
    }
}

/// Split a filter into tokens, naming what it cannot read.
fn tokenize(filter: &str) -> std::result::Result<Vec<Token>, String> {
    let bytes = filter.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let byte = bytes[at];
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' => at += 1,
            b'.' => {
                if bytes.get(at + 1) == Some(&b'.') {
                    return Err("recursive descent (`..`) is outside the subset".to_string());
                }
                tokens.push(Token::Dot);
                at += 1;
            }
            b'|' => {
                if bytes.get(at + 1) == Some(&b'=') {
                    return Err("the update operators (`|=`) are outside the subset".to_string());
                }
                tokens.push(Token::Pipe);
                at += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                at += 1;
            }
            b':' => {
                tokens.push(Token::Colon);
                at += 1;
            }
            b'[' => {
                tokens.push(Token::OpenBracket);
                at += 1;
            }
            b']' => {
                tokens.push(Token::CloseBracket);
                at += 1;
            }
            b'(' => {
                tokens.push(Token::OpenParen);
                at += 1;
            }
            b')' => {
                tokens.push(Token::CloseParen);
                at += 1;
            }
            b'=' => {
                if bytes.get(at + 1) != Some(&b'=') {
                    return Err(
                        "the assignment and update operators (`=`, `+=`, `-=`, ...) are outside \
                         the subset"
                            .to_string(),
                    );
                }
                tokens.push(Token::Same);
                at += 2;
            }
            b'!' => {
                if bytes.get(at + 1) != Some(&b'=') {
                    return Err("`!` (negation) is outside the subset; `!=` is not".to_string());
                }
                tokens.push(Token::Different);
                at += 2;
            }
            b'<' => {
                if bytes.get(at + 1) == Some(&b'=') {
                    tokens.push(Token::LessOrEqual);
                    at += 2;
                } else {
                    tokens.push(Token::Less);
                    at += 1;
                }
            }
            b'>' => {
                if bytes.get(at + 1) == Some(&b'=') {
                    tokens.push(Token::GreaterOrEqual);
                    at += 2;
                } else {
                    tokens.push(Token::Greater);
                    at += 1;
                }
            }
            b'"' => {
                let (text, next) = read_filter_text(filter, at)?;
                tokens.push(Token::Text(text));
                at = next;
            }
            b'-' | b'0'..=b'9' => {
                let (number, next) = read_filter_number(filter, at)?;
                tokens.push(Token::Number(number));
                at = next;
            }
            b'$' => return Err("variables (`$name`, `$ENV`) are outside the subset".to_string()),
            b'@' => {
                return Err(
                    "format strings (`@csv`, `@tsv`, `@json`, ...) are outside the subset"
                        .to_string(),
                )
            }
            b'?' => {
                return Err(
                    "the optional and alternative markers (`?`, `//`, `?//`) are outside the \
                     subset"
                        .to_string(),
                )
            }
            b'/' => {
                return Err(
                    "the arithmetic and alternative operators (`/`, `//`, `%=`) are outside the \
                     subset"
                        .to_string(),
                )
            }
            b'+' | b'*' | b'%' => {
                return Err(format!(
                    "the arithmetic operators (`{}`) are outside the subset",
                    char::from(byte)
                ))
            }
            b'{' | b'}' => {
                return Err("object construction (`{ ... }`) is outside the subset".to_string())
            }
            b';' => {
                return Err("a second filter after `;` is outside the subset".to_string());
            }
            byte if byte == b'_' || byte.is_ascii_alphabetic() => {
                let start = at;
                while at < bytes.len() && (bytes[at] == b'_' || bytes[at].is_ascii_alphanumeric()) {
                    at += 1;
                }
                tokens.push(Token::Name(filter[start..at].to_string()));
            }
            byte => {
                return Err(format!(
                    "`{}` is not part of a filter this core reads",
                    char::from(byte)
                ))
            }
        }
    }
    Ok(tokens)
}

/// A quoted piece of a filter: a field name or a string literal.
///
/// The escapes are JSON's own, so the reader for them is shared with the one
/// that reads documents instead of being written twice. Interpolation is
/// refused by name.
fn read_filter_text(filter: &str, start: usize) -> std::result::Result<(String, usize), String> {
    if filter[start..].contains("\\(") {
        return Err("string interpolation (`\\( ... )`) is outside the subset".to_string());
    }
    let mut reader = Reader {
        text: filter,
        at: start,
    };
    let text = reader
        .read_string()
        .map_err(|e| format!("{} in the filter's text", e.message))?;
    Ok((text, reader.at))
}

/// A number written in a filter: an index, a slice bound or a literal.
fn read_filter_number(filter: &str, start: usize) -> std::result::Result<(Num, usize), String> {
    let mut reader = Reader {
        text: filter,
        at: start,
    };
    let value = reader
        .read_number()
        .map_err(|e| format!("{e_message} in the filter's number", e_message = e.message))?;
    let number = match value {
        Datum::Number(number) => number,
        _ => return Err("a number was expected".to_string()),
    };
    Ok((number, reader.at))
}

/// A filter parser over the tokens, with the two budgets that keep the tree
/// small enough to walk without risking the stack.
struct Parser {
    tokens: Vec<Token>,
    at: usize,
    nodes: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn eat(&mut self, expected: &Token) -> bool {
        if self.peek() == Some(expected) {
            self.at += 1;
            return true;
        }
        false
    }

    fn step(&mut self) -> std::result::Result<Query, String> {
        self.nodes += 1;
        if self.nodes > MAX_FILTER_NODES {
            return Err(format!("the filter has more than {MAX_FILTER_NODES} steps"));
        }
        Ok(Query::Identity)
    }

    /// `a | b | c`, the loosest binding.
    fn parse_pipe(&mut self, depth: usize) -> std::result::Result<Query, String> {
        if depth > MAX_FILTER_DEPTH {
            return Err(format!(
                "the filter nests deeper than {MAX_FILTER_DEPTH} levels"
            ));
        }
        let mut left = self.parse_comma(depth)?;
        while self.eat(&Token::Pipe) {
            self.step()?;
            let right = self.parse_comma(depth)?;
            left = Query::Chain(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// `a, b, c`, tighter than a pipe and looser than a comparison.
    fn parse_comma(&mut self, depth: usize) -> std::result::Result<Query, String> {
        let mut left = self.parse_comparison(depth)?;
        while self.eat(&Token::Comma) {
            self.step()?;
            let right = self.parse_comparison(depth)?;
            left = Query::Both(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// `a < b`, one comparison only.
    fn parse_comparison(&mut self, depth: usize) -> std::result::Result<Query, String> {
        let left = self.parse_chain(depth)?;
        let comparison = match self.peek() {
            Some(Token::Same) => Comparison::Same,
            Some(Token::Different) => Comparison::Different,
            Some(Token::Less) => Comparison::Less,
            Some(Token::LessOrEqual) => Comparison::LessOrEqual,
            Some(Token::Greater) => Comparison::Greater,
            Some(Token::GreaterOrEqual) => Comparison::GreaterOrEqual,
            _ => return Ok(left),
        };
        self.at += 1;
        self.step()?;
        let right = self.parse_chain(depth)?;
        if matches!(
            self.peek(),
            Some(
                Token::Same
                    | Token::Different
                    | Token::Less
                    | Token::LessOrEqual
                    | Token::Greater
                    | Token::GreaterOrEqual
            )
        ) {
            return Err("chained comparisons are outside the subset".to_string());
        }
        Ok(Query::Compare(Box::new(left), comparison, Box::new(right)))
    }

    /// A primary value with its `.field`, `[index]` and `[slice]` steps.
    fn parse_chain(&mut self, depth: usize) -> std::result::Result<Query, String> {
        let mut query = self.parse_primary(depth)?;
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.at += 1;
                    let name = self.field_name()?;
                    self.step()?;
                    query = Query::Chain(Box::new(query), Box::new(Query::Field(name)));
                }
                Some(Token::OpenBracket) => {
                    self.at += 1;
                    self.step()?;
                    let step = self.parse_step()?;
                    query = Query::Chain(Box::new(query), Box::new(step));
                }
                _ => return Ok(query),
            }
        }
    }

    /// The name after `.`, either bare or quoted.
    fn field_name(&mut self) -> std::result::Result<String, String> {
        match self.peek() {
            Some(Token::Name(name)) => {
                let name = name.clone();
                self.at += 1;
                Ok(name)
            }
            Some(Token::Text(text)) => {
                let text = text.clone();
                self.at += 1;
                Ok(text)
            }
            Some(token) => Err(format!(
                "a field name must follow `.`, not {}",
                token.describe()
            )),
            None => Err("a field name must follow `.`, but the filter ends there".to_string()),
        }
    }

    fn parse_primary(&mut self, depth: usize) -> std::result::Result<Query, String> {
        let token = match self.peek() {
            Some(token) => token.clone(),
            None => return Err("the filter ends where a value was expected".to_string()),
        };
        match token {
            Token::Dot => {
                self.at += 1;
                self.step()?;
                // `.name` and `."a b"` are a field of the value itself; a bare
                // `.` is the value itself. `.[...]` is left to the chain, which
                // wraps this identity in the step.
                match self.peek() {
                    Some(Token::Name(_)) | Some(Token::Text(_)) => {
                        let name = self.field_name()?;
                        Ok(Query::Field(name))
                    }
                    _ => Ok(Query::Identity),
                }
            }
            Token::Number(number) => {
                self.at += 1;
                self.step()?;
                Ok(Query::Literal(Datum::Number(number)))
            }
            Token::Text(text) => {
                self.at += 1;
                self.step()?;
                Ok(Query::Literal(Datum::Text(text)))
            }
            Token::OpenParen => {
                self.at += 1;
                let inner = self.parse_pipe(depth + 1)?;
                if !self.eat(&Token::CloseParen) {
                    return Err("a `)` is missing".to_string());
                }
                Ok(inner)
            }
            Token::OpenBracket => {
                self.at += 1;
                self.step()?;
                if self.eat(&Token::CloseBracket) {
                    return Ok(Query::Gather(None));
                }
                let inner = self.parse_pipe(depth + 1)?;
                if !self.eat(&Token::CloseBracket) {
                    return Err("a `]` is missing".to_string());
                }
                Ok(Query::Gather(Some(Box::new(inner))))
            }
            Token::Name(name) => {
                self.at += 1;
                self.step()?;
                self.named(&name, depth)
            }
            token => Err(format!(
                "`{}` cannot start a value",
                token.describe().trim_matches('`')
            )),
        }
    }

    /// A written name: a literal, a function, or something outside the subset.
    fn named(&mut self, name: &str, depth: usize) -> std::result::Result<Query, String> {
        let function = match name {
            "null" => return Ok(Query::Literal(Datum::Null)),
            "true" => return Ok(Query::Literal(Datum::Bool(true))),
            "false" => return Ok(Query::Literal(Datum::Bool(false))),
            "select" => {
                if !self.eat(&Token::OpenParen) {
                    return Err("`select` needs a condition in `( ... )`".to_string());
                }
                let condition = self.parse_pipe(depth + 1)?;
                if !self.eat(&Token::CloseParen) {
                    return Err("a `)` is missing after the condition of `select`".to_string());
                }
                return Ok(Query::Select(Box::new(condition)));
            }
            "keys" => Function::Keys,
            "length" => Function::Length,
            "type" => Function::Kind,
            "values" => Function::Values,
            "tostring" => Function::ToString,
            "tonumber" => Function::ToNumber,
            "sort" => Function::Sort,
            "unique" => Function::Unique,
            "add" => Function::Add,
            other => {
                return Err(format!("`{other}` is outside the subset"));
            }
        };
        Ok(Query::Function(function))
    }

    /// `[ ... ]` after a value: iteration, an index, a slice or a quoted field.
    fn parse_step(&mut self) -> std::result::Result<Query, String> {
        if self.eat(&Token::CloseBracket) {
            return Ok(Query::Iterate);
        }
        let whole = |token: &Token| -> std::result::Result<i64, String> {
            match token {
                Token::Number(Num::Whole(value)) => i64::try_from(*value)
                    .map_err(|_| format!("`{value}` is too large to be an index")),
                Token::Number(Num::Fraction(value)) => Err(format!(
                    "`{value}` is not a whole number, so it cannot be an index"
                )),
                token => Err(format!(
                    "`{}` cannot be an index or a slice bound",
                    token.describe().trim_matches('`')
                )),
            }
        };

        if self.eat(&Token::Colon) {
            let end = match self.peek() {
                Some(Token::CloseBracket) => None,
                Some(token) => {
                    let bound = whole(token)?;
                    self.at += 1;
                    Some(bound)
                }
                None => return Err("a `]` is missing after the slice".to_string()),
            };
            if !self.eat(&Token::CloseBracket) {
                return Err("a `]` is missing after the slice".to_string());
            }
            return Ok(Query::Slice(None, end));
        }

        match self.peek().cloned() {
            Some(Token::Text(key)) => {
                self.at += 1;
                if !self.eat(&Token::CloseBracket) {
                    return Err("a `]` is missing after the field name".to_string());
                }
                Ok(Query::Field(key))
            }
            Some(token @ Token::Number(_)) => {
                let bound = whole(&token)?;
                self.at += 1;
                if self.eat(&Token::Colon) {
                    let end = match self.peek() {
                        Some(Token::CloseBracket) => None,
                        Some(token) => {
                            let bound = whole(token)?;
                            self.at += 1;
                            Some(bound)
                        }
                        None => {
                            return Err("a `]` is missing after the slice".to_string());
                        }
                    };
                    if !self.eat(&Token::CloseBracket) {
                        return Err("a `]` is missing after the slice".to_string());
                    }
                    return Ok(Query::Slice(Some(bound), end));
                }
                if !self.eat(&Token::CloseBracket) {
                    return Err("a `]` is missing after the index".to_string());
                }
                Ok(Query::Index(bound))
            }
            Some(token) => Err(format!(
                "between `[` and `]` this core reads a whole number, a `\"field name\"`, a slice \
                 or nothing, not {}",
                token.describe()
            )),
            None => Err("a `]` is missing".to_string()),
        }
    }
}

// ============================================================================
// Running a filter
// ============================================================================

/// Feed one value through a compiled filter.
///
/// A filter can produce any number of results — `.[]` over an array produces one
/// per element, `a, b` produces two, `select` may produce none — so a result is
/// a list, and the caller prints them in order.
/// Evaluate `query` on `input`, charging what the result costs.
///
/// The wrapper is what makes the ceiling cheap to enforce: every node reports
/// how many values it produced, and the budget answers before the next node
/// runs.
fn run(query: &Query, input: &Datum, cost: &mut Cost<'_>) -> Result<Vec<Datum>> {
    // One poll per evaluation step: a filter over a large document is one step
    // per element, so this is where a stopped query is noticed.
    cancel::check(cost.cancel)?;
    let out = evaluate(query, input, cost)?;
    cost.charge(out.len())?;
    Ok(out)
}

fn evaluate(query: &Query, input: &Datum, cost: &mut Cost<'_>) -> Result<Vec<Datum>> {
    match query {
        Query::Identity => Ok(vec![input.clone()]),
        Query::Literal(value) => Ok(vec![value.clone()]),
        Query::Field(name) => match input {
            Datum::Map(members) => Ok(vec![members.get(name).cloned().unwrap_or(Datum::Null)]),
            Datum::Null => Ok(vec![Datum::Null]),
            other => Err(anyhow!(
                "cannot index {} with the field name \"{name}\"",
                type_name(other)
            )),
        },
        Query::Index(index) => index_into(input, *index),
        Query::Slice(from, to) => slice_into(input, *from, *to),
        Query::Iterate => match input {
            Datum::List(items) => Ok(items.clone()),
            Datum::Map(members) => Ok(members.values().cloned().collect()),
            other => Err(anyhow!("cannot iterate over {}", type_name(other))),
        },
        Query::Chain(left, right) => {
            let mut out = Vec::new();
            for value in run(left, input, cost)? {
                out.extend(run(right, &value, cost)?);
            }
            Ok(out)
        }
        Query::Both(left, right) => {
            let mut out = run(left, input, cost)?;
            out.extend(run(right, input, cost)?);
            Ok(out)
        }
        Query::Compare(left, comparison, right) => {
            let lefts = run(left, input, cost)?;
            let rights = run(right, input, cost)?;
            // The cross product is refused before it is built, which is the
            // whole point of the ceiling: the work is never done.
            cost.afford_pairing(&lefts, &rights)?;
            let mut out = Vec::with_capacity(lefts.len() * rights.len());
            for a in &lefts {
                for b in &rights {
                    out.push(Datum::Bool(holds(*comparison, a, b)));
                }
            }
            Ok(out)
        }
        Query::Function(function) => apply(*function, input),
        Query::Select(condition) => {
            let mut out = Vec::new();
            for value in run(condition, input, cost)? {
                if truthy(&value) {
                    out.push(input.clone());
                }
            }
            Ok(out)
        }
        Query::Gather(inner) => match inner {
            None => Ok(vec![Datum::List(Vec::new())]),
            Some(inner) => Ok(vec![Datum::List(run(inner, input, cost)?)]),
        },
    }
}

/// The most values one evaluation may produce.
///
/// This subset has no loop in it, so the only way to ask for enormous work is a
/// cross product: `[.[] == .[]]` over a 20 000-element array compares 400
/// million values, which is half a minute of one core and a four-hundred-
/// million-value allocation for an answer nobody reads. A million values is far
/// more than any filter over a realistic document produces — the whole
/// documented subset stays usable, including a comparison of a few hundred
/// elements against a few hundred — and a filter that crosses it fails in
/// milliseconds rather than minutes.
const MAX_VALUES: usize = 1_000_000;

/// What an evaluation may still spend, and the flag that stops it.
struct Cost<'a> {
    /// The filter as the caller wrote it, for the message.
    filter: &'a str,
    /// The turn's flag.
    cancel: Option<&'a AtomicBool>,
    /// Values produced so far, over the whole evaluation.
    produced: usize,
}

impl<'a> Cost<'a> {
    fn new(filter: &'a str, cancel: Option<&'a AtomicBool>) -> Self {
        Self {
            filter,
            cancel,
            produced: 0,
        }
    }

    /// Account for the `count` values a node produced.
    ///
    /// Charged per node as well as in total, so the message can say what the one
    /// node asked for, and answered before its values are used.
    fn charge(&mut self, count: usize) -> Result<()> {
        if count > MAX_VALUES {
            return Err(self.too_expensive("produce", count));
        }
        self.produced = self.produced.saturating_add(count);
        if self.produced > MAX_VALUES {
            return Err(self.too_expensive("produce", self.produced));
        }
        Ok(())
    }

    /// Refuse a comparison whose cross product is over the ceiling.
    fn afford_pairing(&mut self, lefts: &[Datum], rights: &[Datum]) -> Result<()> {
        let pairs = lefts.len().saturating_mul(rights.len());
        if pairs > MAX_VALUES {
            return Err(self.too_expensive("compare", pairs));
        }
        Ok(())
    }

    /// The one refusal this module has for a filter that asks for too much.
    fn too_expensive(&self, what: &str, count: usize) -> anyhow::Error {
        anyhow!(
            "filter `{}` is too expensive: this evaluation would {what} {} values (limit {})",
            self.filter,
            grouped(count),
            grouped(MAX_VALUES)
        )
    }
}

/// `count` with thousands separators, the way a limit is quoted back.
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn index_into(input: &Datum, index: i64) -> Result<Vec<Datum>> {
    match input {
        Datum::List(items) => {
            let length = items.len() as i64;
            let at = if index < 0 { length + index } else { index };
            let picked = if (0..length).contains(&at) {
                items[at as usize].clone()
            } else {
                Datum::Null
            };
            Ok(vec![picked])
        }
        Datum::Null => Ok(vec![Datum::Null]),
        other => Err(anyhow!("cannot index {} with a number", type_name(other))),
    }
}

fn slice_into(input: &Datum, from: Option<i64>, to: Option<i64>) -> Result<Vec<Datum>> {
    match input {
        Datum::List(items) => {
            let (start, end) = settle_bounds(from, to, items.len());
            Ok(vec![Datum::List(items[start..end].to_vec())])
        }
        Datum::Text(text) => {
            // Characters, not bytes: a slice of Vietnamese text must never cut a
            // character in half.
            let characters: Vec<char> = text.chars().collect();
            let (start, end) = settle_bounds(from, to, characters.len());
            Ok(vec![Datum::Text(characters[start..end].iter().collect())])
        }
        Datum::Null => Ok(vec![Datum::Null]),
        other => Err(anyhow!("cannot slice {}", type_name(other))),
    }
}

/// The half-open range a slice selects: a negative bound counts back from the
/// end, a bound past the end is clamped, and a backward range is empty.
fn settle_bounds(from: Option<i64>, to: Option<i64>, length: usize) -> (usize, usize) {
    let span = length as i64;
    let settle = |bound: i64| {
        if bound < 0 {
            (span + bound).max(0)
        } else {
            bound.min(span)
        }
    };
    let start = from.map(settle).unwrap_or(0);
    let end = to.map(settle).unwrap_or(span);
    if start < end {
        (start as usize, end as usize)
    } else {
        (0, 0)
    }
}

fn apply(function: Function, input: &Datum) -> Result<Vec<Datum>> {
    match function {
        Function::Keys => match input {
            Datum::Map(members) => {
                let mut names: Vec<&String> = members.keys().collect();
                names.sort();
                let names = names.into_iter().map(|name| Datum::Text(name.clone()));
                Ok(vec![Datum::List(names.collect())])
            }
            Datum::List(items) => {
                let indices = (0..items.len())
                    .map(|index| Datum::Number(Num::Whole(index as i128)))
                    .collect();
                Ok(vec![Datum::List(indices)])
            }
            other => Err(anyhow!(
                "keys needs an array or an object, not {}",
                type_name(other)
            )),
        },
        Function::Length => {
            let length = match input {
                Datum::Text(text) => text.chars().count(),
                Datum::List(items) => items.len(),
                Datum::Map(members) => members.len(),
                Datum::Null => 0,
                Datum::Number(number) => return Ok(vec![Datum::Number(*number)]),
                other => return Err(anyhow!("{} has no length", type_name(other))),
            };
            Ok(vec![Datum::Number(Num::Whole(length as i128))])
        }
        Function::Kind => Ok(vec![Datum::Text(type_name(input).to_string())]),
        // `null` produces nothing at all: there is no value to pass on.
        Function::Values => Ok(match input {
            Datum::Null => Vec::new(),
            other => vec![other.clone()],
        }),
        Function::ToString => Ok(vec![Datum::Text(match input {
            Datum::Text(text) => text.clone(),
            other => compact(other),
        })]),
        Function::ToNumber => match input {
            Datum::Number(number) => Ok(vec![Datum::Number(*number)]),
            Datum::Text(text) => {
                let trimmed = text.trim();
                if let Ok(whole) = trimmed.parse::<i64>() {
                    return Ok(vec![Datum::Number(Num::Whole(i128::from(whole)))]);
                }
                if let Ok(whole) = trimmed.parse::<u64>() {
                    return Ok(vec![Datum::Number(Num::Whole(i128::from(whole)))]);
                }
                match trimmed.parse::<f64>() {
                    Ok(fraction) if fraction.is_finite() => {
                        Ok(vec![Datum::Number(Num::Fraction(fraction))])
                    }
                    _ => Err(anyhow!("cannot convert `{text}` to a number")),
                }
            }
            other => Err(anyhow!(
                "tonumber needs a string or a number, not {}",
                type_name(other)
            )),
        },
        // Anything that is not an array passes through unchanged, which is what
        // the reference builtin does here; jq itself refuses instead.
        Function::Sort => match input {
            Datum::List(items) => {
                let mut ordered = items.clone();
                ordered.sort_by(order);
                Ok(vec![Datum::List(ordered)])
            }
            other => Ok(vec![other.clone()]),
        },
        Function::Unique => match input {
            Datum::List(items) => {
                let mut ordered = items.clone();
                ordered.sort_by(order);
                let mut kept: Vec<Datum> = Vec::with_capacity(ordered.len());
                for item in ordered {
                    if kept.last().is_none_or(|previous| !same(previous, &item)) {
                        kept.push(item);
                    }
                }
                Ok(vec![Datum::List(kept)])
            }
            other => Ok(vec![other.clone()]),
        },
        Function::Add => {
            let Datum::List(items) = input else {
                return Err(anyhow!("add needs an array, not {}", type_name(input)));
            };
            let mut total = Datum::Null;
            for item in items {
                total = plus(&total, item)?;
            }
            Ok(vec![total])
        }
    }
}

/// `null` and `false` are the two values a condition does not hold for.
fn truthy(value: &Datum) -> bool {
    !matches!(value, Datum::Null | Datum::Bool(false))
}

fn holds(comparison: Comparison, left: &Datum, right: &Datum) -> bool {
    match comparison {
        Comparison::Same => same(left, right),
        Comparison::Different => !same(left, right),
        Comparison::Less => order(left, right) == Ordering::Less,
        Comparison::LessOrEqual => order(left, right) != Ordering::Greater,
        Comparison::Greater => order(left, right) == Ordering::Greater,
        Comparison::GreaterOrEqual => order(left, right) != Ordering::Less,
    }
}

/// Where a value sits in jq's order: `null` first, then `false`, `true`,
/// numbers, strings, arrays and objects.
fn rank(value: &Datum) -> u8 {
    match value {
        Datum::Null => 0,
        Datum::Bool(false) => 1,
        Datum::Bool(true) => 2,
        Datum::Number(_) => 3,
        Datum::Text(_) => 4,
        Datum::List(_) => 5,
        Datum::Map(_) => 6,
    }
}

/// jq's order between two values, used by `sort`, `unique` and every comparison.
fn order(left: &Datum, right: &Datum) -> Ordering {
    let ranks = rank(left).cmp(&rank(right));
    if ranks != Ordering::Equal {
        return ranks;
    }
    match (left, right) {
        (Datum::Number(a), Datum::Number(b)) => match (a, b) {
            (Num::Whole(x), Num::Whole(y)) => x.cmp(y),
            _ => number_as_f64(*a).total_cmp(&number_as_f64(*b)),
        },
        (Datum::Text(a), Datum::Text(b)) => a.cmp(b),
        (Datum::List(a), Datum::List(b)) => {
            for (x, y) in a.iter().zip(b.iter()) {
                let ordering = order(x, y);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            a.len().cmp(&b.len())
        }
        (Datum::Map(a), Datum::Map(b)) => {
            let mut left_names: Vec<&String> = a.keys().collect();
            let mut right_names: Vec<&String> = b.keys().collect();
            left_names.sort();
            right_names.sort();
            let names = left_names.cmp(&right_names);
            if names != Ordering::Equal {
                return names;
            }
            for name in left_names {
                if let (Some(x), Some(y)) = (a.get(name), b.get(name)) {
                    let values = order(x, y);
                    if values != Ordering::Equal {
                        return values;
                    }
                }
            }
            Ordering::Equal
        }
        _ => Ordering::Equal,
    }
}

/// Deep equality, with a whole number equal to the float that spells it, so that
/// `select(. == 5)` holds for `5` and for `5.0`.
fn same(left: &Datum, right: &Datum) -> bool {
    match (left, right) {
        (Datum::Null, Datum::Null) => true,
        (Datum::Bool(a), Datum::Bool(b)) => a == b,
        (Datum::Number(a), Datum::Number(b)) => match (a, b) {
            (Num::Whole(x), Num::Whole(y)) => x == y,
            _ => number_as_f64(*a) == number_as_f64(*b),
        },
        (Datum::Text(a), Datum::Text(b)) => a == b,
        (Datum::List(a), Datum::List(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| same(x, y))
        }
        (Datum::Map(a), Datum::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(name, x)| b.get(name).is_some_and(|y| same(x, y)))
        }
        _ => false,
    }
}

fn number_as_f64(number: Num) -> f64 {
    match number {
        Num::Whole(value) => value as f64,
        Num::Fraction(value) => value,
    }
}

/// `+` as `add` uses it: numbers add, text and arrays join, objects merge, and
/// `null` is the value that adds nothing.
fn plus(left: &Datum, right: &Datum) -> Result<Datum> {
    match (left, right) {
        (Datum::Number(a), Datum::Number(b)) => Ok(match (a, b) {
            (Num::Whole(x), Num::Whole(y)) => match x.checked_add(*y) {
                Some(total) => Datum::Number(Num::Whole(total)),
                None => finite(number_as_f64(*a) + number_as_f64(*b)),
            },
            _ => finite(number_as_f64(*a) + number_as_f64(*b)),
        }),
        (Datum::Text(a), Datum::Text(b)) => Ok(Datum::Text(format!("{a}{b}"))),
        (Datum::List(a), Datum::List(b)) => {
            let mut joined = a.clone();
            joined.extend(b.iter().cloned());
            Ok(Datum::List(joined))
        }
        (Datum::Map(a), Datum::Map(b)) => {
            let mut merged = a.clone();
            for (name, value) in b.iter() {
                merged.insert(name.clone(), value.clone());
            }
            Ok(Datum::Map(merged))
        }
        (Datum::Null, other) | (other, Datum::Null) => Ok(other.clone()),
        _ => Err(anyhow!(
            "{} and {} cannot be added",
            type_name(left),
            type_name(right)
        )),
    }
}

/// A float result, or `null` when the arithmetic ran past what a float holds,
/// which is how a number that is not finite is kept out of the printer.
fn finite(value: f64) -> Datum {
    if value.is_finite() {
        Datum::Number(Num::Fraction(value))
    } else {
        Datum::Null
    }
}

/// One value as a single line of JSON, which is what `tostring` produces.
fn compact(value: &Datum) -> String {
    let mut out = String::new();
    write_value(value, 0, false, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write `bytes` into a fresh file and query it.
    ///
    /// A fresh directory per call means a fresh path, so the file cache never
    /// answers for a fixture that has been replaced.
    fn fixture(bytes: &[u8], filter: &str) -> Result<String> {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("document.json");
        std::fs::write(&path, bytes).expect("the fixture is written");
        query_json(&path, filter, None)
    }

    fn printed(bytes: &[u8], filter: &str) -> String {
        match fixture(bytes, filter) {
            Ok(text) => text,
            Err(error) => panic!("`{filter}` should succeed, but failed: {error}"),
        }
    }

    fn refused(bytes: &[u8], filter: &str) -> String {
        match fixture(bytes, filter) {
            Ok(text) => panic!("`{filter}` should be refused, but printed {text:?}"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn identity_prints_the_document_two_spaces_per_level() {
        let document = br#"{"a":{"b":[1,2,{"c":"x"}]},"name":"Aivora"}"#;
        let expected = concat!(
            "{\n",
            "  \"a\": {\n",
            "    \"b\": [\n",
            "      1,\n",
            "      2,\n",
            "      {\n",
            "        \"c\": \"x\"\n",
            "      }\n",
            "    ]\n",
            "  },\n",
            "  \"name\": \"Aivora\"\n",
            "}\n",
        );
        assert_eq!(printed(document, "."), expected);
    }

    #[test]
    fn the_subset_answers_the_way_the_reference_does() {
        let document = br#"{"a":{"b":[1,2,{"c":"x"}]},"arr":[10,20,30,40],"empty":[],"key space":{"x":1},"name":"Aivora","no":null,"words":["b","a","b"],"yes":true}"#;
        let cases: &[(&str, &str)] = &[
            (".a.b[2].c", "\"x\"\n"),
            (".a.b[9]", "null\n"),
            (".arr[0]", "10\n"),
            (".arr[-1]", "40\n"),
            (".arr[9]", "null\n"),
            (".arr[1:3]", "[\n  20,\n  30\n]\n"),
            (".arr[:2]", "[\n  10,\n  20\n]\n"),
            (".arr[2:]", "[\n  30,\n  40\n]\n"),
            (".arr[-2:]", "[\n  30,\n  40\n]\n"),
            (".arr[3:1]", "[]\n"),
            (".arr[]", "10\n20\n30\n40\n"),
            (".arr[] | select(. > 15)", "20\n30\n40\n"),
            (".arr | length", "4\n"),
            (".arr | keys", "[\n  0,\n  1,\n  2,\n  3\n]\n"),
            (".arr | add", "100\n"),
            (".arr | tostring", "\"[10,20,30,40]\"\n"),
            (
                ".arr | select(length > 3)",
                "[\n  10,\n  20,\n  30,\n  40\n]\n",
            ),
            (".a | keys", "[\n  \"b\"\n]\n"),
            (".a[]", "[\n  1,\n  2,\n  {\n    \"c\": \"x\"\n  }\n]\n"),
            (".empty", "[]\n"),
            (".empty | values", "[]\n"),
            (".empty | add", "null\n"),
            (".name", "\"Aivora\"\n"),
            (".name | length", "6\n"),
            (".name | tostring", "\"Aivora\"\n"),
            (".name | .[0:3]", "\"Aiv\"\n"),
            (".name, .arr[0]", "\"Aivora\"\n10\n"),
            (".no", "null\n"),
            (".no | type", "\"null\"\n"),
            (".no | length", "0\n"),
            (".no | values", ""),
            (".missing.deeper", "null\n"),
            (".words | sort", "[\n  \"a\",\n  \"b\",\n  \"b\"\n]\n"),
            (".words | unique", "[\n  \"a\",\n  \"b\"\n]\n"),
            (".words | add", "\"bab\"\n"),
            (".yes | type", "\"boolean\"\n"),
            (".name == \"Aivora\"", "true\n"),
            (".name != \"Aivora\"", "false\n"),
            (".arr[0] > 5", "true\n"),
            (".arr | keys | length", "4\n"),
            ("[.arr[]]", "[\n  10,\n  20,\n  30,\n  40\n]\n"),
            ("[]", "[]\n"),
            (".[\"key space\"].x", "1\n"),
            (".\"key space\".x", "1\n"),
            (".[\"key space\"] | length", "1\n"),
            ("1", "1\n"),
            ("null", "null\n"),
            ("\"text\"", "\"text\"\n"),
        ];
        for (filter, expected) in cases {
            assert_eq!(&printed(document, filter), expected, "filter {filter}");
        }
    }

    #[test]
    fn numbers_keep_the_reference_shape() {
        let document = br#"[1,1.0,1e3,0.1,1e-5,1e-6,1e15,1e16,1.5e16,-0,18446744073709551615,123456789012345678901234567890,1.7976931348623157e308,-2.5e-10]"#;
        let expected = concat!(
            "\"[1,1.0,1000.0,0.1,0.00001,1e-6,1000000000000000.0,1e+16,1.5e+16,-0.0,",
            "18446744073709551615,1.2345678901234568e+29,1.7976931348623157e+308,-2.5e-10]\"\n",
        );
        assert_eq!(printed(document, ". | tostring"), expected);
        // A whole literal keeps every digit while it fits, and becomes a float
        // once it does not.
        assert_eq!(printed(b"9007199254740993", "."), "9007199254740993\n");
        assert_eq!(
            printed(b"18446744073709551616", "."),
            "1.8446744073709552e+19\n"
        );
        assert!(refused(b"1e400", ".").contains("number out of range"));
    }

    #[test]
    fn strings_escape_the_way_json_needs() {
        let document = br#"{"s":"tab\there \"q\" \\ \u0001 end"}"#;
        assert_eq!(
            printed(document, ".s"),
            "\"tab\\there \\\"q\\\" \\\\ \\u0001 end\"\n"
        );
        // Nothing above U+001F is escaped, so DEL, Vietnamese and CJK pass
        // through as themselves.
        assert_eq!(printed(br#"{"s":"\u007f"}"#, ".s"), "\"\u{7f}\"\n");
    }

    #[test]
    fn vietnamese_text_is_kept_whole() {
        let document = "{\"greeting\":\"Xin chào Việt Nam\",\"note\":\"Đặng\"}".as_bytes();
        assert_eq!(printed(document, ".greeting"), "\"Xin chào Việt Nam\"\n");
        assert_eq!(printed(document, ".note"), "\"Đặng\"\n");
        // Characters, not bytes: four characters in `Đặng`, and a slice that
        // lands between them never cuts one.
        assert_eq!(printed(document, ".note | length"), "4\n");
        assert_eq!(printed(document, ".note[1:2]"), "\"ặ\"\n");
        assert_eq!(printed(document, ".note[1:3]"), "\"ặn\"\n");
        assert_eq!(printed(document, ".greeting | length"), "17\n");
    }

    #[test]
    fn carriage_returns_are_whitespace() {
        let document = b"{\r\n  \"a\": \"m\xe1\xbb\x99t\",\r\n  \"b\": 2\r\n}\r\n";
        assert_eq!(printed(document, ".a"), "\"một\"\n");
        assert_eq!(printed(document, ".b"), "2\n");
    }

    #[test]
    fn one_enormous_line_parses_whole() {
        let mut document = String::from("[");
        for index in 0..20_000 {
            if index > 0 {
                document.push(',');
            }
            let _ = write!(document, "{index}");
        }
        document.push(']');
        assert_eq!(printed(document.as_bytes(), "length"), "20000\n");
        assert_eq!(printed(document.as_bytes(), ".[19999]"), "19999\n");

        let mut long = String::from("{\"s\":\"");
        long.push_str(&"Đặng ".repeat(20_000));
        long.push_str("\"}");
        assert_eq!(printed(long.as_bytes(), ".s | length"), "100000\n");
    }

    #[test]
    fn an_empty_file_produces_nothing() {
        assert_eq!(printed(b"", "."), "");
        assert_eq!(printed(b"", "keys"), "");
        assert_eq!(printed(b" \n\t\r\n", "."), "");
    }

    #[test]
    fn every_document_in_a_file_is_filtered() {
        let document = b"{\"a\":1}\n{\"a\":2}\n\n[3,4]\n";
        let expected = concat!(
            "{\n  \"a\": 1\n}\n",
            "{\n  \"a\": 2\n}\n",
            "[\n  3,\n  4\n]\n",
        );
        assert_eq!(printed(document, "."), expected);
        assert_eq!(
            printed(document, "type"),
            "\"object\"\n\"object\"\n\"array\"\n"
        );
        // One document that does not fit the filter fails the whole query: the
        // reference stops at the same place, and half an answer would be worse
        // than an error.
        assert!(refused(document, ".a").contains("cannot index array"));
        let objects = b"{\"a\":1}\n{\"a\":2}\n{\"a\":3}";
        assert_eq!(printed(objects, ".a"), "1\n2\n3\n");
    }

    #[test]
    fn a_byte_order_mark_is_dropped() {
        let mut document = b"\xEF\xBB\xBF".to_vec();
        document.extend_from_slice(b"{\"a\":1}");
        assert_eq!(printed(&document, ".a"), "1\n");
    }

    #[test]
    fn object_fields_keep_the_document_order() {
        let document = br#"{"b":1,"a":2}"#;
        assert_eq!(
            printed(document, "."),
            concat!("{\n", "  \"b\": 1,\n", "  \"a\": 2\n", "}\n")
        );
        assert_eq!(printed(document, ".[]"), "1\n2\n");
        assert_eq!(printed(document, "keys"), "[\n  \"a\",\n  \"b\"\n]\n");
    }

    #[test]
    fn sort_and_unique_use_jq_order() {
        let document = br#"{"mixed":[3,"a",null,true,[1],{"b":1},false,3]}"#;
        assert_eq!(
            printed(document, ".mixed | sort | tostring"),
            "\"[null,false,true,3,3,\\\"a\\\",[1],{\\\"b\\\":1}]\"\n"
        );
        assert_eq!(
            printed(document, ".mixed | unique | tostring"),
            "\"[null,false,true,3,\\\"a\\\",[1],{\\\"b\\\":1}]\"\n"
        );
        // A whole number equals the float that spells it, so `unique` folds them.
        assert_eq!(printed(b"[1,1.0,2]", "unique | tostring"), "\"[1,2]\"\n");
    }

    #[test]
    fn tonumber_reads_a_string() {
        assert_eq!(printed(b"\"12\"", "tonumber"), "12\n");
        assert_eq!(printed(b"\" 3.5 \"", "tonumber"), "3.5\n");
        assert_eq!(printed(b"\"1e3\"", "tonumber"), "1000.0\n");
        assert_eq!(printed(b"12", "tonumber"), "12\n");
        assert!(refused(b"\"1x\"", "tonumber").contains("cannot convert"));
    }

    #[test]
    fn a_sum_that_overflows_becomes_null() {
        assert_eq!(printed(b"[1e308,1e308]", "add"), "null\n");
    }

    #[test]
    fn a_missing_file_is_an_error_that_names_it() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("absent.json");
        let error = query_json(&path, ".", None)
            .expect_err("a missing file must fail")
            .to_string();
        assert!(error.contains("absent.json"), "{error}");
        assert!(error.contains("cannot read"), "{error}");
    }

    #[test]
    fn a_binary_file_is_refused_with_its_size() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("blob.bin");
        let bytes = [0x00, 0x01, 0x02, 0xFF, b'{', b'}'];
        std::fs::write(&path, bytes).expect("the fixture is written");
        let error = query_json(&path, ".", None)
            .expect_err("a binary file must fail")
            .to_string();
        assert_eq!(
            error,
            format!("{} looks like a binary file (6 bytes)", path.display())
        );
    }

    #[test]
    fn a_document_that_is_not_json_is_refused_with_a_position() {
        let error = refused(b"{\"a\": 1,}", ".");
        assert!(error.contains("JSON parse error"), "{error}");
        assert!(error.contains("line 1 column"), "{error}");
        assert!(refused(b"{\"a\": 1} junk", ".").contains("JSON parse error"));
        assert!(refused(b"{\"a\":\"\t\"}", ".").contains("control character"));
        assert!(refused(b"{\"a\": 01}", ".").contains("JSON parse error"));
        assert!(refused(b"\"\\ud800\"", ".").contains("surrogate"));
    }

    #[test]
    fn an_empty_filter_is_refused_and_named() {
        for filter in ["", "   ", "\n\t"] {
            let error = refused(b"{}", filter);
            assert!(error.contains("is not supported"), "{error}");
            assert!(error.contains(filter), "{error}");
            assert!(error.contains("the filter is empty"), "{error}");
        }
    }

    #[test]
    fn everything_outside_the_subset_is_refused_by_name() {
        let document = br#"{"a":1,"b":[1,2]}"#;
        for filter in [
            "map(.a)",
            "map_values(.a)",
            "reduce .[] as $x (0; .)",
            "foreach .[] as $x (0; .; .)",
            ".a |= 1",
            "..",
            "@csv",
            "if .a then 1 else 2 end",
            ".a + 1",
            ".a - .b",
            ".a * 2",
            ".a / 2",
            ".a % 2",
            ".a // 1",
            "$x",
            "$ENV",
            "{a: 1}",
            ".a?",
            ".[]?",
            ".[$i]",
            "\"x \\(.a)\"",
            ".a as $x | $x",
            ".a and .b",
            ".a or .b",
            "def f: 1; f",
            "try .a catch .",
            ".a; .b",
            "del(.a)",
            "to_entries",
            "from_entries",
            "tojson",
            "fromjson",
            "paths",
            "not",
            "min",
            "max",
            "any",
            "all",
            "empty",
            "error",
            "reverse",
            "keys_unsorted",
            "flatten",
            "tostream",
            "walk(.)",
            "sort_by(.a)",
            "group_by(.a)",
            "has(\"a\")",
            "contains(\"a\")",
            "startswith(\"a\")",
            "endswith(\"a\")",
            "test(\"a\")",
            "split(\",\")",
            "join(\",\")",
            "ltrimstr(\"a\")",
            "rtrimstr(\"a\")",
            "label $x",
            "break $x",
            "import \"x\"",
            "include \"x\"",
            "module \"x\"",
            "input",
            "env",
            ".a == 1 == 2",
        ] {
            let error = refused(document, filter);
            assert!(error.contains("is not supported"), "{filter}: {error}");
            assert!(
                error.contains(filter),
                "{filter} should be named in {error}"
            );
            assert!(error.contains(SUBSET), "{filter}: {error}");
        }
    }

    #[test]
    fn a_filter_that_is_not_well_formed_is_refused_by_name() {
        for filter in [
            ".[",
            ".[1",
            ".a )",
            "(",
            "select(",
            "select(.a",
            "|",
            ",",
            ".a[1:2:3]",
            ".[1.5]",
            ".a.",
            ".a[",
            "[.a",
        ] {
            let error = refused(b"{}", filter);
            assert!(error.contains("is not supported"), "{filter}: {error}");
            assert!(
                error.contains(filter),
                "{filter} should be named in {error}"
            );
        }
    }

    #[test]
    fn a_filter_that_does_not_fit_the_document_is_an_error() {
        let document = br#"{"arr":[1,2],"name":"Aivora","no":null,"yes":true}"#;
        assert!(refused(document, ".name[]").contains("cannot iterate over string"));
        assert!(refused(document, ".arr | .name").contains("cannot index array"));
        assert!(refused(document, ".yes | length").contains("boolean has no length"));
        assert!(refused(document, ".name | keys").contains("keys needs an array or an object"));
        assert!(refused(document, ".arr | tonumber").contains("tonumber needs"));
        assert!(refused(document, ".yes | add").contains("add needs an array"));
        assert!(refused(document, ".name[0]").contains("cannot index string"));
        assert!(refused(document, ".yes | .[0:1]").contains("cannot slice boolean"));
    }

    #[test]
    fn a_document_that_nests_too_deep_is_refused() {
        let document = format!("{}{}", "[".repeat(200), "]".repeat(200));
        assert!(refused(document.as_bytes(), ".").contains("nests deeper than 128"));
    }

    #[test]
    fn a_filter_with_too_many_steps_is_refused() {
        let mut filter = String::from(".a");
        for _ in 0..300 {
            filter.push_str(".a");
        }
        assert!(refused(b"{}", &filter).contains("more than 256 steps"));
        let deep = format!("{}1{}", "(".repeat(40), ")".repeat(40));
        assert!(refused(b"{}", &deep).contains("nests deeper than 32 levels"));
    }

    #[test]
    fn a_refused_filter_is_reported_before_the_file_is_read() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("absent.json");
        let error = query_json(&path, "map(.a)", None)
            .expect_err("the filter is refused")
            .to_string();
        assert!(error.contains("is not supported"), "{error}");
        assert!(!error.contains("absent.json"), "{error}");
    }

    #[test]
    fn a_slice_never_splits_a_character() {
        let document = "{\"s\":\"Đặng Văn\"}".as_bytes();
        for filter in [".s[0:1]", ".s[1:2]", ".s[0:3]", ".s[2:4]"] {
            let answered = printed(document, filter);
            assert!(answered.starts_with('"'), "{filter}: {answered}");
            assert!(answered.ends_with("\"\n"), "{filter}: {answered}");
        }
        assert_eq!(printed(document, ".s[0:4]"), "\"Đặng\"\n");
    }

    #[test]
    fn a_result_with_no_output_prints_nothing_at_all() {
        assert_eq!(printed(b"[1,2]", ".[] | select(. > 9)"), "");
        assert_eq!(printed(b"null", "values"), "");
        assert_eq!(printed(b"[]", ".[]"), "");
    }

    // ---- the turn's cancel flag, and what a filter may cost --------------

    use std::sync::atomic::Ordering as AtomicOrdering;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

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

    /// A JSON array of the numbers `0..count`, written to a fixture of its own.
    fn number_array(count: usize) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("array.json");
        let numbers: Vec<String> = (0..count).map(|number| number.to_string()).collect();
        std::fs::write(&path, format!("[{}]", numbers.join(","))).expect("the fixture");
        (directory, path)
    }

    #[test]
    fn a_stopped_query_answers_cancelled() {
        let (_dir, path) = number_array(3);
        let flag = stopped_flag();

        assert_eq!(
            query_json(&path, ".", Some(&flag)).unwrap_err().to_string(),
            "cancelled"
        );

        // The poll comes before the filter is compiled and before the file is
        // opened, so a stopped turn outranks a mistyped filter and a missing path.
        let missing = path.with_file_name("gone.json");
        assert_eq!(
            query_json(&missing, ".[", Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_query_stops_when_the_flag_is_set_from_another_thread() {
        let (_dir, path) = number_array(400_000);
        let flag = flag_set_elsewhere();
        let error = query_json(&path, ".[]", Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }

    #[test]
    fn a_cross_product_over_the_ceiling_is_refused_before_it_is_built() {
        // `[.[] == .[]]` on 20 000 elements is 400 million values: half a minute
        // of work and a 400-million-value allocation if nothing stops it.
        let (_dir, path) = number_array(20_000);
        let started = Instant::now();
        let error = query_json(&path, "[.[] == .[]] | length", None).expect_err("must be refused");
        let elapsed = started.elapsed();

        assert_eq!(
            error.to_string(),
            "filter `[.[] == .[]] | length` is too expensive: this evaluation would compare \
             400,000,000 values (limit 1,000,000)"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the refusal has to come before the work, not after it: {elapsed:?}"
        );
    }

    #[test]
    fn the_ceiling_leaves_the_documented_subset_usable() {
        // A comparison of a few hundred elements against a few hundred: 90 000
        // values, well inside the ceiling.
        let numbers: Vec<String> = (0..300).map(|number| number.to_string()).collect();
        let document = format!("[{}]", numbers.join(","));
        assert_eq!(
            printed(document.as_bytes(), "[.[] == .[]] | length"),
            "90000\n"
        );

        // And the ordinary shapes still answer.
        assert_eq!(printed(b"[3, 1, 2]", "sort | .[0]"), "1\n");
        assert_eq!(printed(b"{\"a\": 1, \"b\": 2}", "keys | length"), "2\n");
        assert_eq!(printed(b"[1, 2, 3]", "add"), "6\n");
    }

    #[test]
    fn a_total_over_the_ceiling_is_refused_as_well() {
        // Each node stays inside the ceiling; the evaluation as a whole does not.
        let (_dir, path) = number_array(300_000);
        let error = query_json(&path, ".[] , .[] , .[] , .[]", None).expect_err("must be refused");
        let message = error.to_string();
        assert!(message.contains("is too expensive"), "{message}");
        assert!(message.contains("would produce"), "{message}");
        assert!(message.contains("limit 1,000,000"), "{message}");
    }
}
