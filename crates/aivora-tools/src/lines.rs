//! read_lines, read_start, read_end, read_numbered and count_file: the
//! line-addressed read-only tools.
//!
//! `aivora-exec` does the reading: one verified cached read, one decoder, the
//! byte windows of a file's two ends, the line ranges, the numbered formatter
//! and the counters. What is left here is what the model sees of that — the
//! `path` and range arguments, the `==> path:a-b (of n) <==` banners, the
//! `N: text` numbers, the blank line between chunks, the `is empty` answer and
//! the in-band account of what the shared budget in `budget.rs` had to cut.
//!
//! `read_lines` budgets the *content* it prints, not its decorated output:
//! banners and separators are paid for out of the output budget but never
//! charged against the lines and bytes it reports, so the in-band notice is an
//! honest account of the file text the model actually received.

use crate::budget;
use crate::text::read_text;
use serde_json::Value;
use std::path::Path;

/// How many lines `read_start` / `read_end` print when the caller gives no count.
const DEFAULT_LINES: usize = 10;

/// Bytes of the output budget `read_lines` holds back so the notice that
/// explains a cut always fits, however long its numbers get.
const READ_LINES_NOTICE_BYTES: usize = 400;

/// Bytes reserved inside a single content line for the marker that
/// says the line itself was cut.
const READ_LINES_CUT_MARKER_BYTES: usize = 80;

/// Read the given 1-based, inclusive line ranges of a file.
///
/// One call may carry several ranges; they print in the order given,
/// each with a `==> path:start-end (of total) <==` banner and one
/// blank line between consecutive chunks. `total` in a banner is
/// always the file's line count, never the size of the selection.
///
/// This is the way to read a middle section of a large file, or
/// several separate parts of it in one call, without pulling the whole
/// file into the context; use `read_start` / `read_end` for the two
/// ends and `read_numbered` when the exact line numbers are not known
/// yet.
///
/// The banner always prints the range the rules computed, never the
/// raw request: start is at least 1, end is clamped to the file's last
/// line, and a reversed range has its end raised to start. `aivora-exec`
/// resolves a range that way, and `lib.rs::validate` refuses `start < 1`
/// and `end < start` before this function runs; neither layer should be
/// changed to match the other. When start is past the last line the banner
/// is printed alone, with `, past EOF` inside the parenthetical —
/// `{start: 9, end: 20}` on a 3-line file prints `==> f.txt:9-9 (of 3, past
/// EOF) <==`, not `9-20`.
///
/// The budget is spent on content, not on the decorated output: every
/// printed `N: text` line is charged against `budget::MAX_BYTES` /
/// `budget::MAX_LINES` (with room held back for the notice), while
/// banners and separators are charged only against the output itself.
/// A line whose own bytes do not fit is cut on a char boundary and
/// marked, so a minified one-line `.js` never comes back empty. When
/// the budget runs out the tool appends its own notice saying how many
/// of the selected lines were shown and how many bytes of *file text*
/// reached the model — the text alone, with no `N: ` prefixes, no cut
/// markers and no banners, so its figure is the same number the
/// `[line cut: N of M bytes]` marker prints. That notice never counts
/// a banner or a separator as a line.
pub(crate) fn read_lines(
    args: &Value,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> anyhow::Result<String> {
    let path = path_arg(args, "read_lines")?;
    // The empty-file courtesy comes from the file's metadata, so the file is not
    // read twice: the crate's range reader below reads it once and already
    // refuses a binary sample with the same message and number this tool used to
    // produce. A missing file is refused in the wording this tool has always
    // used — `cannot read {path}: {cause}` — whichever call finds it missing.
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => return Ok(empty(path)),
        Ok(_) => {}
        Err(e) => anyhow::bail!("read_lines: cannot read {path}: {e}"),
    }
    let ranges: Vec<aivora_exec::RangeRequest> = ranges_items(args)?
        .into_iter()
        .map(|(start, end)| aivora_exec::RangeRequest { start, end })
        .collect();
    let chunks = aivora_exec::read_lines(Path::new(path), &ranges, cancel)
        .map_err(|e| anyhow::anyhow!("read_lines: {e}"))?;

    // `out` is what the model reads; the counters below keep two
    // separate ledgers: every line of output (banners, separators,
    // decorations) for the caps, and the file text alone — a line's
    // text without its `N: ` prefix or its cut marker — for the notice.
    let mut out = String::new();
    let mut out_lines = 0usize;
    let mut content_lines = 0usize;
    let mut content_bytes = 0usize;
    let mut selected_lines = 0usize;
    let mut selected_bytes = 0usize;
    // (line number, bytes of the line shown, bytes in the whole line).
    let mut cut: Option<(usize, usize, usize)> = None;
    let mut exhausted = false;
    let mut printed_chunks = 0usize;

    for chunk in chunks {
        let banner = format!(
            "==> {path}:{}-{} (of {}{}) <==\n",
            chunk.start,
            chunk.end,
            chunk.total,
            if chunk.past_eof { ", past EOF" } else { "" }
        );

        // A banner costs output but no content budget, so a request for
        // many tiny ranges cannot spend the budget on banners. It is
        // still dropped once the output itself is nearly full, and only
        // while there is room left for the notice and one content line.
        let separator = if printed_chunks > 0 { 1 } else { 0 };
        let banner_fits = out.len() + separator + banner.len() + READ_LINES_NOTICE_BYTES
            <= budget::MAX_BYTES
            && out_lines + separator + 3 <= budget::MAX_LINES;
        if !exhausted {
            if banner_fits {
                if separator == 1 {
                    out.push('\n');
                    out_lines += 1;
                }
                out.push_str(&banner);
                out_lines += 1;
                printed_chunks += 1;
            } else {
                // No room for another banner: nothing more will print,
                // but the rest of the selection is still counted below.
                exhausted = true;
            }
        }

        if chunk.past_eof {
            continue;
        }

        for (offset, line) in chunk.lines.iter().enumerate() {
            let n = chunk.start + offset;
            let rendered_len = digits(n) + 2 + line.len() + 1;
            selected_lines += 1;
            selected_bytes += line.len();
            if exhausted {
                continue; // count the rest of the selection, print none of it
            }
            // Room for this line and for the notice that may follow it?
            let fits = out.len() + rendered_len + READ_LINES_NOTICE_BYTES <= budget::MAX_BYTES
                && out_lines + 2 <= budget::MAX_LINES;
            if fits {
                out.push_str(&format!("{n}: {line}\n"));
                content_lines += 1;
                content_bytes += line.len();
                out_lines += 1;
                continue;
            }
            // One line longer than the whole remaining budget must not
            // make the answer empty: keep a prefix of it, cut on a char
            // boundary so no character comes back halved, and say so.
            if out_lines + 2 <= budget::MAX_LINES {
                let prefix = format!("{n}: ");
                let room = budget::MAX_BYTES
                    .saturating_sub(READ_LINES_NOTICE_BYTES)
                    .saturating_sub(out.len())
                    .saturating_sub(prefix.len() + 1 + READ_LINES_CUT_MARKER_BYTES);
                if room > 0 {
                    let shown = budget::cut_bytes(line, room);
                    if !shown.is_empty() {
                        let marker =
                            format!("...[line cut: {} of {} bytes]", shown.len(), line.len());
                        let rendered = format!("{prefix}{shown}{marker}\n");
                        content_bytes += shown.len();
                        content_lines += 1;
                        out_lines += 1;
                        out.push_str(&rendered);
                        cut = Some((n, shown.len(), line.len()));
                    }
                }
            }
            exhausted = true;
        }
    }

    if exhausted {
        let cut_note = match cut {
            Some((n, shown, line_bytes)) => {
                format!(" line {n} alone is {line_bytes} bytes, so it was cut after {shown};")
            }
            None => String::new(),
        };
        out.push_str(&format!(
            "[read_lines: showed {content_lines} of {selected_lines} selected lines \
             ({content_bytes} of {selected_bytes} text bytes) before the budget ran out;{cut_note} \
             Ask for a narrower range or fewer ranges to see the rest.]"
        ));
    }
    Ok(out)
}

/// Read the first `lines` lines of a file (default 10).
///
/// Plain text: no numbers, no banner. Asking for more lines than the
/// file holds prints the whole file; asking for 0 prints nothing.
/// This is the tool for the top of a file — its imports, its banner
/// comment, its first definitions — when the rest is not needed.
pub(crate) fn read_start(args: &Value) -> anyhow::Result<String> {
    let path = path_arg(args, "read_start")?;
    let want = lines_arg(args, "read_start")?;
    // One window answers both questions: an empty file has no first line
    // either, and `lines: 0` on a file with content prints nothing.
    let out = window_text(path, "read_start", want.max(1), Window::Start)?;
    if out.is_empty() {
        return Ok(empty(path));
    }
    let out = if want == 0 { String::new() } else { out };
    Ok(budget::truncate_head(
        &out,
        "Ask for fewer lines, then use read_lines for a later part of the file.",
    ))
}

/// Read the last `lines` lines of a file (default 10).
///
/// Same output shape as `read_start`, counted from the end of the file.
/// This is the tool for the newest part of a file — the last entries of
/// a log, the most recent test failures — when only the end matters.
pub(crate) fn read_end(args: &Value) -> anyhow::Result<String> {
    let path = path_arg(args, "read_end")?;
    let want = lines_arg(args, "read_end")?;
    // One window answers both questions: an empty file has no first line
    // either, and `lines: 0` on a file with content prints nothing.
    let out = window_text(path, "read_end", want.max(1), Window::End)?;
    if out.is_empty() {
        return Ok(empty(path));
    }
    let out = if want == 0 { String::new() } else { out };
    Ok(budget::truncate_head(
        &out,
        "Ask for fewer lines, then use read_lines for an earlier part of the file.",
    ))
}

/// Number every line of a file and print it with those numbers.
///
/// Blank lines are numbered too, and the number is right aligned in
/// six columns followed by a TAB, so line numbers stay guessable and
/// the text keeps its own columns. Use it to learn exact line numbers
/// before a `read_lines` call, instead of guessing at a range.
pub(crate) fn read_numbered(args: &Value) -> anyhow::Result<String> {
    let path = path_arg(args, "read_numbered")?;
    let text = read_text(path, "read_numbered")?;
    if text.is_empty() {
        return Ok(empty(path));
    }
    let out = aivora_exec::read_numbered(&text, 6, "\t", 1, true);
    Ok(budget::truncate_head(
        &out,
        "Read only the range you need instead of numbering the whole file.",
    ))
}

/// Count a file's lines, words and bytes.
///
/// One line, no content: the cheap way to decide whether a file needs
/// `read_lines` or `read_file`, and the answer to "how big is this file?"
/// without copying any of it into the context. Bytes are the file's own,
/// and chars are the scalars of its decoded text, so a file with
/// diacritics (or any non-ASCII) has fewer chars than bytes — that is
/// what tells the model a file is not the size its byte count
/// suggests.
///
/// An empty file reports its zeroes rather than the `is empty`
/// courtesy the printing tools give: from a counting tool, `0 lines,
/// 0 words, 0 bytes, 0 chars` is the answer, and a sentence about
/// emptiness would cost the model a second call to learn nothing.
///
/// The crate counts the file's newlines, as `wc -l` does. This tool
/// counts a final line with no terminator as well, the way every other
/// reader here numbers it, so it prints the crate's count plus the one
/// it reports for such a line.
pub(crate) fn count_file(args: &Value) -> anyhow::Result<String> {
    let path = path_arg(args, "count_file")?;
    // The crate's counter decides about a binary sample itself, with the same
    // message and the same size, so the file is opened once.
    let counts =
        aivora_exec::count_file(Path::new(path)).map_err(|e| anyhow::anyhow!("count_file: {e}"))?;
    let lines = counts.lines + usize::from(counts.bytes > 0 && !counts.ends_with_newline);
    Ok(format!(
        "{path}: {lines} lines, {} words, {} bytes, {} chars",
        counts.words, counts.bytes, counts.chars
    ))
}

// ---------------------------------------------------------------------
// Shared plumbing for the five tools.

/// Which end of the file a window is taken from.
#[derive(Clone, Copy)]
enum Window {
    Start,
    End,
}

/// One end of a file, printed the way these tools always have: the crate
/// reads the byte window (no decoding, no newline normalisation) and the
/// window is decoded and printed here as LF-terminated lines with their
/// carriage returns dropped. A window always ends on a line boundary, so
/// decoding it cannot halve a character. A window the crate's decoder calls
/// binary is refused rather than printed.
fn window_text(path: &str, tool: &str, want: usize, window: Window) -> anyhow::Result<String> {
    let bytes = match window {
        Window::Start => aivora_exec::read_start(Path::new(path), want),
        Window::End => aivora_exec::read_end(Path::new(path), want),
    }
    .map_err(|e| anyhow::anyhow!("{tool}: {e}"))?;
    // One decode answers both questions: what the window says, and whether it is
    // text at all. Nothing is read or decoded a second time.
    let decoded = aivora_exec::decode(&bytes);
    if decoded.is_binary {
        anyhow::bail!(
            "{tool}: {path} looks like a binary file ({} bytes)",
            bytes.len()
        );
    }
    let mut out = String::new();
    for line in decoded.text.lines() {
        out.push_str(line.strip_suffix('\r').unwrap_or(line));
        out.push('\n');
    }
    Ok(out)
}

/// The tool's answer for a file with no content, the same courtesy
/// `read_file` gives: not an error, and not an empty string the model
/// would have to interpret.
fn empty(path: &str) -> String {
    format!("{path} is empty")
}

/// Safe after `validate`: `path` is a non-empty string.
fn path_arg<'a>(args: &'a Value, tool: &str) -> anyhow::Result<&'a str> {
    match args.get("path").and_then(|v| v.as_str()) {
        Some(path) if !path.is_empty() => Ok(path),
        _ => anyhow::bail!("{tool}: missing path argument"),
    }
}

/// The optional `lines` count of `read_start` / `read_end`, defaulting to 10.
fn lines_arg(args: &Value, tool: &str) -> anyhow::Result<usize> {
    match args.get("lines") {
        None | Some(Value::Null) => Ok(DEFAULT_LINES),
        Some(v) => match v.as_u64() {
            Some(n) => Ok(to_usize(n)),
            None => anyhow::bail!("{tool}: lines must be a non-negative integer"),
        },
    }
}

/// The `ranges` array of `read_lines` as plain numbers, in the order the
/// caller gave it: a one-based start and an optional inclusive end.
fn ranges_items(args: &Value) -> anyhow::Result<Vec<(usize, Option<usize>)>> {
    let items = args
        .get("ranges")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            anyhow::anyhow!("read_lines: ranges must be an array of {{start, end}} objects")
        })?;
    if items.is_empty() {
        anyhow::bail!("read_lines: ranges must not be empty");
    }
    let mut ranges = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let start = match item.get("start").and_then(|v| v.as_u64()) {
            Some(n) => n,
            None => anyhow::bail!("read_lines: ranges[{i}].start must be a non-negative integer"),
        };
        let end = match item.get("end") {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_u64() {
                Some(n) => Some(n),
                None => anyhow::bail!("read_lines: ranges[{i}].end must be a non-negative integer"),
            },
        };
        ranges.push((to_usize(start), end.map(to_usize)));
    }
    Ok(ranges)
}

/// Split text into lines the way these tools used to, before the crate took
/// the line kernels over: a final line without a trailing newline is a line,
/// a trailing newline does not open an extra empty one, and every line comes
/// back with its carriage return dropped.
///
/// `aivora_exec` splits lines with the same model, so the shipped tools no
/// longer do it themselves; this exists for the unit test that pins the model
/// and is compiled only for tests.
#[cfg(test)]
fn split_lines(text: &str) -> Vec<&str> {
    fn strip_cr(line: &str) -> &str {
        line.strip_suffix('\r').unwrap_or(line)
    }
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').map(strip_cr).collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

/// A line number as `usize`, saturating instead of wrapping on a
/// platform where `usize` is narrower than the JSON integer.
fn to_usize(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// Decimal width of `n`: the byte length of the number in a `N: text`
/// line, so the caller can measure a rendered line before building it.
fn digits(n: usize) -> usize {
    let mut n = n;
    let mut width = 1;
    while n >= 10 {
        n /= 10;
        width += 1;
    }
    width
}

#[cfg(test)]
mod tests {
    use super::{budget, count_file, read_end, read_numbered, read_start, split_lines};
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// One of the five tools under test, as the dispatcher calls it.
    type ToolFn = fn(&Value) -> anyhow::Result<String>;

    /// `read_lines` the way the dispatcher calls it for a turn that is not asking
    /// anything to stop, which is what a tool under test needs.
    fn read_lines(args: &Value) -> anyhow::Result<String> {
        super::read_lines(args, None)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aivora-lines-{}-{}-{}",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Write `body` to `name` under `dir` and return the file's path.
    fn write(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path.to_string_lossy().to_string()
    }

    fn run(tool: ToolFn, args: Value) -> String {
        tool(&args).unwrap_or_else(|e| panic!("tool failed: {e:#}"))
    }

    fn err(tool: ToolFn, args: Value) -> String {
        match tool(&args) {
            Ok(out) => panic!("tool should have failed, got: {out}"),
            Err(e) => format!("{e:#}"),
        }
    }

    /// `line 1\nline 2\n...line n\n`.
    fn numbered_body(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    /// `{name}.dat` with a NUL byte in it, as read_text refuses.
    fn binary(dir: &Path) -> String {
        let path = dir.join("bin.dat");
        std::fs::write(&path, [0x7f, b'E', b'L', b'F', 0, 1, 2]).unwrap();
        path.to_string_lossy().to_string()
    }

    fn missing(dir: &Path) -> String {
        dir.join("nope.txt").to_string_lossy().to_string()
    }

    // ------------------------------------------------------------- read_lines

    #[test]
    fn read_lines_prints_one_range_with_banner_and_numbers() {
        let dir = temp_dir("read_lines-one");
        let file = write(&dir, "a.txt", "one\ntwo\nthree\nfour\nfive\n");
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 2, "end": 3}]}),
        );
        assert_eq!(
            out,
            format!("==> {file}:2-3 (of 5) <==\n2: two\n3: three\n")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_lines_prints_two_ranges_with_one_blank_line_between() {
        let dir = temp_dir("read_lines-two");
        let file = write(&dir, "a.txt", "one\ntwo\nthree\nfour\nfive\n");
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 1, "end": 1}, {"start": 3, "end": 4}]}),
        );
        assert_eq!(
            out,
            format!(
                "==> {file}:1-1 (of 5) <==\n1: one\n\n\
                 ==> {file}:3-4 (of 5) <==\n3: three\n4: four\n"
            )
        );
        assert!(!out.ends_with("\n\n"), "no blank line after the last chunk");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_lines_clamps_start_below_one_and_end_below_one() {
        let dir = temp_dir("read_lines-clamp");
        let file = write(&dir, "a.txt", "one\ntwo\nthree\nfour\nfive\n");
        // start 0 becomes 1.
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 0, "end": 2}]}),
        );
        assert_eq!(out, format!("==> {file}:1-2 (of 5) <==\n1: one\n2: two\n"));
        // start 1 stays 1; no end means to EOF.
        let out = run(read_lines, json!({"path": file, "ranges": [{"start": 1}]}));
        assert_eq!(
            out,
            format!("==> {file}:1-5 (of 5) <==\n1: one\n2: two\n3: three\n4: four\n5: five\n")
        );
        // end past the last line clamps to the last line, in the banner too.
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 4, "end": 400}]}),
        );
        assert_eq!(
            out,
            format!("==> {file}:4-5 (of 5) <==\n4: four\n5: five\n")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_lines_past_eof_prints_the_banner_only() {
        let dir = temp_dir("read_lines-eof");
        let file = write(&dir, "a.txt", "one\ntwo\nthree\nfour\nfive\n");
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 9, "end": 12}]}),
        );
        assert_eq!(out, format!("==> {file}:9-9 (of 5, past EOF) <==\n"));
        // An open-ended range past EOF behaves the same way.
        let out = run(read_lines, json!({"path": file, "ranges": [{"start": 6}]}));
        assert_eq!(out, format!("==> {file}:6-6 (of 5, past EOF) <==\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_lines_reversed_range_prints_the_start_line_only() {
        let dir = temp_dir("read_lines-reversed");
        let file = write(&dir, "a.txt", "one\ntwo\nthree\nfour\nfive\n");
        // validate refuses end < start; the tool itself collapses to
        // start..start instead of erroring or printing backwards.
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 3, "end": 1}]}),
        );
        assert_eq!(out, format!("==> {file}:3-3 (of 5) <==\n3: three\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_lines_empty_missing_and_binary() {
        let dir = temp_dir("read_lines-errors");
        let empty_file = write(&dir, "empty.txt", "");
        assert_eq!(
            run(
                read_lines,
                json!({"path": empty_file, "ranges": [{"start": 1}]})
            ),
            format!("{empty_file} is empty")
        );
        let bin = binary(&dir);
        let e = err(read_lines, json!({"path": bin, "ranges": [{"start": 1}]}));
        assert!(e.contains("read_lines"), "names the tool: {e}");
        assert!(e.contains("binary"), "says binary: {e}");
        assert!(e.contains(&bin), "names the path: {e}");
        let gone = missing(&dir);
        let e = err(read_lines, json!({"path": gone, "ranges": [{"start": 1}]}));
        assert!(e.contains("read_lines"), "names the tool: {e}");
        assert!(e.contains(&gone), "names the path: {e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_lines_keeps_vietnamese_text_intact() {
        let dir = temp_dir("read_lines-utf8");
        let body = "Tôi đang làm việc ở đây\n";
        let file = write(&dir, "vi.txt", body);
        let out = run(read_lines, json!({"path": file, "ranges": [{"start": 1}]}));
        assert_eq!(
            out,
            format!("==> {file}:1-1 (of 1) <==\n1: Tôi đang làm việc ở đây\n")
        );
        assert!(out.contains("Tôi đang làm việc ở đây"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One line bigger than the whole output budget: the answer must
    /// still carry the start of that line, cut on a char boundary.
    #[test]
    fn read_lines_keeps_the_start_of_a_line_longer_than_the_budget() {
        let dir = temp_dir("read_lines-long-line");
        let line = "x".repeat(60_000);
        let file = write(&dir, "min.js", &format!("{line}\n"));
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 1, "end": 1}]}),
        );
        assert!(
            out.starts_with(&format!("==> {file}:1-1 (of 1) <==\n1: xxx")),
            "{:?}",
            &out[..120]
        );
        assert!(
            out.contains("[line cut: "),
            "says the line was cut: {:.200}",
            out
        );
        assert!(
            out.contains(" of 60000 bytes]"),
            "names the real length: {:.200}",
            out
        );
        assert!(
            out.contains("showed 1 of 1 selected lines"),
            "the notice counts the one line it printed: {:.300}",
            out
        );
        // The notice counts file text only, so its figure and the cut
        // marker's must be the same number.
        let marker = out
            .split("[line cut: ")
            .nth(1)
            .expect("the cut marker")
            .split(" of ")
            .next()
            .expect("its byte count");
        assert!(
            out.contains(&format!("({marker} of 60000 text bytes)")),
            "the notice agrees with the marker ({marker}): {:.300}",
            out
        );
        assert!(!out.contains("\u{FFFD}"), "no decoded garbage");
        assert!(
            out.len() <= budget::MAX_BYTES,
            "stays inside the budget: {} bytes",
            out.len()
        );

        // Multi-byte characters: the cut must land on a char boundary.
        let wide = "ệ".repeat(30_000); // 3 bytes each, 90_000 bytes
        let file = write(&dir, "vi.txt", &format!("{wide}\n"));
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 1, "end": 1}]}),
        );
        assert!(out.contains("ệ"), "the start of the line survives");
        assert!(!out.contains('\u{FFFD}'), "no half character was decoded");
        let shown = out.matches('ệ').count();
        // As much of the line as the 16 KiB budget holds, three bytes per
        // character: a real prefix, not an empty answer.
        assert!(shown > 5_000, "a real prefix of the line: {shown} chars");
        assert!(
            out.contains(&format!("[line cut: {} of 90000 bytes]", shown * 3)),
            "the cut is measured in bytes, on a boundary: {:.300}",
            out
        );
        assert!(
            out.contains(&format!("({} of 90000 text bytes)", shown * 3)),
            "the notice agrees with the marker for a multi-byte line: {:.300}",
            out
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The notice counts content lines only — never banners, never
    /// separators — and every banner keeps meaning the file's total.
    #[test]
    fn read_lines_notice_counts_selected_lines_not_banners() {
        let dir = temp_dir("read_lines-whole-3000");
        let body = numbered_body(3000);
        let file = write(&dir, "big.txt", &body);
        let out = run(read_lines, json!({"path": file, "ranges": [{"start": 1}]}));
        assert!(
            out.starts_with(&format!("==> {file}:1-3000 (of 3000) <==\n1: line 1\n")),
            "{:?}",
            &out[..120]
        );
        // The notice counts content lines only. How many fit depends on the
        // budget and on the length of the spill path it names, which is a fact
        // about the host rather than about the counting, so what is asserted is
        // the accounting: the line count is the numbered lines printed, and the
        // byte count is the file text of exactly those lines — no `N: `
        // prefixes, no markers, no banners — against the file's own 25,893
        // bytes of text.
        let notice = out
            .lines()
            .find(|line| line.contains("selected lines"))
            .expect("the notice");
        let content: Vec<&str> = out
            .lines()
            .filter(|line| !line.starts_with('[') && !line.starts_with("==>"))
            .collect();
        let text_bytes: usize = content
            .iter()
            .filter_map(|line| line.split_once(": ").map(|(_, text)| text.len()))
            .sum();
        assert!(
            notice.contains(&format!("showed {} of 3000 selected lines", content.len())),
            "{} content lines printed, notice says {notice}",
            content.len()
        );
        assert!(
            notice.contains(&format!("({text_bytes} of 25893 text bytes)")),
            "the byte figure is the file text of those lines: {notice}"
        );
        assert!(!out.contains("of 3001 selected lines"));
        assert!(!out.contains("(of 1998)"), "a banner never counts content");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Several ranges totalling more than the budget: the notice spans
    /// all of them, and the chunk banners that did print stay honest.
    #[test]
    fn read_lines_notice_spans_several_ranges() {
        let dir = temp_dir("read_lines-multi-range");
        let body: String = (1..=2500).map(|_| "x\n".to_string()).collect();
        let file = write(&dir, "a.txt", &body);
        let out = run(
            read_lines,
            json!({"path": file, "ranges": [{"start": 1, "end": 1500}, {"start": 1600, "end": 2500}]}),
        );
        assert!(
            out.contains(&format!("==> {file}:1-1500 (of 2500) <==\n")),
            "first banner"
        );
        assert!(
            out.contains(&format!("\n==> {file}:1600-2500 (of 2500) <==\n")),
            "second banner, after exactly one blank line"
        );
        // 1500 + 901 lines selected; the budget stopped the second chunk.
        assert!(
            out.contains("showed 1996 of 2401 selected lines"),
            "{:.400}",
            out
        );
        assert!(out.contains("Ask for a narrower range"), "the hint");
        assert!(!out.contains("of 2402 selected lines"));
        assert!(
            out.len() <= budget::MAX_BYTES,
            "stays inside the budget: {} bytes",
            out.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_lines_matches_line_count_and_strips_cr() {
        assert!(split_lines("").is_empty());
        assert_eq!(split_lines("a\nb\n"), vec!["a", "b"]);
        assert_eq!(split_lines("a\nb"), vec!["a", "b"], "unterminated line");
        assert_eq!(split_lines("\n"), vec![""], "one empty line");
        assert_eq!(split_lines("a\r\nb\r\n"), vec!["a", "b"], "CRLF");
        assert_eq!(split_lines("a\r\nb"), vec!["a", "b"], "CRLF, no final LF");
    }

    // -------------------------------------------------- read_start / read_end

    #[test]
    fn read_start_prints_the_first_lines_plain() {
        let dir = temp_dir("read_start-default");
        let file = write(&dir, "a.txt", &numbered_body(20));
        let out = run(read_start, json!({"path": file}));
        let expected: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        assert_eq!(out, expected, "default is 10 lines, plain, no banner");
        let out = run(read_start, json!({"path": file, "lines": 3}));
        assert_eq!(out, "line 1\nline 2\nline 3\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_end_prints_the_last_lines_plain() {
        let dir = temp_dir("read_end-default");
        let file = write(&dir, "a.txt", &numbered_body(20));
        let out = run(read_end, json!({"path": file}));
        let expected: String = (11..=20).map(|i| format!("line {i}\n")).collect();
        assert_eq!(out, expected);
        let out = run(read_end, json!({"path": file, "lines": 3}));
        assert_eq!(out, "line 18\nline 19\nline 20\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_start_read_end_counts_beyond_the_file_and_zero() {
        let dir = temp_dir("read_start-read_end-counts");
        let body = numbered_body(20);
        let file = write(&dir, "a.txt", &body);
        assert_eq!(run(read_start, json!({"path": file, "lines": 100})), body);
        assert_eq!(run(read_end, json!({"path": file, "lines": 100})), body);
        assert_eq!(run(read_start, json!({"path": file, "lines": 0})), "");
        assert_eq!(run(read_end, json!({"path": file, "lines": 0})), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_end_of_a_file_without_a_trailing_newline() {
        let dir = temp_dir("read_end-no-final-lf");
        let file = write(&dir, "a.txt", "a\nb\nc");
        assert_eq!(run(read_end, json!({"path": file, "lines": 2})), "b\nc\n");
        assert_eq!(run(read_end, json!({"path": file, "lines": 1})), "c\n");
        assert_eq!(run(read_start, json!({"path": file, "lines": 1})), "a\n");
        // And a CRLF file comes back with LF endings.
        let crlf = write(&dir, "crlf.txt", "x\r\ny\r\n");
        assert_eq!(run(read_end, json!({"path": crlf, "lines": 1})), "y\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_start_and_read_end_empty_missing_binary_and_vietnamese() {
        let dir = temp_dir("read_start-read_end-errors");
        let empty_file = write(&dir, "empty.txt", "");
        let tools: [(ToolFn, &str); 2] = [(read_start, "read_start"), (read_end, "read_end")];
        for (tool, name) in tools {
            assert_eq!(
                run(tool, json!({"path": empty_file})),
                format!("{empty_file} is empty")
            );
            let prefix = format!("{name}:");
            let bin = binary(&dir);
            let e = err(tool, json!({"path": bin}));
            assert!(e.contains(&prefix), "names the tool {name}: {e}");
            assert!(e.contains("binary"), "says binary: {e}");
            assert!(e.contains(&bin), "names the path: {e}");
            let gone = missing(&dir);
            let e = err(tool, json!({"path": gone}));
            assert!(e.contains(&prefix), "names the tool {name}: {e}");
            assert!(e.contains(&gone), "names the path: {e}");
        }
        let file = write(&dir, "vi.txt", "Tôi đang làm việc ở đây\n");
        assert_eq!(
            run(read_start, json!({"path": file})),
            "Tôi đang làm việc ở đây\n"
        );
        assert_eq!(
            run(read_end, json!({"path": file})),
            "Tôi đang làm việc ở đây\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------------------------------------------------- read_numbered

    #[test]
    fn read_numbered_numbers_every_line_including_blank_ones() {
        let dir = temp_dir("read_numbered-blank");
        let file = write(&dir, "a.txt", "a\n\nb\n");
        let out = run(read_numbered, json!({"path": file}));
        assert_eq!(out, "     1\ta\n     2\t\n     3\tb\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_numbered_number_width_grows_with_the_line_number() {
        let dir = temp_dir("read_numbered-width");
        let body: String = (1..=1000).map(|i| format!("x{i}\n")).collect();
        let file = write(&dir, "a.txt", &body);
        let out = run(read_numbered, json!({"path": file}));
        assert!(out.starts_with("     1\tx1\n"), "{:?}", &out[..20]);
        assert!(out.contains("\n     9\tx9\n"), "one-digit: width 6");
        assert!(out.contains("\n    10\tx10\n"), "two digits: width 6");
        assert!(out.contains("\n   100\tx100\n"), "three digits: width 6");
        assert!(out.contains("\n  1000\tx1000\n"), "four digits: width 6");
        assert!(!out.contains("x1001"), "no invented line");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_numbered_truncates_a_3000_line_file() {
        let dir = temp_dir("read_numbered-trunc");
        let file = write(&dir, "a.txt", &"y\n".repeat(3000));
        let out = run(read_numbered, json!({"path": file}));
        assert!(out.starts_with("     1\ty\n"), "the start is kept");
        assert!(out.contains("[truncated:"), "the cut is announced");
        assert!(out.contains("of 3000 lines"), "{:.300}", out);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_numbered_empty_missing_binary_and_vietnamese() {
        let dir = temp_dir("read_numbered-errors");
        let empty_file = write(&dir, "empty.txt", "");
        assert_eq!(
            run(read_numbered, json!({"path": empty_file})),
            format!("{empty_file} is empty")
        );
        let bin = binary(&dir);
        let e = err(read_numbered, json!({"path": bin}));
        assert!(e.contains("read_numbered:"), "names the tool: {e}");
        assert!(e.contains("binary"), "says binary: {e}");
        let gone = missing(&dir);
        let e = err(read_numbered, json!({"path": gone}));
        assert!(e.contains("read_numbered:"), "names the tool: {e}");
        assert!(e.contains(&gone), "names the path: {e}");
        let file = write(&dir, "vi.txt", "Tôi đang làm việc ở đây\n");
        assert_eq!(
            run(read_numbered, json!({"path": file})),
            "     1\tTôi đang làm việc ở đây\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------- count_file

    #[test]
    fn count_file_reports_lines_words_bytes_and_chars() {
        let dir = temp_dir("count_file-basic");
        let body = "hello world\nsecond line here\n";
        let file = write(&dir, "a.txt", body);
        assert_eq!(
            run(count_file, json!({"path": file})),
            format!("{file}: 2 lines, 5 words, 29 bytes, 29 chars")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn count_file_counts_an_unterminated_last_line() {
        let dir = temp_dir("count_file-no-final-lf");
        let file = write(&dir, "a.txt", "a\nb");
        assert_eq!(
            run(count_file, json!({"path": file})),
            format!("{file}: 2 lines, 2 words, 3 bytes, 3 chars")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn count_file_empty_missing_binary_and_vietnamese() {
        let dir = temp_dir("count_file-errors");
        // A counting tool counts: an empty file is zeroes, not a sentence
        // about emptiness (the printing tools keep that courtesy).
        let empty_file = write(&dir, "empty.txt", "");
        assert_eq!(
            run(count_file, json!({"path": empty_file})),
            format!("{empty_file}: 0 lines, 0 words, 0 bytes, 0 chars")
        );
        let bin = binary(&dir);
        let e = err(count_file, json!({"path": bin}));
        assert!(e.contains("count_file:"), "names the tool: {e}");
        assert!(e.contains("binary"), "says binary: {e}");
        let gone = missing(&dir);
        let e = err(count_file, json!({"path": gone}));
        assert!(e.contains("count_file:"), "names the tool: {e}");
        assert!(e.contains(&gone), "names the path: {e}");

        let body = "Tôi đang làm việc ở đây\n";
        let file = write(&dir, "vi.txt", body);
        let out = run(count_file, json!({"path": file}));
        // Diacritics are one char each but two or three bytes each, so
        // chars must come back below bytes.
        assert_eq!(
            out,
            format!(
                "{file}: 1 lines, 6 words, {} bytes, {} chars",
                body.len(),
                body.chars().count()
            )
        );
        assert!(
            body.chars().count() < body.len(),
            "the fixture must exercise the difference"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
