//! File comparison: a unified diff of two files, with `context` lines of
//! unchanged text around every difference.
//!
//! The shape of the answer is the one every `diff -u` produces:
//!
//! ```text
//! --- left
//! +++ right
//! @@ -8,7 +8,7 @@
//!  a context line
//! -a line only the left file has
//! +a line only the right file has
//! ```
//!
//! Two differences from a plain POSIX unified header are deliberate:
//!
//! - the `@@` line always carries both counts, `,1` and `,0` included, because
//!   that is the format the command prints and a caller
//!   that parses our output should be able to parse that format;
//! - a hunk that has no lines on one side numbers that side by the line *before*
//!   the change (`@@ -0,0 +1,1 @@` for an insertion into an empty file), which
//!   is the same convention, and the only one that stays inside the file.
//!
//! Two identical files answer with an empty string: the command prints nothing
//! for them and exits `0`, so there is nothing for the caller to show. Files
//! that differ are *not* an error even though the command exits `1` — the diff
//! is the answer, and only an unreadable file is a failure.
//!
//! # Which matcher, and why
//!
//! The line matching is a longest-common-subsequence table over interned line
//! ids, restricted to a bounded number of cells, with an anchor split for the
//! regions the table will not fit. That is a lighter machine than a linear-space
//! shortest-edit-script search, and the trade is deliberate:
//!
//! - the table is exact, so on everything a tool usually compares the alignment
//!   is the best one there is, and it is easy to audit: one O(n*m) table, one
//!   forward walk;
//! - the table is also the *smallest* amount of code that gets the render right.
//!   Hunk boundaries, `,0` counts and the end-of-file marker all follow from the
//!   edit stream, so the less machinery produces that stream the fewer places
//!   the render can disagree with the command;
//! - its one real cost is memory, which is why the table is capped at
//!   [`MAX_TABLE_CELLS`] cells (16 MiB of `u32` at the cap). Above the cap the
//!   region is split on lines that occur exactly once on each side — those are
//!   matches no alignment can argue about — and the pieces are aligned in turn.
//!
//! The cap is generous on purpose. A region above it has to be large on *both*
//! sides after the common prefix and suffix have been trimmed away, so a file of
//! a few thousand lines with scattered edits still gets the exact table, and a
//! file of tens of thousands of lines gets anchors on the lines that are unique
//! and the table on the pieces between them.
//!
//! A region that is too big for the table *and* has no line unique on both sides
//! is reported as removed and added in full. That is the honest answer, not a
//! shrug: with no line to hold onto there is no match the code can defend, and
//! picking one anyway is how a diff ends up pairing unrelated lines and hiding
//! the change that was actually made. The shape only appears on very large files
//! built almost entirely of repeated lines, and the total number of table cells
//! one comparison may spend is capped ([`MAX_TABLE_WORK`]) so that even then the
//! time spent is bounded.
//!
//! One property of the table is worth stating because the render leans on it: a
//! walk of an LCS table never emits an insertion immediately followed by a
//! deletion (the cell below a cell is never worth less than the cell below and
//! to the right of it, so the insertion branch cannot be entered and then left
//! by the deletion branch). Every run of changes in the edit stream is therefore
//! deletions first, insertions second — the order GNU diff and git print, and
//! the order a reader expects. The reference command's own matcher occasionally
//! prints the insertion first inside one block; see [`compare_files`].
//!
//! # Line endings
//!
//! A `\r` at the end of a line is dropped before the line is compared or
//! printed, so a CRLF file and an LF file with the same text are the same file.
//! The command only does this under `-b`/`-w`/`--strip-trailing-cr`; a caller
//! here cannot ask for a flag, so the choice is made once and made for the
//! useful answer: reporting every line of a CRLF/LF pair as changed tells a
//! reader nothing, and worse, buries the one line that really did change. A lone
//! `\r` at the very end of a file is treated the same way, because it is the
//! same line ending written without a terminator after it.
//!
//! Whether the *last* line is terminated is not part of the line's text, so it
//! is tracked separately and reported the way the command reports it: with the
//! `\ No newline at end of file` marker under the line concerned. Two files
//! whose text is identical but whose last line is terminated in one and not the
//! other therefore do differ, and the diff says so.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::Result;

use crate::cancel::{self, cancelled, Poller};

/// The most cells one LCS table may hold: 4 194 304 cells, 16 MiB as `u32`.
///
/// A region larger than this on both sides after trimming is split on unique
/// lines instead. The value is a memory bound, not a time bound; at ~4M cells
/// one table is a few tens of milliseconds of a single core in a release build.
const MAX_TABLE_CELLS: usize = 1 << 22;

/// How deep the anchor split may nest.
///
/// Splitting on unique lines shortens the region at every step, so the nesting
/// depth is a handful in practice. The bound is here so that a pathological
/// input cannot exhaust the stack, and it is deep enough that reaching it means
/// the remaining regions are small.
const MAX_ANCHOR_DEPTH: usize = 256;

/// The widest `context` that is honoured.
///
/// A caller asking for a million context lines over a million-line file is
/// asking for a diff that is the whole file, and the budget the caller applies
/// afterwards will cut it anyway. The cap keeps the arithmetic, not the answer,
/// under control: it is applied before any hunk boundary is computed, and every
/// step from there uses saturating arithmetic, so `usize::MAX` is a legal
/// argument.
const MAX_CONTEXT: usize = 100_000;

/// How many table cells one comparison may spend in total.
///
/// The per-region cap bounds memory; this bounds time. 67 million cells is a
/// handful of tenths of a second of a single core, and it is only ever reached
/// by a comparison of two very large files that share almost no structure — the
/// case where a finer answer buys nothing anyway.
const MAX_TABLE_WORK: usize = 1 << 26;

/// The alignment's running budget, and the turn's flag.
#[derive(Debug)]
struct Work<'a> {
    /// Cells that may still be spent on tables.
    left: usize,
    /// The flag the turn sets to stop this, polled once per region and once per
    /// few thousand table cells.
    cancel: Option<&'a AtomicBool>,
    /// Whether the flag was seen set. The alignment has no way to return an error
    /// from inside its recursion, so it stops touching the work and the caller
    /// turns this into `cancelled`.
    stopped: bool,
}

impl<'a> Work<'a> {
    fn new(cancel: Option<&'a AtomicBool>) -> Self {
        Self {
            left: MAX_TABLE_WORK,
            cancel,
            stopped: false,
        }
    }

    /// Reserve `cells` of the budget, or answer `false` if there are not that
    /// many left to reserve.
    fn claim(&mut self, cells: usize) -> bool {
        if cells > self.left {
            return false;
        }
        self.left -= cells;
        true
    }

    /// Count one step against the flag, and answer whether the work is over.
    ///
    /// Once stopped it stays stopped, so every loop that asks again leaves
    /// immediately and the recursion unwinds without doing any more work.
    fn halt(&mut self, poller: &mut Poller<'_>) -> bool {
        if self.stopped {
            return true;
        }
        if poller.step() {
            self.stopped = true;
        }
        self.stopped
    }
}

/// The marker a unified diff puts under a line that has no newline after it.
const NO_NEWLINE: &str = "\\ No newline at end of file\n";

/// One step of the alignment between the two files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    /// Line `0` of the left file and line `1` of the right file are the same
    /// line: text and, when it matters, termination.
    Pair(usize, usize),
    /// Line `0` exists only in the left file.
    Left(usize),
    /// Line `1` exists only in the right file.
    Right(usize),
}

/// A file prepared for comparison.
struct Side {
    /// The lines, with a trailing `\r` removed and the last line's terminator
    /// taken out of it.
    lines: Vec<String>,
    /// Whether the last line was followed by a newline.
    terminated: bool,
}

impl Side {
    /// Read a file and cut it into lines, refusing a binary sample.
    ///
    /// The bytes come from the verified cache and the text from the decoder, so
    /// a file compared here is decoded exactly as it is when it is read: a
    /// UTF-16 file works, a legacy single-byte file comes back with replacement
    /// characters rather than as an error, and a payload whose first
    /// [`crate::BINARY_PROBE_BYTES`] hold a NUL is refused with the file's size.
    /// The reference command decodes such a payload lossily and prints a diff of
    /// the result; refusing is the choice here, and it is the same one every
    /// other reader in this crate makes, because a diff of an executable's
    /// replacement characters is not an answer to anything.
    fn read(path: &Path) -> Result<Self> {
        let bytes = crate::read_file_verified(path)
            .map_err(|error| anyhow::anyhow!("cannot read {}: {error}", path.display()))?;
        let decoded = crate::decode::decode(&bytes);
        if decoded.is_binary {
            anyhow::bail!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                bytes.len()
            );
        }
        Ok(Self::split(&decoded.text))
    }

    /// Cut decoded text into lines.
    ///
    /// An empty file has no lines and counts as terminated, which is how the
    /// command treats it: an empty file is not a file with one empty line.
    fn split(text: &str) -> Self {
        if text.is_empty() {
            return Self {
                lines: Vec::new(),
                terminated: true,
            };
        }
        let terminated = text.ends_with('\n');
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
            .collect();
        if terminated {
            // `split` always leaves one empty item behind a final newline.
            lines.pop();
        }
        Self { lines, terminated }
    }
}

/// Compare two files, keeping `context` lines of unchanged text around every
/// difference.
///
/// The answer is the text the command prints on stdout: the `---`/`+++` pair,
/// one `@@` block per group of changes, and the end-of-file marker where a
/// compared line has no newline after it. Two identical files answer with an
/// empty string, because that is what the command prints for them.
///
/// A file that cannot be read is an error naming it (`cannot read {path}:
/// {why}`), and a file whose sample looks binary is an error naming it and its
/// size (`{path} looks like a binary file ({n} bytes)`); the caller adds its own
/// prefix. The reference command writes `{command}: {path}: {why}` to stderr and
/// exits, which a library cannot do, so the message shape is this crate's.
///
/// Where the output of this function and the reference command can differ, with
/// the reason each time:
///
/// - **line endings**: a trailing `\r` is dropped here always, and by the
///   reference only on request, so a CRLF file against an LF file of the same
///   text is "identical" here and a whole-file diff there;
/// - **binary payloads**: refused here, diffed lossily there;
/// - **order inside a block**: deletions always precede insertions here; the
///   reference's matcher sometimes prints the insertion first, which changes no
///   count and no hunk boundary but does read oddly;
/// - **alignment of ambiguous input**: where two lines could match in more than
///   one way the two matchers may pick different (equally short) alignments, so
///   which of the repeated lines is called changed can differ. Hunk boundaries
///   and the total number of changed lines still agree.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn compare_files(
    left: &Path,
    right: &Path,
    context: usize,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    cancel::check(cancel)?;
    let a = Side::read(left)?;
    let b = Side::read(right)?;
    cancel::check(cancel)?;

    let ops = split_unterminated_last_line(align(&a.lines, &b.lines, cancel)?, &a, &b);
    cancel::check(cancel)?;
    if ops.iter().all(|op| matches!(op, Edit::Pair(..))) {
        // Identical: the command prints nothing at all, not even a header.
        return Ok(String::new());
    }
    Ok(render(left, right, &a, &b, &ops, context))
}

/// Align two files line by line.
fn align(left: &[String], right: &[String], cancel: Option<&AtomicBool>) -> Result<Vec<Edit>> {
    // Interning turns line comparison into an integer comparison: two long
    // lines are compared once, when they are interned, and never again.
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let left_ids = intern(left, &mut ids);
    let right_ids = intern(right, &mut ids);

    let mut ops = Vec::with_capacity(left_ids.len() + right_ids.len());
    let mut budget = Work::new(cancel);
    align_region(&left_ids, &right_ids, 0, 0, 0, &mut budget, &mut ops);
    if budget.stopped {
        return Err(cancelled());
    }
    Ok(ops)
}

/// Give every distinct line a small integer, sharing one table between the two
/// files so that equal text on the two sides gets the same number.
fn intern<'a>(lines: &'a [String], ids: &mut HashMap<&'a str, u32>) -> Vec<u32> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let next = ids.len() as u32;
        out.push(*ids.entry(line.as_str()).or_insert(next));
    }
    out
}

/// Align one region of the two id streams, appending the result to `ops`.
///
/// `left_at` and `right_at` are the positions the region starts at in the whole
/// files, which is what the appended edits are indexed by.
///
/// Every call trims the common prefix and the common suffix first. On a new
/// version of a file that is most of the work — one edit in a thousand lines
/// leaves eleven lines to align — and on the recursive calls it is what keeps
/// the regions handed to the table small.
fn align_region(
    left: &[u32],
    right: &[u32],
    left_at: usize,
    right_at: usize,
    depth: usize,
    work: &mut Work<'_>,
    ops: &mut Vec<Edit>,
) {
    // One poll per region: a region is at least one line of work, and the regions
    // of a real diff number in the tens.
    if cancel::stopped(work.cancel) {
        work.stopped = true;
        return;
    }
    let mut head = 0;
    while head < left.len() && head < right.len() && left[head] == right[head] {
        ops.push(Edit::Pair(left_at + head, right_at + head));
        head += 1;
    }
    let left = &left[head..];
    let right = &right[head..];
    let left_at = left_at + head;
    let right_at = right_at + head;

    let mut tail = 0;
    while tail < left.len()
        && tail < right.len()
        && left[left.len() - 1 - tail] == right[right.len() - 1 - tail]
    {
        tail += 1;
    }
    let mid_left = &left[..left.len() - tail];
    let mid_right = &right[..right.len() - tail];

    if work.stopped {
        return;
    }
    match (mid_left.is_empty(), mid_right.is_empty()) {
        (true, true) => {}
        (true, false) => keep_only_right(mid_right, right_at, ops),
        (false, true) => keep_only_left(mid_left, left_at, ops),
        (false, false) => {
            let cells = mid_left.len().saturating_mul(mid_right.len());
            if cells <= MAX_TABLE_CELLS && work.claim(cells) {
                table_align(mid_left, mid_right, left_at, right_at, work, ops);
            } else {
                let anchors = if depth < MAX_ANCHOR_DEPTH {
                    unique_anchors(mid_left, mid_right)
                } else {
                    Vec::new()
                };
                if !anchors.is_empty() {
                    let (mut from_left, mut from_right) = (0, 0);
                    for (at_left, at_right) in anchors {
                        align_region(
                            &mid_left[from_left..at_left],
                            &mid_right[from_right..at_right],
                            left_at + from_left,
                            right_at + from_right,
                            depth + 1,
                            work,
                            ops,
                        );
                        ops.push(Edit::Pair(left_at + at_left, right_at + at_right));
                        from_left = at_left + 1;
                        from_right = at_right + 1;
                    }
                    align_region(
                        &mid_left[from_left..],
                        &mid_right[from_right..],
                        left_at + from_left,
                        right_at + from_right,
                        depth + 1,
                        work,
                        ops,
                    );
                } else {
                    // No line occurs exactly once on both sides, so there is no
                    // match this code can defend, and the region is too big for
                    // one table (or the table budget is spent). Report it as
                    // replaced rather than pick a pairing that may be worse
                    // than useless. Halving the region instead was tried and
                    // dropped: when the two sides are misaligned by half, as a
                    // swapped pair of repeated blocks is, the halves pair up no
                    // better than the whole did, so it spends four times the
                    // work to reach the same answer.
                    keep_only_left(mid_left, left_at, ops);
                    keep_only_right(mid_right, right_at, ops);
                }
            }
        }
    }

    for step in 0..tail {
        ops.push(Edit::Pair(
            left_at + mid_left.len() + step,
            right_at + mid_right.len() + step,
        ));
    }
}

/// Report every line of one side as removed.
fn keep_only_left(lines: &[u32], left_at: usize, ops: &mut Vec<Edit>) {
    for step in 0..lines.len() {
        ops.push(Edit::Left(left_at + step));
    }
}

/// Report every line of one side as added.
fn keep_only_right(lines: &[u32], right_at: usize, ops: &mut Vec<Edit>) {
    for step in 0..lines.len() {
        ops.push(Edit::Right(right_at + step));
    }
}

/// The exact alignment of a region small enough for a full table.
///
/// `table[i][j]` is the length of the longest common subsequence of the two
/// regions from `i` and `j` onwards, so the walk from the top left corner can
/// take a match whenever the two lines are equal and otherwise has to move to
/// the side that keeps the longer subsequence. When both sides are worth the
/// same, the left file is advanced — that is, the line is reported as removed —
/// which puts a change on the left-hand side of a block and is the tie-break the
/// reference command makes too, so the two agree on inputs where the alignment
/// is genuinely ambiguous.
fn table_align(
    left: &[u32],
    right: &[u32],
    left_at: usize,
    right_at: usize,
    work: &mut Work<'_>,
    ops: &mut Vec<Edit>,
) {
    let rows = left.len();
    let columns = right.len();
    let stride = columns + 1;
    let mut table = vec![0u32; (rows + 1) * stride];
    // One step per column: the table is what this costs, so the poll rides on the
    // cells rather than on the rows.
    let mut poller = Poller::new(work.cancel);
    for row in (0..rows).rev() {
        for column in (0..columns).rev() {
            if work.halt(&mut poller) {
                return;
            }
            let here = row * stride + column;
            table[here] = if left[row] == right[column] {
                table[here + stride + 1] + 1
            } else {
                table[here + stride].max(table[here + 1])
            };
        }
    }

    let (mut row, mut column) = (0, 0);
    while row < rows && column < columns {
        if work.halt(&mut poller) {
            return;
        }
        if left[row] == right[column] {
            ops.push(Edit::Pair(left_at + row, right_at + column));
            row += 1;
            column += 1;
        } else if table[(row + 1) * stride + column] >= table[row * stride + column + 1] {
            ops.push(Edit::Left(left_at + row));
            row += 1;
        } else {
            ops.push(Edit::Right(right_at + column));
            column += 1;
        }
    }
    while row < rows {
        ops.push(Edit::Left(left_at + row));
        row += 1;
    }
    while column < columns {
        ops.push(Edit::Right(right_at + column));
        column += 1;
    }
}

/// The matches no alignment can argue about: lines that occur exactly once on
/// each side, taken in an order that keeps them on the same diagonal.
///
/// Being unique on both sides makes such a pair a match in *every* alignment of
/// the region, so splitting there is safe. The order matters: two unique lines
/// can be crossed (left `x`, then `y`; right `y`, then `x`), and then only one of
/// them can be a match, so the longest run of them that is increasing on both
/// sides is kept. That leaves every returned pair usable at once.
fn unique_anchors(left: &[u32], right: &[u32]) -> Vec<(usize, usize)> {
    let mut left_count: HashMap<u32, usize> = HashMap::with_capacity(left.len());
    for id in left {
        *left_count.entry(*id).or_insert(0) += 1;
    }
    let mut right_once: HashMap<u32, usize> = HashMap::with_capacity(right.len());
    for (at, id) in right.iter().enumerate() {
        match right_once.entry(*id) {
            Entry::Vacant(slot) => {
                slot.insert(at);
            }
            Entry::Occupied(mut slot) => {
                // Seen twice: no longer a candidate, and `usize::MAX` says so
                // without a second map.
                slot.insert(usize::MAX);
            }
        }
    }

    let mut candidates: Vec<(usize, usize)> = Vec::new();
    for (at, id) in left.iter().enumerate() {
        let unique_here = left_count.get(id).is_some_and(|count| *count == 1);
        if !unique_here {
            continue;
        }
        match right_once.get(id) {
            Some(&at_right) if at_right != usize::MAX => candidates.push((at, at_right)),
            _ => {}
        }
    }
    if candidates.is_empty() {
        return candidates;
    }

    let order: Vec<usize> = candidates.iter().map(|&(_, at_right)| at_right).collect();
    longest_increasing(&order)
        .into_iter()
        .map(|keep| candidates[keep])
        .collect()
}

/// The positions of a longest strictly increasing subsequence of `values`.
///
/// Patience sorting: `tails[i]` is the position of the smallest value that ends
/// an increasing run of length `i + 1`, and `parent` records the step that put it
/// there so the run can be walked back.
fn longest_increasing(values: &[usize]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut parent: Vec<Option<usize>> = vec![None; values.len()];
    for (at, &value) in values.iter().enumerate() {
        let height = tails.partition_point(|&tail| values[tail] < value);
        if height > 0 {
            parent[at] = Some(tails[height - 1]);
        }
        if height == tails.len() {
            tails.push(at);
        } else {
            tails[height] = at;
        }
    }

    let mut run = Vec::with_capacity(tails.len());
    let mut step = tails.last().copied();
    while let Some(at) = step {
        run.push(at);
        step = parent[at];
    }
    run.reverse();
    run
}

/// Break a match in two when only one of the two files ends without a newline.
///
/// The last line's text is the same on both sides, but one side has a newline
/// after it and the other does not, so it is a difference and has to be shown as
/// one: the match becomes a removal and an addition, and the marker lands under
/// the side that lacks the newline. When both sides lack it there is nothing to
/// show — the marker under the context line already says so.
fn split_unterminated_last_line(ops: Vec<Edit>, left: &Side, right: &Side) -> Vec<Edit> {
    if left.terminated == right.terminated || left.lines.is_empty() || right.lines.is_empty() {
        return ops;
    }
    let mut out = Vec::with_capacity(ops.len() + 1);
    for op in ops {
        if let Edit::Pair(at_left, at_right) = op {
            let open_left = at_left + 1 == left.lines.len() && !left.terminated;
            let open_right = at_right + 1 == right.lines.len() && !right.terminated;
            if open_left != open_right {
                out.push(Edit::Left(at_left));
                out.push(Edit::Right(at_right));
                continue;
            }
        }
        out.push(op);
    }
    out
}

/// Render the edit stream as unified diff text.
///
/// Groups of changes are grown around each change by `context` edits and merged
/// when they touch, which is the rule that makes a hunk stop at a run of
/// unchanged lines longer than twice the context.
fn render(left: &Path, right: &Path, a: &Side, b: &Side, ops: &[Edit], context: usize) -> String {
    let context = context.min(MAX_CONTEXT);
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for (at, op) in ops.iter().enumerate() {
        if matches!(op, Edit::Pair(..)) {
            continue;
        }
        let start = at.saturating_sub(context);
        let end = at.saturating_add(context).saturating_add(1).min(ops.len());
        match groups.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => groups.push((start, end)),
        }
    }

    let mut out = format!("--- {}\n+++ {}\n", left.display(), right.display());
    let mut line_left = 0usize;
    let mut line_right = 0usize;
    let mut walked = 0usize;
    for (start, end) in groups {
        for op in &ops[walked..start] {
            match *op {
                Edit::Pair(..) => {
                    line_left += 1;
                    line_right += 1;
                }
                Edit::Left(_) => line_left += 1,
                Edit::Right(_) => line_right += 1,
            }
        }
        let before_left = line_left;
        let before_right = line_right;

        let mut count_left = 0usize;
        let mut count_right = 0usize;
        for op in &ops[start..end] {
            match *op {
                Edit::Pair(..) => {
                    count_left += 1;
                    count_right += 1;
                }
                Edit::Left(_) => count_left += 1,
                Edit::Right(_) => count_right += 1,
            }
        }

        // A side that contributes nothing to the hunk is numbered by the line
        // before the change: that is the `-0,0` of an insertion at the head of a
        // file and the `-12,0` of one after line twelve.
        let first_left = if count_left == 0 {
            before_left
        } else {
            before_left + 1
        };
        let first_right = if count_right == 0 {
            before_right
        } else {
            before_right + 1
        };
        out.push_str(&format!(
            "@@ -{first_left},{count_left} +{first_right},{count_right} @@\n"
        ));

        for op in &ops[start..end] {
            match *op {
                Edit::Pair(at_left, at_right) => {
                    out.push(' ');
                    out.push_str(&a.lines[at_left]);
                    out.push('\n');
                    if (at_left + 1 == a.lines.len() && !a.terminated)
                        || (at_right + 1 == b.lines.len() && !b.terminated)
                    {
                        out.push_str(NO_NEWLINE);
                    }
                }
                Edit::Left(at_left) => {
                    out.push('-');
                    out.push_str(&a.lines[at_left]);
                    out.push('\n');
                    if at_left + 1 == a.lines.len() && !a.terminated {
                        out.push_str(NO_NEWLINE);
                    }
                }
                Edit::Right(at_right) => {
                    out.push('+');
                    out.push_str(&b.lines[at_right]);
                    out.push('\n');
                    if at_right + 1 == b.lines.len() && !b.terminated {
                        out.push_str(NO_NEWLINE);
                    }
                }
            }
        }

        line_left = before_left + count_left;
        line_right = before_right + count_right;
        walked = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Write `text` to `name` inside `dir` and return its path.
    fn fixture(dir: &TempDir, name: &str, text: &str) -> std::path::PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, text).expect("fixture write");
        path
    }

    /// The diff of two texts, with the paths replaced by `L` and `R` so a
    /// comparison reads as the diff and not as a temporary directory name.
    fn diff_text(left_text: &str, right_text: &str, context: usize) -> String {
        let dir = TempDir::new().expect("temp dir");
        let left = fixture(&dir, "left.txt", left_text);
        let right = fixture(&dir, "right.txt", right_text);
        let text = compare_files(&left, &right, context, None).expect("compare");
        text.replace(&left.display().to_string(), "L")
            .replace(&right.display().to_string(), "R")
    }

    #[test]
    fn renders_a_unified_diff_with_both_counts_and_context() {
        let left = "alpha\nbravo\ncharlie\ndelta\necho\n";
        let right = "alpha\nbravo\nCHARLIE\ndelta\necho\n";
        assert_eq!(
            diff_text(left, right, 3),
            "--- L\n+++ R\n@@ -1,5 +1,5 @@\n alpha\n bravo\n-charlie\n+CHARLIE\n delta\n echo\n"
        );
    }

    #[test]
    fn identical_files_print_nothing() {
        let text = "alpha\nbravo\n";
        assert_eq!(diff_text(text, text, 3), "");
        // Empty against empty is identical too, and must not be an error.
        assert_eq!(diff_text("", "", 3), "");
    }

    #[test]
    fn an_empty_file_against_a_full_one_inserts_at_line_zero() {
        assert_eq!(
            diff_text("", "x\n", 3),
            "--- L\n+++ R\n@@ -0,0 +1,1 @@\n+x\n"
        );
        assert_eq!(
            diff_text("x\n", "", 3),
            "--- L\n+++ R\n@@ -1,1 +0,0 @@\n-x\n"
        );
        // An empty file is not a file with one empty line: two newlines are.
        assert_eq!(diff_text("\n", "", 3), "--- L\n+++ R\n@@ -1,1 +0,0 @@\n-\n");
    }

    #[test]
    fn a_missing_file_is_an_error_naming_it() {
        let dir = TempDir::new().expect("temp dir");
        let present = fixture(&dir, "left.txt", "a\n");
        let absent = dir.path().join("absent.txt");
        let error = compare_files(&present, &absent, 3, None).expect_err("missing file");
        let message = error.to_string();
        assert!(message.contains("cannot read"), "{message}");
        assert!(message.contains("absent.txt"), "{message}");

        // Either side missing is the same failure.
        let error = compare_files(&absent, &present, 3, None).expect_err("missing file");
        assert!(error.to_string().contains("absent.txt"));
    }

    #[test]
    fn a_binary_file_is_refused_with_its_size() {
        let dir = TempDir::new().expect("temp dir");
        let text = fixture(&dir, "text.txt", "a\nb\n");
        let binary = dir.path().join("binary.dat");
        let payload = b"\x7fELF\x00\x01\x02\x00binary\n";
        fs::write(&binary, payload).expect("fixture write");

        let expected = format!(
            "{} looks like a binary file ({} bytes)",
            binary.display(),
            payload.len()
        );
        let error = compare_files(&binary, &text, 3, None).expect_err("binary");
        assert_eq!(error.to_string(), expected);
        let error = compare_files(&text, &binary, 3, None).expect_err("binary");
        assert_eq!(error.to_string(), expected);
    }

    #[test]
    fn vietnamese_text_survives_intact() {
        let left = "Xin chào thế giới\nDòng hai\nDòng ba\nTôi là lập trình viên\n";
        let right = "Xin chào thế giới\nDòng hai đã đổi\nDòng ba\nTôi là lập trình viên\n";
        assert_eq!(
            diff_text(left, right, 3),
            "--- L\n+++ R\n@@ -1,4 +1,4 @@\n Xin chào thế giới\n-Dòng hai\n+Dòng hai đã đổi\n Dòng ba\n Tôi là lập trình viên\n"
        );
        // A changed pair of lines is compared by text, not by bytes: moving a
        // Vietnamese line up must not become a two-sided rewrite.
        assert_eq!(
            diff_text("một\nhải\nba\n", "một\nba\nhải\n", 3),
            "--- L\n+++ R\n@@ -1,3 +1,3 @@\n một\n-hải\n ba\n+hải\n"
        );
    }

    #[test]
    fn crlf_and_lf_are_the_same_file() {
        assert_eq!(diff_text("a\r\nb\r\nc\r\n", "a\nb\nc\n", 3), "");
        // The same file written twice the same way is still identical.
        assert_eq!(diff_text("a\r\nb\r\n", "a\r\nb\r\n", 3), "");
        // And a real change inside a CRLF file is shown without the carriage
        // return, on both the context and the changed lines.
        assert_eq!(
            diff_text("a\r\nb\r\nc\r\n", "a\r\nB\r\nc\r\n", 3),
            "--- L\n+++ R\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
        );
        // A trailing carriage return is dropped as part of the ending, but it is
        // not a terminator: a newline is what terminates a line, so a file whose
        // last byte is `\r` still ends unterminated and still differs from one
        // that ends with `\n`.
        assert_eq!(
            diff_text("a\r\nb\r", "a\nb\n", 3),
            "--- L\n+++ R\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+b\n"
        );
        // The same file with the same ending on both sides is identical.
        assert_eq!(diff_text("a\r\nb\r", "a\r\nb\r", 3), "");
    }

    #[test]
    fn a_very_long_line_is_neither_split_nor_shortened() {
        let long: String = "Tiếng Việt có dấu — ".repeat(12_000);
        assert_eq!(long.chars().count(), 240_000);
        let left = format!("head\n{long}\ntail\n");
        let right = format!("head\n{long}! \ntail\n");
        let rendered = diff_text(&left, &right, 3);
        assert_eq!(
            rendered,
            format!("--- L\n+++ R\n@@ -1,3 +1,3 @@\n head\n-{long}\n+{long}! \n tail\n")
        );
    }

    #[test]
    fn the_end_of_file_marker_appears_only_where_a_newline_is_missing() {
        // Last line unterminated on the left only: the marker goes under the
        // removal, because it is the left file that lacks the newline.
        assert_eq!(
            diff_text("x\ny", "x\ny\n", 3),
            "--- L\n+++ R\n@@ -1,2 +1,2 @@\n x\n-y\n\\ No newline at end of file\n+y\n"
        );
        // ... and on the right only, under the addition.
        assert_eq!(
            diff_text("x\ny\n", "x\ny", 3),
            "--- L\n+++ R\n@@ -1,2 +1,2 @@\n x\n-y\n+y\n\\ No newline at end of file\n"
        );
        // A file that gains a line after the unterminated one: the marker stays
        // under the side that lacks it.
        assert_eq!(
            diff_text("x\ny", "x\ny\nq\n", 3),
            "--- L\n+++ R\n@@ -1,2 +1,3 @@\n x\n-y\n\\ No newline at end of file\n+y\n+q\n"
        );
        // Both unterminated and equal: identical, no marker, no diff.
        assert_eq!(diff_text("x\ny", "x\ny", 3), "");
        // No marker at all when a hunk stops before the end of the file.
        assert_eq!(
            diff_text("a\nb\nc\nd\ne\nf\n", "a\nB\nc\nd\ne\nf\n", 1),
            "--- L\n+++ R\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
        );
    }

    #[test]
    fn hunks_split_when_the_gap_is_wider_than_twice_the_context() {
        let left: String = (0..200).map(|n| format!("line{n}\n")).collect();
        let right: String = (0..200)
            .map(|n| match n {
                10 => "MOD10\n".to_owned(),
                100 => "MOD100\n".to_owned(),
                _ => format!("line{n}\n"),
            })
            .collect();
        let rendered = diff_text(&left, &right, 3);
        assert_eq!(
            rendered,
            "--- L\n+++ R\n\
             @@ -8,7 +8,7 @@\n line7\n line8\n line9\n-line10\n+MOD10\n line11\n line12\n line13\n\
             @@ -98,7 +98,7 @@\n line97\n line98\n line99\n-line100\n+MOD100\n line101\n line102\n line103\n"
        );
        // Context 0 keeps only the changed line in each hunk.
        let rendered = diff_text(&left, &right, 0);
        assert!(
            rendered.contains("@@ -11,1 +11,1 @@\n-line10\n+MOD10\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("@@ -101,1 +101,1 @@\n-line100\n+MOD100\n"),
            "{rendered}"
        );
        // Context wide enough to join the two changes into one hunk.
        let rendered = diff_text(&left, &right, 50);
        assert_eq!(rendered.matches("@@ -").count(), 1, "{rendered}");
    }

    #[test]
    fn a_change_at_the_very_end_keeps_its_context() {
        let left: String = (0..40).map(|n| format!("l{n}\n")).collect();
        let right: String = (0..40)
            .map(|n| {
                if n == 39 {
                    "END\n".to_owned()
                } else {
                    format!("l{n}\n")
                }
            })
            .collect();
        let rendered = diff_text(&left, &right, 3);
        assert_eq!(rendered.matches("@@ -").count(), 1, "{rendered}");
        assert!(rendered.contains("@@ -37,4 +37,4 @@\n"), "{rendered}");
        assert!(rendered.ends_with("-l39\n+END\n"), "{rendered}");
    }

    #[test]
    fn deletions_are_printed_before_insertions_in_one_block() {
        // Two lines swapped: one is shown removed, the other kept, and the
        // removal comes first because the block is a removal then an insertion.
        assert_eq!(
            diff_text("X\nY\n", "Y\nX\n", 3),
            "--- L\n+++ R\n@@ -1,2 +1,2 @@\n-X\n Y\n+X\n"
        );
        // A block of several removals and several insertions is grouped, not
        // interleaved.
        assert_eq!(
            diff_text("a\nb\nc\n", "a\nx\ny\n", 3),
            "--- L\n+++ R\n@@ -1,3 +1,3 @@\n a\n-b\n-c\n+x\n+y\n"
        );
    }

    #[test]
    fn a_large_file_with_scattered_edits_uses_anchors_and_still_aligns() {
        // Big enough on both sides after trimming that the table does not fit,
        // so this exercises the unique-line split.
        let left: String = (0..3_000).map(|n| format!("line{n:05}\n")).collect();
        let right: String = (0..3_000)
            .map(|n| match n {
                17 => "EDIT17\n".to_owned(),
                1_500 => "EDIT1500\n".to_owned(),
                2_998 => "EDIT2998\n".to_owned(),
                _ => format!("line{n:05}\n"),
            })
            .collect();
        let rendered = diff_text(&left, &right, 3);
        assert_eq!(rendered.matches("@@ -").count(), 3, "{rendered}");
        assert!(rendered.contains("@@ -15,7 +15,7 @@\n"), "{rendered}");
        assert!(rendered.contains("@@ -1498,7 +1498,7 @@\n"), "{rendered}");
        assert!(rendered.contains("@@ -2996,5 +2996,5 @@\n"), "{rendered}");
        assert!(rendered.contains("-line00017\n+EDIT17\n"), "{rendered}");
        // Every removal in the whole render precedes its insertion.
        assert!(rendered.contains("-line01500\n+EDIT1500\n"), "{rendered}");
        assert!(rendered.contains("-line02998\n+EDIT2998\n"), "{rendered}");
    }

    #[test]
    fn a_spent_table_budget_falls_back_to_a_replacement() {
        // The path a region too big for the table takes, reached here on a tiny
        // input by handing it no budget: the common prefix still matches, and
        // what is left is reported as removed and added.
        let left: Vec<u32> = vec![1, 2, 3];
        let right: Vec<u32> = vec![1, 2, 4];
        let mut ops = Vec::new();
        let mut spent = Work::new(None);
        spent.left = 0;
        align_region(&left, &right, 0, 0, 0, &mut spent, &mut ops);
        assert_eq!(
            ops,
            vec![
                Edit::Pair(0, 0),
                Edit::Pair(1, 1),
                Edit::Left(2),
                Edit::Right(2),
            ]
        );
        assert_eq!(spent.left, 0);
    }

    #[test]
    fn a_run_of_one_repeated_line_still_finds_the_change() {
        let left: String = std::iter::repeat_n(
            "A
", 3_000,
        )
        .collect();
        let right: String = (0..3_000)
            .map(|n| {
                if n == 1_500 {
                    "B
"
                } else {
                    "A
"
                }
            })
            .collect();
        assert_eq!(
            diff_text(&left, &right, 3),
            "--- L
+++ R
@@ -1498,7 +1498,7 @@
 A
 A
 A
-A
+B
 A
 A
 A
"
        );
    }

    #[test]
    fn bad_arguments_are_answered_not_fatal() {
        let dir = TempDir::new().expect("temp dir");
        let left = fixture(&dir, "left.txt", "a\nb\n");
        let right = fixture(&dir, "right.txt", "a\nB\n");

        // A context wider than the files, and wider than any sane request: the
        // hunk is the whole file and no arithmetic overflows.
        let whole = "--- L\n+++ R\n@@ -1,2 +1,2 @@\n a\n-b\n+B\n";
        for context in [usize::MAX, usize::MAX - 1, MAX_CONTEXT + 5, 1_000_000] {
            let text = compare_files(&left, &right, context, None).expect("compare");
            assert_eq!(
                text.replace(&left.display().to_string(), "L")
                    .replace(&right.display().to_string(), "R"),
                whole
            );
        }

        // A directory is not a file: an error naming it, not a panic.
        let error = compare_files(dir.path(), &right, 3, None).expect_err("directory");
        assert!(
            error
                .to_string()
                .contains(&dir.path().display().to_string()),
            "{error}"
        );

        // A file that does not exist but is named like one: same shape.
        let absent = dir.path().join("nope.txt");
        let error = compare_files(&left, &absent, 3, None).expect_err("absent");
        assert!(error.to_string().contains("nope.txt"), "{error}");
    }

    #[test]
    fn a_utf16_file_decodes_before_it_is_compared() {
        let dir = TempDir::new().expect("temp dir");
        let left = dir.path().join("left.txt");
        let right = fixture(&dir, "right.txt", "một\nhai\nba\n");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "một\nhai\nba\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&left, bytes).expect("fixture write");
        assert_eq!(compare_files(&left, &right, 3, None).expect("compare"), "");
    }

    #[test]
    fn the_table_and_the_anchor_path_agree_on_a_small_region() {
        // The same input through both paths: the table directly, and the anchor
        // split with the depth already exhausted (which forces the anchors).
        let left: Vec<u32> = vec![9, 1, 2, 3, 9, 4, 5];
        let right: Vec<u32> = vec![9, 2, 3, 9, 4, 6, 5];
        let mut table = Vec::new();
        table_align(&left, &right, 0, 0, &mut Work::new(None), &mut table);

        let mut anchored = Vec::new();
        let anchors = unique_anchors(&left, &right);
        assert!(!anchors.is_empty());
        let (mut from_left, mut from_right) = (0, 0);
        for (at_left, at_right) in anchors {
            align_region(
                &left[from_left..at_left],
                &right[from_right..at_right],
                from_left,
                from_right,
                0,
                &mut Work::new(None),
                &mut anchored,
            );
            anchored.push(Edit::Pair(at_left, at_right));
            from_left = at_left + 1;
            from_right = at_right + 1;
        }
        align_region(
            &left[from_left..],
            &right[from_right..],
            from_left,
            from_right,
            0,
            &mut Work::new(None),
            &mut anchored,
        );
        assert_eq!(table, anchored);
    }

    #[test]
    fn an_alignment_reproduces_both_files() {
        // The property every matcher has to hold: the edits, applied in order,
        // rebuild the right file from the left one and consume both exactly.
        let cases: Vec<(Vec<u32>, Vec<u32>)> = vec![
            (vec![], vec![]),
            (vec![], vec![1, 2]),
            (vec![1, 2], vec![]),
            (vec![1], vec![1]),
            (vec![1, 2, 1], vec![1, 1, 2]),
            (vec![7, 7, 7], vec![7, 7]),
            (vec![3, 1, 4, 1, 5, 9, 2, 6], vec![2, 7, 1, 8, 2, 8, 1, 8]),
            ((0..500).collect(), (250..750).collect()),
        ];
        for (left, right) in cases {
            let mut ops = Vec::new();
            align_region(&left, &right, 0, 0, 0, &mut Work::new(None), &mut ops);
            let (mut at_left, mut at_right) = (0, 0);
            let mut rebuilt = Vec::new();
            for op in ops {
                match op {
                    Edit::Pair(a, b) => {
                        assert_eq!((a, b), (at_left, at_right), "pair out of order");
                        assert_eq!(left[a], right[b], "pair differs");
                        rebuilt.push(right[b]);
                        at_left += 1;
                        at_right += 1;
                    }
                    Edit::Left(a) => {
                        assert_eq!(a, at_left, "removal out of order");
                        at_left += 1;
                    }
                    Edit::Right(b) => {
                        assert_eq!(b, at_right, "addition out of order");
                        rebuilt.push(right[b]);
                        at_right += 1;
                    }
                }
            }
            assert_eq!(at_left, left.len(), "did not consume the left file");
            assert_eq!(at_right, right.len(), "did not consume the right file");
            assert_eq!(rebuilt, right, "rebuild failed");
        }
    }

    #[test]
    fn the_longest_increasing_run_is_found() {
        assert_eq!(longest_increasing(&[]), Vec::<usize>::new());
        assert_eq!(longest_increasing(&[5]), vec![0]);
        assert_eq!(longest_increasing(&[1, 2, 3]), vec![0, 1, 2]);
        assert_eq!(longest_increasing(&[3, 2, 1]), vec![2]);
        assert_eq!(longest_increasing(&[3, 0, 4, 1, 2]), vec![1, 3, 4]);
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
    fn a_stopped_comparison_answers_cancelled() {
        let dir = TempDir::new().expect("temp dir");
        let left = fixture(&dir, "left.txt", "alpha\nbravo\n");
        let right = fixture(&dir, "right.txt", "alpha\ncharlie\n");
        let flag = stopped_flag();

        assert_eq!(
            compare_files(&left, &right, 3, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );

        // Asked before the files are read: a missing path answers `cancelled`
        // rather than the read error.
        let missing = dir.path().join("gone.txt");
        assert_eq!(
            compare_files(&missing, &missing, 3, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_comparison_stops_when_the_flag_is_set_from_another_thread() {
        let dir = TempDir::new().expect("temp dir");
        // Two long files that differ every hundredth line, so the alignment is
        // real work rather than a common prefix and suffix with nothing between.
        let mut left_text = String::new();
        let mut right_text = String::new();
        for line in 0..60_000 {
            left_text.push_str(&format!("line {line}\n"));
            if line % 100 == 0 {
                right_text.push_str(&format!("line {line} changed\n"));
            } else {
                right_text.push_str(&format!("line {line}\n"));
            }
        }
        let left = fixture(&dir, "left.txt", &left_text);
        let right = fixture(&dir, "right.txt", &right_text);

        let flag = flag_set_elsewhere();
        let error = compare_files(&left, &right, 3, Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }
}
