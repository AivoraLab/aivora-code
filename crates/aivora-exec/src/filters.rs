//! Line filters: ordering, de-duplication, column picking and character
//! translation.
//!
//! Four operations the read-only tools need, each taking one already-resolved
//! path and an options struct, so no command line has to be parsed here. Every
//! function reads its file once, through [`crate::text::read_text`] — the
//! verified cache, the shared decoder and therefore the single 8 KiB binary
//! rule live there — and answers with the text a filter would have written to
//! stdout. Nothing is printed here and nothing is written: the caller owns the
//! output budget and the error prefix.
//!
//! # How a file becomes lines
//!
//! Three of the four split the text with `str::lines()`: break at `\n`, drop one
//! `\r` that sits in front of it, and no empty line after a final newline. That
//! is the same splitting the shell's filters do, so a file written with CRLF
//! comes back with LF line endings and a file with no final newline gains one.
//! [`translate_chars`] is the exception and is explained below.
//!
//! # Collation
//!
//! The default order is byte order over the UTF-8 encoding. For valid UTF-8 that
//! is also code point order, so `Táo` and `táo` sit far apart and an accented
//! letter sorts after every ASCII one; neither a locale, nor a normalisation
//! form, nor an accent-insensitive comparison is applied, because a stable
//! answer that two machines agree on is worth more here than a pretty one.
//! [`SortOptions::ignore_case`] folds `A`-`Z` only, the same narrow fold the
//! command family performs on bytes: `Apple` and `apple` become one key, while
//! `Á` and `á` stay two, each keeping the position its bytes give it.
//! [`SortOptions::numeric`] compares the number a line starts with (see
//! `leading_number`) and falls back to the whole line when two numbers are
//! equal, exactly as the command does through its last-resort comparison;
//! `reverse` is applied to that finished answer, so equal-number lines are
//! printed in descending order too.
//!
//! # Where this deliberately differs from the shell's filters
//!
//! The filters read stdin or a list of files, write an optional output file and
//! report problems on stderr with their name in front. These functions do none
//! of that: one path in, text out, and an `anyhow` error whose text is the
//! message minus the program name, because the caller prefixes its own. Beyond
//! that shape:
//!
//! * no key, field, character-position or human-number sort, and no `-b`: the
//!   key here is always the whole line;
//! * [`select_columns`] has no `-c`/`-b` (character and byte positions) because
//!   the options struct asks for fields only, and it reads `delimiter: None` as
//!   runs of whitespace where the command would fall back to a tab;
//! * [`translate_chars`] works on characters, not bytes, and has no `\n`/`\t`
//!   escape syntax or `[:class:]` names — a `String` from a JSON argument can
//!   carry the real character, and translating half of a two-byte character
//!   cannot produce text at all. Both differences are discussed where they
//!   matter below.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{bail, Result};

use crate::cancel::{self, cancelled, Poller};

/// Options for [`sort_lines`].
#[derive(Debug, Clone, Default)]
pub struct SortOptions {
    /// Sort descending instead of ascending.
    pub reverse: bool,
    /// Drop duplicate lines, keeping one of each.
    pub unique: bool,
    /// Compare by numeric value rather than by text.
    pub numeric: bool,
    /// Compare case-insensitively.
    pub ignore_case: bool,
    /// Report whether the input was already in order instead of printing it.
    pub check: bool,
}

/// Options for [`unique_lines`].
#[derive(Debug, Clone, Default)]
pub struct UniqueOptions {
    /// Prefix each line with how many times it occurs.
    pub count: bool,
    /// Treat lines that differ only in case as the same line.
    pub ignore_case: bool,
    /// Print only the lines that occur more than once.
    pub only_repeated: bool,
}

/// Options for [`select_columns`].
#[derive(Debug, Clone, Default)]
pub struct ColumnOptions {
    /// The field selection, in the dialect the port settles on.
    pub fields: String,
    /// Input field separator; `None` means whitespace runs.
    pub delimiter: Option<char>,
    /// Output field separator; `None` keeps the input's.
    pub output_delimiter: Option<char>,
    /// Keep only lines that contain a delimiter.
    pub only_delimited: bool,
    /// Print the fields that were not selected.
    pub complement: bool,
}

/// Options for [`translate_chars`].
#[derive(Debug, Clone, Default)]
pub struct TranslateOptions {
    /// The characters to translate from.
    pub from: String,
    /// The characters to translate to.
    pub to: String,
    /// Delete the characters in `from` instead of translating them.
    pub delete: bool,
    /// Collapse runs of a translated character into one.
    pub squeeze: bool,
}

/// Columns the repetition count of [`unique_lines`] is right-aligned in.
///
/// Seven is the width the command family prints, and it is what makes `2 x` and
/// `11 y` line their text up in one column.
const COUNT_WIDTH: usize = 7;

/// The file's lines, sorted as `opts` asks.
///
/// `unique` removes runs of lines that compare equal under the sort's own key
/// rather than byte-equal lines, so with `numeric` the lines `1` and `1.0` are
/// one line and only the first of them survives — the command's rule, which
/// compares keys and takes the head of each equal run. Because the key is the
/// whole line, this sorting-then-deduplicating visits every line exactly once
/// and therefore removes *every* duplicate in the file, not just the adjacent
/// ones: the run-based and the global reading of `unique` are the same thing
/// here, and the run-based one is what gets implemented.
///
/// The line that survives a tied run is the first in the sorted order, which for
/// equal numbers or equal folded text is the one the last resort puts first — the
/// byte-smallest, not the earliest in the file. The command behaves the same way;
/// it is worth knowing because it decides which spelling of a duplicated line
/// comes back.
///
/// `check` sorts nothing. It walks the lines in file order and, at the first
/// one that is not at or after its predecessor, fails with
/// `{path}:{line}: disorder: {text}` — the command's shape with its program
/// name left off — where `{line}` is the 1-based number of the offending line
/// and `{text}` is that line. `reverse` inverts the required order and `unique`
/// additionally makes two lines with equal keys a disorder. An ordered file
/// answers with the empty string, which is what the command prints.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn sort_lines(path: &Path, opts: &SortOptions, cancel: Option<&AtomicBool>) -> Result<String> {
    let mut lines = lines_of(path)?;
    cancel::check(cancel)?;
    if opts.check {
        return check_order(path, &lines, opts, cancel);
    }

    sort_stably(&mut lines, opts, cancel)?;
    if opts.unique {
        lines.dedup_by(|a, b| equal_key(a, b, opts));
    }
    Ok(join_lines(&lines))
}

/// The most lines sorted on their own before the runs are merged.
const SORT_RUN: usize = 1 << 16;

/// Sort `lines` stably, checking the flag between runs and during the merges.
///
/// Sorting a million lines is the longest thing this module does, and one
/// `sort_by` cannot be interrupted from inside: its comparator has no way to say
/// "stop" that would not also break the total order it promised the sort. So the
/// lines are sorted a run at a time with a poll between runs, and the runs are
/// merged pairwise with a poll every few thousand comparisons. A stable merge of
/// stable runs is the same permutation a single stable sort produces, which is
/// what makes this an interruption story rather than a change of answer.
fn sort_stably(
    lines: &mut Vec<String>,
    opts: &SortOptions,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    for run in lines.chunks_mut(SORT_RUN) {
        cancel::check(cancel)?;
        run.sort_by(|a, b| compare(a, b, opts));
    }
    if lines.len() <= SORT_RUN {
        return Ok(());
    }

    let mut source = std::mem::take(lines);
    let mut merged: Vec<String> = Vec::with_capacity(source.len());
    let mut width = SORT_RUN;
    while width < source.len() {
        cancel::check(cancel)?;
        merged.clear();
        let mut start = 0;
        while start < source.len() {
            let middle = start.saturating_add(width).min(source.len());
            let end = start
                .saturating_add(width.saturating_mul(2))
                .min(source.len());
            merge_runs(&mut merged, &mut source, (start, middle, end), opts, cancel)?;
            start = end;
        }
        std::mem::swap(&mut source, &mut merged);
        width = width.saturating_mul(2);
    }
    *lines = source;
    Ok(())
}

/// Merge the two sorted runs `source[left..middle]` and `source[middle..right]`
/// into `out`, moving each line out of `source` as it is taken.
///
/// A tie takes the left run's line, which is what keeps the whole sort stable.
fn merge_runs(
    out: &mut Vec<String>,
    source: &mut [String],
    (left, middle, right): (usize, usize, usize),
    opts: &SortOptions,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    let mut poller = Poller::new(cancel);
    let (mut head, mut tail) = (left, middle);
    while head < middle && tail < right {
        if poller.step() {
            return Err(cancelled());
        }
        if compare(&source[head], &source[tail], opts) == Ordering::Greater {
            out.push(std::mem::take(&mut source[tail]));
            tail += 1;
        } else {
            out.push(std::mem::take(&mut source[head]));
            head += 1;
        }
    }
    for line in &mut source[head..middle] {
        out.push(std::mem::take(line));
    }
    for line in &mut source[tail..right] {
        out.push(std::mem::take(line));
    }
    Ok(())
}

/// The file's lines with duplicates collapsed as `opts` asks.
///
/// "Adjacent" is the only reading that makes sense for a filter that never
/// reorders: two lines are compared when they sit next to each other in the
/// file, so `x`, `y`, `x` is three runs and all three lines are printed even
/// though `x` occurs twice. Sorting first would make [`sort_lines`]'s `unique`
/// out of this function, and callers who want that have it.
///
/// A run of equal lines is printed once, as its first line. `count` puts the
/// run's length in front, right-aligned in seven columns and followed by one
/// space. `ignore_case` compares with the ASCII fold only, so `Táo` and `táo`
/// stay two runs while `APPLE` and `apple` become one. `only_repeated` keeps
/// just the runs of two or more, and combines with `count` rather than
/// replacing it.
pub fn unique_lines(path: &Path, opts: &UniqueOptions) -> Result<String> {
    let lines = lines_of(path)?;

    // One entry per run: the first line of the run and how many lines share it.
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for line in &lines {
        let same = match runs.last() {
            Some((previous, _)) => same_text(previous, line, opts.ignore_case),
            None => false,
        };
        match runs.last_mut() {
            Some(last) if same => last.1 += 1,
            _ => runs.push((line.as_str(), 1)),
        }
    }

    let mut out = String::new();
    for (line, count) in runs {
        if opts.only_repeated && count < 2 {
            continue;
        }
        if opts.count {
            let digits = count.to_string();
            for _ in digits.len()..COUNT_WIDTH {
                out.push(' ');
            }
            out.push_str(&digits);
            out.push(' ');
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// The selected fields of each line.
///
/// `fields` takes the command's list grammar, one-based: `1`, `1,3`, `2-4`,
/// `-3` for one to three and `4-` for four to the end of the line, with blanks
/// allowed around the parts. A `0` anywhere is refused with `fields and
/// positions are numbered from 1: '{spec}'`, a range whose end is below its
/// start with `invalid decreasing range '{spec}'`, and anything else that is not
/// a number with `invalid range '{spec}'` — the command's texts, without the
/// program name.
///
/// Fields come out in the order they sit in the line, never in the order the
/// spec named them: `3,1` prints the line's first field before its third, the
/// way a field set is applied. A field named twice is printed once. A position
/// past the end of the line selects nothing, and a line that selects nothing at
/// all still gets its newline — `a:b`, cut at field 5, prints an empty line.
///
/// A line without the input delimiter is printed whole, unless `only_delimited`
/// asks for it to be skipped. `output_delimiter` replaces the separator between
/// selected fields; without it the input's own delimiter is kept.
///
/// `delimiter: None` means runs of whitespace, any length, so leading and
/// trailing whitespace produce no empty fields — the split the command performs
/// when it is asked for a word of a line, and the reading this crate's options
/// struct documents. The command's own default for a field selection is a tab,
/// so a caller that wants tab semantics passes `Some('\t')`; in whitespace mode
/// the joined output uses a single space unless `output_delimiter` says
/// otherwise.
pub fn select_columns(path: &Path, opts: &ColumnOptions) -> Result<String> {
    let selection = FieldSelection::parse(&opts.fields)?;
    let lines = lines_of(path)?;

    let mut out = String::new();
    for line in &lines {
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
                let delimited = line.chars().any(char::is_whitespace);
                if !delimited && opts.only_delimited {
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
    Ok(out)
}

/// The file's lines with characters translated or deleted as `opts` asks.
///
/// `from` and `to` are sets of characters: each character stands for itself and
/// `x-y` stands for the run from `x` to `y`, endpoints included. There is no
/// escape syntax — `\t` is a backslash and a `t`, not a tab — because a caller
/// hands over a `String` from a JSON argument and can put the real tab in it;
/// the command needs escapes only because a command line is bytes. For the same
/// reason the sets are characters, not bytes: deleting or translating one byte
/// of a multi-byte character leaves text that cannot be represented at all, so
/// `á` is one character here and translates to one character. Against the byte
/// command that is a visible difference on any non-ASCII set (`tr á a` rewrites
/// two bytes and gives `aa`), and it is the only honest reading when the answer
/// is a `String`.
///
/// A `to` shorter than `from` is padded with its own last character, never
/// truncated: `a-c` to `X` is `X` for all three, and `a-c` to `XY` is `X`, `Y`,
/// `Y`. This is what the command does and what makes a many-to-one mapping
/// expressible in one argument. An empty `to` with no `delete` translates
/// nothing, and `delete` wins over translation whenever both are asked for.
///
/// `squeeze` collapses a run of the same output character into one: the set
/// that is squeezed is `to` when it is given, and `from` when it is not and
/// nothing is being deleted. So `delete` plus `squeeze` with two sets deletes
/// `from` and squeezes `to`, and `delete` plus `squeeze` with one set squeezes
/// nothing. A run only exists among characters that were actually written, so a
/// deletion in the middle of a run joins its two halves.
///
/// Unlike the other three this function does not go through lines: the whole
/// text is translated, so the file's own line endings survive and a file with no
/// final newline stays without one — the command is a byte filter and would do
/// the same.
pub fn translate_chars(path: &Path, opts: &TranslateOptions) -> Result<String> {
    let from = parse_char_set(&opts.from)?;
    let to = parse_char_set(&opts.to)?;
    let text = crate::text::read_text(path)?.text;

    // Only a translation with somewhere to translate to changes anything, and a
    // repeated character in `from` keeps its last partner, as the command's byte
    // table does.
    let mut translation: HashMap<char, char> = HashMap::new();
    if let (false, Some(&last)) = (opts.delete, to.last()) {
        for (index, &source) in from.iter().enumerate() {
            translation.insert(source, to.get(index).copied().unwrap_or(last));
        }
    }

    let deleted: HashSet<char> = if opts.delete {
        from.iter().copied().collect()
    } else {
        HashSet::new()
    };
    let squeezed: HashSet<char> = if opts.squeeze {
        if !to.is_empty() {
            to.iter().copied().collect()
        } else if opts.delete {
            HashSet::new()
        } else {
            from.iter().copied().collect()
        }
    } else {
        HashSet::new()
    };

    let mut out = String::with_capacity(text.len());
    let mut previous: Option<char> = None;
    for character in text.chars() {
        if deleted.contains(&character) {
            continue;
        }
        let mapped = translation.get(&character).copied().unwrap_or(character);
        if previous == Some(mapped) && squeezed.contains(&mapped) {
            continue;
        }
        out.push(mapped);
        previous = Some(mapped);
    }
    Ok(out)
}

/// The file's lines, split the way the filters split them.
fn lines_of(path: &Path) -> Result<Vec<String>> {
    let text = crate::text::read_text(path)?;
    Ok(text.text.lines().map(ToOwned::to_owned).collect())
}

/// The lines joined back, each one terminated.
///
/// The filters always end their last line, which is why this appends the newline
/// per line instead of joining and adding one at the end: it keeps the empty
/// input empty.
fn join_lines(lines: &[String]) -> String {
    let mut out = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Report the first line that is out of order, as `sort -c` does.
fn check_order(
    path: &Path,
    lines: &[String],
    opts: &SortOptions,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    let mut poller = Poller::new(cancel);
    for (index, pair) in lines.windows(2).enumerate() {
        if poller.step() {
            return Err(cancelled());
        }
        let (previous, current) = (&pair[0], &pair[1]);
        let out_of_order = compare(previous, current, opts) == Ordering::Greater
            || (opts.unique && equal_key(previous, current, opts));
        if out_of_order {
            bail!("{}:{}: disorder: {}", path.display(), index + 2, current);
        }
    }
    Ok(String::new())
}

/// Whether two lines share a key, which is what `unique` collapses on.
///
/// Numbers are compared by value, so `-0` and `0` are one line. That is why
/// `sort -nu` on those two prints one line while a plain `sort -n` prints both,
/// the order between them coming from the last resort instead.
fn equal_key(a: &str, b: &str, opts: &SortOptions) -> bool {
    if opts.numeric {
        leading_number(a) == leading_number(b)
    } else if opts.ignore_case {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// How two lines compare under the sort's key, before the last resort.
fn key_order(a: &str, b: &str, opts: &SortOptions) -> Ordering {
    if opts.numeric {
        value_order(leading_number(a), leading_number(b))
    } else if opts.ignore_case {
        fold_order(a, b)
    } else {
        a.cmp(b)
    }
}

/// Two numbers as the sort sees them: by value, with `-0` and `0` the same.
///
/// This is deliberately not `f64::total_cmp`, which tells the two zeros apart
/// and would order them before the last resort can. The parser cannot produce a
/// NaN — it reads a sign, digits and one point and nothing else — so the equal
/// fallback is never reached; it is there because `partial_cmp` insists on an
/// answer for it.
fn value_order(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// How two lines compare overall: the key, then the whole line as a last
/// resort, then `reverse`.
///
/// The last resort is what makes the order total enough to be reproducible: two
/// lines whose numbers or folded text are equal still come out in one fixed
/// order rather than in whatever order the sort happened to see them.
fn compare(a: &str, b: &str, opts: &SortOptions) -> Ordering {
    let key = key_order(a, b, opts);
    let settled = if key != Ordering::Equal {
        key
    } else if opts.ignore_case {
        fold_order(a, b)
    } else {
        a.cmp(b)
    };
    if opts.reverse {
        settled.reverse()
    } else {
        settled
    }
}

/// Byte order, ignoring the case of `A`-`Z` only.
///
/// Folding just those twenty-six letters is the command family's behaviour and
/// is deliberately not a Unicode fold: a case-insensitive order that also folded
/// `Á` would have to agree on what `Á` folds to, and no two platforms do.
fn fold_order(a: &str, b: &str) -> Ordering {
    let mut left = a.chars();
    let mut right = b.chars();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let (x, y) = (x.to_ascii_lowercase(), y.to_ascii_lowercase());
                if x != y {
                    return x.cmp(&y);
                }
            }
        }
    }
}

/// The number a line starts with, or zero when it does not start with one.
///
/// Leading blanks are skipped, then an optional sign, then digits with at most
/// one decimal point; anything after that is ignored, so `42abc`, ` 42` and
/// `+42.0` are all 42 while `abc`, `-` and `0x10` are 0. `abc` and `-` being
/// equal is not a bug but the command's rule, and the last-resort comparison is
/// what still orders them.
///
/// The value is an `f64`, so a number too long for 53 bits of mantissa is
/// compared approximately and one too large for the exponent becomes infinity;
/// that keeps the sort from having to grow a decimal type for a filter whose
/// purpose is to put `9` before `10`.
fn leading_number(line: &str) -> f64 {
    let text = line.trim_start();
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        end = 1;
    }
    let mut digits = false;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        digits = true;
        end += 1;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            digits = true;
            end += 1;
        }
    }
    if !digits {
        return 0.0;
    }
    text[..end].parse::<f64>().unwrap_or(0.0)
}

/// Whether two lines are one run of [`unique_lines`].
fn same_text(a: &str, b: &str, ignore_case: bool) -> bool {
    if ignore_case {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// A parsed field list: one-based inclusive ranges, `None` meaning "to the end of
/// the line".
struct FieldSelection {
    ranges: Vec<(usize, Option<usize>)>,
}

impl FieldSelection {
    /// Parse the command's field list.
    ///
    /// A part that is empty is an error rather than a skipped field, so `1,,3`
    /// and a trailing comma are refused instead of quietly selecting less than
    /// was asked for.
    fn parse(spec: &str) -> Result<Self> {
        let mut ranges = Vec::with_capacity(spec.matches(',').count() + 1);
        for part in spec.split(',') {
            let part = part.trim();
            if part.is_empty() {
                bail!("invalid range '{spec}'");
            }
            match part.split_once('-') {
                None => {
                    let position = one_based(part, spec)?;
                    ranges.push((position, Some(position)));
                }
                Some((low, high)) => {
                    let (low, high) = (low.trim(), high.trim());
                    if low.is_empty() && high.is_empty() {
                        bail!("invalid range '{spec}'");
                    }
                    let start = if low.is_empty() {
                        1
                    } else {
                        one_based(low, spec)?
                    };
                    let end = if high.is_empty() {
                        None
                    } else {
                        Some(one_based(high, spec)?)
                    };
                    if let Some(last) = end {
                        if last < start {
                            bail!("invalid decreasing range '{spec}'");
                        }
                    }
                    ranges.push((start, end));
                }
            }
        }
        Ok(Self { ranges })
    }

    /// Whether the one-based `position` was picked.
    fn holds(&self, position: usize) -> bool {
        self.ranges
            .iter()
            .any(|&(start, end)| position >= start && end.is_none_or(|last| position <= last))
    }
}

/// One one-based position out of a field list.
fn one_based(text: &str, spec: &str) -> Result<usize> {
    let position = text
        .parse::<usize>()
        .map_err(|_| anyhow::anyhow!("invalid range '{spec}'"))?;
    if position == 0 {
        bail!("fields and positions are numbered from 1: '{spec}'");
    }
    Ok(position)
}

/// Expand a character set: literals plus `x-y` ranges.
///
/// A `-` with nothing after it, or as the first of three characters it cannot
/// range over, stands for itself, so `a-` is two characters and `a-b-c` is a
/// range and then a `-` and a `c`. A range whose end is below its start is an
/// error with the command's wording rather than a silently empty set.
fn parse_char_set(spec: &str) -> Result<Vec<char>> {
    let characters: Vec<char> = spec.chars().collect();
    let mut out = Vec::with_capacity(characters.len());
    let mut index = 0;
    while index < characters.len() {
        let first = characters[index];
        if index + 2 < characters.len() && characters[index + 1] == '-' {
            let last = characters[index + 2];
            if first > last {
                bail!(
                    "range-endpoints of '{first}-{last}' are in reverse collating sequence order"
                );
            }
            out.extend(first..=last);
            index += 3;
        } else {
            out.push(first);
            index += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::PathBuf;

    use tempfile::TempDir;

    /// Write a text fixture and return its path.
    fn write(dir: &TempDir, name: &str, contents: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, contents.as_bytes()).expect("write fixture");
        path
    }

    /// Write a byte fixture and return its path.
    fn write_bytes(dir: &TempDir, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, contents).expect("write fixture");
        path
    }

    /// Options for a plain ascending sort.
    fn ascending() -> SortOptions {
        SortOptions::default()
    }

    // ----------------------------------------------------------------- sort

    #[test]
    fn sorts_in_byte_order_and_leaves_case_alone() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "normal.txt", "banana\napple\ncherry\nApple\n");

        assert_eq!(
            sort_lines(&path, &ascending(), None).expect("sort"),
            "Apple\napple\nbanana\ncherry\n",
            "every upper-case letter sorts before every lower-case one"
        );
    }

    #[test]
    fn reverse_inverts_the_whole_order() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "normal.txt", "banana\napple\ncherry\n");

        let opts = SortOptions {
            reverse: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -r"),
            "cherry\nbanana\napple\n",
        );
    }

    #[test]
    fn unique_keeps_one_of_every_duplicate_line() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "dupes.txt", "x\ny\nx\nx\nz\n");

        let opts = SortOptions {
            unique: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -u"),
            "x\ny\nz\n",
            "sorting brings the two halves of a duplicate run together"
        );
    }

    #[test]
    fn unique_with_numeric_keys_drops_equal_values_not_equal_text() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ties.txt", "1\n1.0\n1\n02\n");

        let opts = SortOptions {
            numeric: true,
            unique: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -nu"),
            "1\n02\n",
            "1, 1.0 and 1 are one number; 02 is another"
        );
    }

    #[test]
    fn numeric_orders_by_the_number_a_line_starts_with() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "num.txt", "10\n9\n-3\n2.5\nabc\n7\n");

        let opts = SortOptions {
            numeric: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -n"),
            "-3\nabc\n2.5\n7\n9\n10\n",
            "a line with no number counts as zero and keeps its place by text"
        );
    }

    #[test]
    fn numeric_reverses_its_last_resort_with_the_rest() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "num.txt", "10\n9\n-3\n2.5\nabc\n7\n");

        let opts = SortOptions {
            numeric: true,
            reverse: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -nr"),
            "10\n9\n7\n2.5\nabc\n-3\n",
        );
    }

    #[test]
    fn numeric_unique_collapses_values_that_share_a_key() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "zero.txt", "0\n-0\n");

        let opts = SortOptions {
            numeric: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -n"),
            "-0\n0\n",
            "both are zero, so the last resort compares the lines and the dash wins"
        );

        let opts = SortOptions {
            numeric: true,
            unique: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -nu"),
            "-0\n",
            "they are one value, so unique keeps only the head of the run"
        );

        // An empty line is zero as well, and the last resort puts it first.
        let path = write(&dir, "blanks.txt", "0\n\n-0\n");
        let opts = SortOptions {
            numeric: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -n"),
            "\n-0\n0\n",
            "a line with no number counts as zero and sorts before the zeros"
        );
    }

    #[test]
    fn ignore_case_folds_ascii_and_keeps_ties_in_file_order() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "case.txt", "B\nb\nA\na\n");

        let opts = SortOptions {
            ignore_case: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -f"),
            "A\na\nB\nb\n",
            "the fold makes b and B equal, and a stable sort keeps B first"
        );

        let opts = SortOptions {
            ignore_case: true,
            unique: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -fu"),
            "A\nB\n",
            "the first spelling of each folded pair survives"
        );
    }

    #[test]
    fn ignore_case_does_not_fold_non_ascii_letters() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "accents.txt", "á\nÁ\na\n");

        let opts = SortOptions {
            ignore_case: true,
            ..ascending()
        };
        assert_eq!(
            sort_lines(&path, &opts, None).expect("sort -f"),
            "a\nÁ\ná\n",
            "Á and á are different lines: only ASCII is folded"
        );
    }

    #[test]
    fn check_accepts_an_ordered_file_and_says_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ordered.txt", "apple\nbanana\ncherry\n");

        let opts = SortOptions {
            check: true,
            ..ascending()
        };
        assert_eq!(sort_lines(&path, &opts, None).expect("sort -c"), "");

        // Equal neighbours are in order; only with `unique` are they a fault.
        let path = write(&dir, "equal.txt", "apple\napple\nbanana\n");
        assert_eq!(sort_lines(&path, &opts, None).expect("sort -c"), "");
        let opts = SortOptions {
            check: true,
            unique: true,
            ..ascending()
        };
        let error = sort_lines(&path, &opts, None).expect_err("duplicate in check mode");
        assert_eq!(
            error.to_string(),
            format!("{}:2: disorder: apple", path.display())
        );
    }

    #[test]
    fn check_reports_the_first_line_that_is_out_of_order() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "unord.txt", "a\nc\nb\nd\n");

        let opts = SortOptions {
            check: true,
            ..ascending()
        };
        let error = sort_lines(&path, &opts, None).expect_err("disordered file");
        assert_eq!(
            error.to_string(),
            format!("{}:3: disorder: b", path.display())
        );

        let opts = SortOptions {
            check: true,
            reverse: true,
            ..ascending()
        };
        let error =
            sort_lines(&path, &opts, None).expect_err("ascending file is disordered backwards");
        assert_eq!(
            error.to_string(),
            format!("{}:2: disorder: c", path.display())
        );
    }

    #[test]
    fn an_empty_file_sorts_to_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "empty.txt", "");

        assert_eq!(sort_lines(&path, &ascending(), None).expect("sort"), "");
        let opts = SortOptions {
            check: true,
            ..ascending()
        };
        assert_eq!(sort_lines(&path, &opts, None).expect("sort -c"), "");
    }

    #[test]
    fn sorting_reports_a_missing_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("absent.txt");

        let error = sort_lines(&path, &ascending(), None).expect_err("missing file");
        let message = error.to_string();
        assert!(message.contains("absent.txt"), "path in message: {message}");
        assert!(
            message.contains("cannot read"),
            "cause in message: {message}"
        );
    }

    #[test]
    fn sorting_refuses_a_binary_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = write_bytes(&dir, "blob.bin", b"abc\0def\n");

        let error = sort_lines(&path, &ascending(), None).expect_err("binary file");
        assert_eq!(
            error.to_string(),
            format!("{} looks like a binary file (8 bytes)", path.display())
        );
    }

    #[test]
    fn vietnamese_lines_sort_by_code_point() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "viet.txt", "Táo\ncam\nChuối\ntáo\n");

        assert_eq!(
            sort_lines(&path, &ascending(), None).expect("sort"),
            "Chuối\nTáo\ncam\ntáo\n",
        );
    }

    #[test]
    fn crlf_lines_are_split_and_reprinted_with_lf() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "crlf.txt", "b\r\na\r\nc\r\n");

        assert_eq!(
            sort_lines(&path, &ascending(), None).expect("sort"),
            "a\nb\nc\n"
        );
    }

    #[test]
    fn a_very_long_single_line_is_one_line() {
        let dir = TempDir::new().expect("temp dir");
        let long = "L".repeat(70_000);
        let path = write(&dir, "long.txt", &format!("{long}\n"));

        assert_eq!(
            sort_lines(&path, &ascending(), None).expect("sort"),
            format!("{long}\n"),
        );
    }

    // ----------------------------------------------------------------- uniq

    #[test]
    fn collapses_adjacent_duplicates_only() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "dupes.txt", "x\nx\ny\nx\nx\nx\n");

        assert_eq!(
            unique_lines(&path, &UniqueOptions::default()).expect("uniq"),
            "x\ny\nx\n",
            "the two runs of x are neither adjacent nor merged"
        );
    }

    #[test]
    fn count_puts_the_run_length_in_seven_columns() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "many.txt", &format!("{}y\n", "x\n".repeat(11)));

        let opts = UniqueOptions {
            count: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -c"),
            "     11 x\n      1 y\n",
        );
    }

    #[test]
    fn only_repeated_keeps_the_runs_that_repeat() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "dupes.txt", "x\nx\ny\nz\nz\nz\n");

        let opts = UniqueOptions {
            only_repeated: true,
            ..UniqueOptions::default()
        };
        assert_eq!(unique_lines(&path, &opts).expect("uniq -d"), "x\nz\n");

        let opts = UniqueOptions {
            only_repeated: true,
            count: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -dc"),
            "      2 x\n      3 z\n",
        );
    }

    #[test]
    fn ignore_case_merges_runs_that_differ_in_ascii_case() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "case.txt", "APPLE\napple\nBanana\nbanana\n");

        let opts = UniqueOptions {
            ignore_case: true,
            count: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -ci"),
            "      2 APPLE\n      2 Banana\n",
            "the first spelling of the run is the one printed"
        );
    }

    #[test]
    fn ignore_case_does_not_merge_non_ascii_letters() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "viet.txt", "Táo\nTáo\nTÁO\nTÁO\n");

        let opts = UniqueOptions {
            ignore_case: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -i"),
            "Táo\nTÁO\n",
            "T and t fold; the accented letters do not, so two runs remain"
        );
    }

    #[test]
    fn vietnamese_lines_are_compared_whole() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "viet.txt", "Chuối\nChuối\ncam\nTáo\n");

        let opts = UniqueOptions {
            count: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -c"),
            "      2 Chuối\n      1 cam\n      1 Táo\n",
        );
    }

    #[test]
    fn an_empty_file_deduplicates_to_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "empty.txt", "");

        assert_eq!(
            unique_lines(&path, &UniqueOptions::default()).expect("uniq"),
            "",
        );
    }

    #[test]
    fn de_duplication_reports_a_missing_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("absent.txt");

        let error = unique_lines(&path, &UniqueOptions::default()).expect_err("missing file");
        assert!(
            error.to_string().contains("absent.txt"),
            "path in message: {error}"
        );
    }

    #[test]
    fn de_duplication_refuses_a_binary_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = write_bytes(&dir, "blob.bin", b"x\n\0y\n");

        let error = unique_lines(&path, &UniqueOptions::default()).expect_err("binary file");
        assert_eq!(
            error.to_string(),
            format!("{} looks like a binary file (5 bytes)", path.display())
        );
    }

    #[test]
    fn crlf_lines_are_one_run_and_lose_their_carriage_returns() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "crlf.txt", "a\r\na\r\nb\r\n");

        let opts = UniqueOptions {
            count: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -c"),
            "      2 a\n      1 b\n",
        );
    }

    #[test]
    fn a_very_long_single_line_is_one_run() {
        let dir = TempDir::new().expect("temp dir");
        let long = "L".repeat(70_000);
        let path = write(&dir, "long.txt", &format!("{long}\n{long}\n"));

        let opts = UniqueOptions {
            count: true,
            ..UniqueOptions::default()
        };
        assert_eq!(
            unique_lines(&path, &opts).expect("uniq -c"),
            format!("      2 {long}\n"),
        );
    }

    // ------------------------------------------------------------------ cut

    /// A column selection over `:` with no other options.
    fn colon(fields: &str) -> ColumnOptions {
        ColumnOptions {
            fields: fields.to_string(),
            delimiter: Some(':'),
            ..ColumnOptions::default()
        }
    }

    #[test]
    fn selects_fields_in_line_order_from_a_list() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b:c:d\n1:2:3\nnodelim\n");

        assert_eq!(
            select_columns(&path, &colon("2,1")).expect("cut -f2,1"),
            "a:b\n1:2\nnodelim\n",
            "the line's order wins over the spec's order"
        );
        assert_eq!(
            select_columns(&path, &colon("1,1,2,2")).expect("cut -f1,1,2,2"),
            "a:b\n1:2\nnodelim\n",
            "a field named twice is printed once"
        );
    }

    #[test]
    fn accepts_open_ended_ranges_and_single_positions() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b:c:d\n");

        assert_eq!(
            select_columns(&path, &colon("1-3")).expect("cut -f1-3"),
            "a:b:c\n"
        );
        assert_eq!(
            select_columns(&path, &colon("3-")).expect("cut -f3-"),
            "c:d\n"
        );
        assert_eq!(
            select_columns(&path, &colon("-2")).expect("cut -f-2"),
            "a:b\n"
        );
        assert_eq!(select_columns(&path, &colon("4")).expect("cut -f4"), "d\n");
        assert_eq!(
            select_columns(&path, &colon("1, 3 ,4")).expect("cut -f1,3,4 with blanks"),
            "a:c:d\n"
        );
    }

    #[test]
    fn positions_past_the_end_select_nothing_but_keep_the_line() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b:c\nx\n");

        assert_eq!(
            select_columns(&path, &colon("9")).expect("cut -f9"),
            "\nx\n",
            "a delimited line with nothing selected is an empty line"
        );
        assert_eq!(
            select_columns(&path, &colon("4-9")).expect("cut -f4-9"),
            "\nx\n"
        );
    }

    #[test]
    fn only_delimited_drops_the_lines_without_the_separator() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b:c\nnodelim\n");

        let opts = ColumnOptions {
            only_delimited: true,
            ..colon("2")
        };
        assert_eq!(select_columns(&path, &opts).expect("cut -s"), "b\n");
    }

    #[test]
    fn complement_prints_the_fields_that_were_not_selected() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b:c:d\nnodelim\n");

        let opts = ColumnOptions {
            complement: true,
            ..colon("2")
        };
        assert_eq!(
            select_columns(&path, &opts).expect("cut --complement"),
            "a:c:d\nnodelim\n",
        );
    }

    #[test]
    fn output_delimiter_replaces_the_separator_between_selected_fields() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b:c\n");

        let opts = ColumnOptions {
            output_delimiter: Some('-'),
            ..colon("1,3")
        };
        assert_eq!(
            select_columns(&path, &opts).expect("cut --output-delimiter"),
            "a-c\n"
        );
    }

    #[test]
    fn whitespace_runs_are_fields_when_no_delimiter_is_given() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ws.txt", "the quick  brown fox\n  spaced\n");

        let opts = ColumnOptions {
            fields: "1,2".to_string(),
            ..ColumnOptions::default()
        };
        assert_eq!(
            select_columns(&path, &opts).expect("fields of words"),
            "the quick\nspaced\n",
            "runs collapse and edges produce no empty fields"
        );

        let opts = ColumnOptions {
            fields: "2-".to_string(),
            output_delimiter: Some(','),
            ..ColumnOptions::default()
        };
        assert_eq!(
            select_columns(&path, &opts).expect("words from two"),
            "quick,brown,fox\n\n",
            "the second line has one word, so it selects nothing and is empty"
        );
    }

    #[test]
    fn vietnamese_fields_are_selected_whole() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "vcols.txt", "Táo:cam:Chuối\n");

        assert_eq!(
            select_columns(&path, &colon("3,1")).expect("cut -f3,1"),
            "Táo:Chuối\n",
            "a delimiter is a byte but a field can end anywhere, never mid-character"
        );
    }

    #[test]
    fn a_bad_field_list_is_an_error_not_a_panic() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cols.txt", "a:b\n");

        let cases = [
            ("", "invalid range ''"),
            ("abc", "invalid range 'abc'"),
            ("1,,3", "invalid range '1,,3'"),
            ("-", "invalid range '-'"),
            ("0", "fields and positions are numbered from 1: '0'"),
            ("0-2", "fields and positions are numbered from 1: '0-2'"),
            ("3-2", "invalid decreasing range '3-2'"),
            ("1,4-2", "invalid decreasing range '1,4-2'"),
            ("1--3", "invalid range '1--3'"),
        ];
        for (spec, expected) in cases {
            let error = select_columns(&path, &colon(spec)).expect_err(spec);
            assert_eq!(error.to_string(), expected, "spec {spec:?}");
        }
    }

    #[test]
    fn an_empty_file_selects_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "empty.txt", "");

        assert_eq!(select_columns(&path, &colon("1")).expect("cut"), "");
    }

    #[test]
    fn column_selection_reports_a_missing_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("absent.txt");

        let error = select_columns(&path, &colon("1")).expect_err("missing file");
        assert!(
            error.to_string().contains("absent.txt"),
            "path in message: {error}"
        );
    }

    #[test]
    fn column_selection_refuses_a_binary_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = write_bytes(&dir, "blob.bin", b"a:\0b\n");

        let error = select_columns(&path, &colon("1")).expect_err("binary file");
        assert_eq!(
            error.to_string(),
            format!("{} looks like a binary file (5 bytes)", path.display())
        );
    }

    #[test]
    fn crlf_lines_lose_their_carriage_returns() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "crlf.txt", "a:b\r\nc:d\r\n");

        assert_eq!(select_columns(&path, &colon("2")).expect("cut"), "b\nd\n");
    }

    #[test]
    fn a_very_long_single_line_keeps_every_field() {
        let dir = TempDir::new().expect("temp dir");
        let long = "L".repeat(70_000);
        let path = write(&dir, "long.txt", &format!("first:{long}\n"));

        assert_eq!(
            select_columns(&path, &colon("2")).expect("cut"),
            format!("{long}\n"),
        );
    }

    // ------------------------------------------------------------------- tr

    /// A translation with everything else off.
    fn translate(from: &str, to: &str) -> TranslateOptions {
        TranslateOptions {
            from: from.to_string(),
            to: to.to_string(),
            ..TranslateOptions::default()
        }
    }

    #[test]
    fn translates_literals_and_ranges() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "banana\ncherry\n");

        assert_eq!(
            translate_chars(&path, &translate("a-z", "A-Z")).expect("tr a-z A-Z"),
            "BANANA\nCHERRY\n",
        );
        assert_eq!(
            translate_chars(&path, &translate("bn", "xy")).expect("tr bn xy"),
            "xayaya\ncherry\n",
        );
        assert_eq!(
            translate_chars(&path, &translate("a-c", "X-Z")).expect("tr a-c X-Z"),
            "YXnXnX\nZherry\n",
        );
    }

    #[test]
    fn a_shorter_to_is_padded_with_its_last_character() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "abcdef\n");

        assert_eq!(
            translate_chars(&path, &translate("a-e", "XZ")).expect("tr a-e XZ"),
            "XZZZZf\n",
            "the two given characters, then Z for everything else"
        );
        assert_eq!(
            translate_chars(&path, &translate("a-c", "X")).expect("tr a-c X"),
            "XXXdef\n",
        );
    }

    #[test]
    fn delete_removes_the_characters_of_from() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "banana\ncherry\n");

        let opts = TranslateOptions {
            delete: true,
            ..translate("an", "ignored")
        };
        assert_eq!(
            translate_chars(&path, &opts).expect("tr -d an"),
            "b\ncherry\n",
            "to is not used for anything but squeezing while deleting"
        );
    }

    #[test]
    fn squeeze_collapses_runs_of_a_translated_character() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "aaab\ncc  d\n");

        let opts = TranslateOptions {
            squeeze: true,
            ..translate("a-c", "")
        };
        assert_eq!(
            translate_chars(&path, &opts).expect("tr -s a-c"),
            "ab\nc  d\n",
            "with no to, the squeezed set is from, and a space is not in it"
        );

        let opts = TranslateOptions {
            squeeze: true,
            ..translate("ab", "xy")
        };
        assert_eq!(
            translate_chars(&path, &opts).expect("tr -s ab xy"),
            "xy\ncc  d\n",
            "with a to, the squeezed set is to, so the run of x becomes one"
        );
    }

    #[test]
    fn delete_and_squeeze_together_delete_from_and_squeeze_to() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "banana\nberry\n");

        let opts = TranslateOptions {
            delete: true,
            squeeze: true,
            ..translate("aeiou", "n")
        };
        assert_eq!(
            translate_chars(&path, &opts).expect("tr -ds aeiou n"),
            "bn\nbrry\n",
            "the vowels go, and the three n they leave behind become one"
        );
    }

    #[test]
    fn vietnamese_characters_translate_whole() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "viet.txt", "Táâåo\nChuối\n");

        assert_eq!(
            translate_chars(&path, &translate("á", "a")).expect("tr á a"),
            "Taâåo\nChuối\n",
            "one character in, one character out: no half of a character survives"
        );
        assert_eq!(
            translate_chars(&path, &translate("á-ã", "X")).expect("tr with a non-ascii range"),
            "TXXåo\nChuối\n",
            "a range is a run of characters, so its endpoints may be accented"
        );
    }

    #[test]
    fn a_reversed_range_is_a_bad_argument() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "abc\n");

        let error = translate_chars(&path, &translate("c-a", "x")).expect_err("reversed range");
        assert_eq!(
            error.to_string(),
            "range-endpoints of 'c-a' are in reverse collating sequence order"
        );

        let error = translate_chars(&path, &translate("a", "z-y")).expect_err("reversed target");
        assert_eq!(
            error.to_string(),
            "range-endpoints of 'z-y' are in reverse collating sequence order"
        );
    }

    #[test]
    fn an_empty_file_translates_to_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "empty.txt", "");

        assert_eq!(
            translate_chars(&path, &translate("a-z", "A-Z")).expect("tr"),
            "",
        );
    }

    #[test]
    fn translation_reports_a_missing_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("absent.txt");

        let error = translate_chars(&path, &translate("a-z", "A-Z")).expect_err("missing file");
        assert!(
            error.to_string().contains("absent.txt"),
            "path in message: {error}"
        );
    }

    #[test]
    fn translation_refuses_a_binary_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = write_bytes(&dir, "blob.bin", b"a\0b");

        let error = translate_chars(&path, &translate("a", "b")).expect_err("binary file");
        assert_eq!(
            error.to_string(),
            format!("{} looks like a binary file (3 bytes)", path.display())
        );
    }

    #[test]
    fn crlf_and_a_missing_final_newline_are_left_alone() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "crlf.txt", "ab\r\ncd\r\nef");

        assert_eq!(
            translate_chars(&path, &translate("a-f", "a-f")).expect("tr"),
            "ab\r\ncd\r\nef",
            "the whole text is translated, so the line endings are untouched"
        );
        let path = write(&dir, "nonl.txt", "abc");
        assert_eq!(
            translate_chars(&path, &translate("a-z", "A-Z")).expect("tr"),
            "ABC",
            "no newline is invented"
        );
    }

    #[test]
    fn a_very_long_single_line_is_translated_whole() {
        let dir = TempDir::new().expect("temp dir");
        let long = "L".repeat(70_000);
        let path = write(&dir, "long.txt", &format!("{long}\n"));

        assert_eq!(
            translate_chars(&path, &translate("L", "M")).expect("tr L M"),
            format!("{}\n", "M".repeat(70_000)),
        );
    }

    #[test]
    fn an_empty_set_translates_and_squeezes_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "text.txt", "aaab\n");

        assert_eq!(
            translate_chars(&path, &translate("", "X")).expect("tr '' X"),
            "aaab\n",
        );
        let opts = TranslateOptions {
            squeeze: true,
            ..translate("", "")
        };
        assert_eq!(
            translate_chars(&path, &opts).expect("tr -s '' ''"),
            "aaab\n"
        );
    }

    // ---- the turn's cancel flag, and the sort's own permutation ----------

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
    fn a_stopped_sort_answers_cancelled() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "lines.txt", "bravo\nalpha\ncharlie\n");
        let flag = stopped_flag();

        assert_eq!(
            sort_lines(&path, &ascending(), Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );

        // Check mode polls too, once per pair it compares.
        let checking = SortOptions {
            check: true,
            ..SortOptions::default()
        };
        assert_eq!(
            sort_lines(&path, &checking, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_sort_stops_when_the_flag_is_set_from_another_thread() {
        let dir = TempDir::new().expect("temp dir");
        let body: String = (0..400_000usize)
            .map(|line| format!("{:06}\n", (line * 7919) % 1_000_003))
            .collect();
        let path = write(&dir, "big.txt", &body);

        let flag = flag_set_elsewhere();
        let error = sort_lines(&path, &ascending(), Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }

    #[test]
    fn sorting_in_runs_is_the_permutation_one_stable_sort_makes() {
        // More lines than one run, with repeats, so the merge path is what this
        // covers and the tie-break between equal keys has to survive it.
        let count = SORT_RUN + 500;
        let mut lines: Vec<String> = (0..count)
            .map(|line| format!("{}", (line * 7919) % 1_000))
            .collect();
        let opts = ascending();
        let mut expected = lines.clone();
        expected.sort_by(|a, b| compare(a, b, &opts));

        sort_stably(&mut lines, &opts, None).expect("sort");

        assert_eq!(lines, expected, "the runs and the merges lost the order");
    }
}
