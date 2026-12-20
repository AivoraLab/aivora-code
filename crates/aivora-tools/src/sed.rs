//! sed: run a read-only sed script over a file and return what it
//! prints. The file is never opened for writing and there is no
//! in-place mode, which is what keeps the tool inside the read-only
//! class.
//!
//! The accepted grammar is one tool-sized subset of sed: an address
//! (none, `N`, `$`, `/re/`, or a range `A,B`) followed by `p` or `d`,
//! with commands separated by `;` or a newline. Output is only what a
//! `p` prints — the tool behaves like `sed -n`. Everything else
//! (substitution, an in-place flag, `w` writing a file, `q`, `!`) is
//! refused with a message that names the fragment and says what to use
//! instead, so a wrong script can never become a silent no-op.
//!
//! Addresses and ranges behave as they do in sed, so a script carried
//! over from a shell answers the same. A range opens on the line `A`
//! matches and closes on the line `B` matches; a numeric `B` at or
//! before the start line therefore selects that one line (`3,2p` is
//! line 3, not 3 to the end of the file), while a regex `B` that never
//! matches runs to the end of the file (`5,/nomatch/p`). An address
//! past the end of the file selects nothing and is not an error.
//!
//! One flag is honoured: a leading `-n`, `--quiet` or `--silent`. It is
//! this tool's only mode anyway, so it is accepted and dropped rather
//! than refused — a caller arriving from `sed -n "10,20p"` should not
//! need a round trip to learn that. Nothing else is ever obeyed: `-i` /
//! `--in-place` mean a write this tool cannot do, any other flag is not
//! a script, and a flag after or between commands is refused however it
//! is spelled.

use crate::budget;
use crate::text::{line_count, read_text, strip_cr};
use anyhow::Result;
use regex::Regex;
use serde_json::Value;

/// Hint shown with the in-band truncation notice.
const TRUNCATE_HINT: &str = "Narrow the range or the regex to see the rest.";

/// Apply `script` to `path` and return the printed result.
///
/// `path` is absolute by the time it arrives (the dispatcher resolves
/// relative paths against the session's working directory) and is only
/// ever read. A script that selects nothing returns `""`, not an
/// error: an empty answer is a legitimate answer.
///
/// A leading `-n`, `--quiet` or `--silent` is accepted and ignored —
/// quiet output is the only mode this tool has — so `sed -n "10,20p"`
/// works as written. No other flag is, and the flag may not follow or
/// sit between commands.
pub(crate) fn sed(args: &Value) -> Result<String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let script = args.get("script").and_then(|v| v.as_str()).unwrap_or("");
    let mut rules = parse_script(script)?;
    let text = read_text(path, "sed")?;
    let out = run(&text, &mut rules);
    Ok(budget::truncate_head(&out, TRUNCATE_HINT))
}

// ---------------------------------------------------------------------
// The parsed script

/// One address of a command.
enum Address {
    /// `N`: the 1-based line number `N`, which must be at least 1.
    Line(usize),
    /// `$`: the last line of the file.
    Last,
    /// `/re/`: every line the regex matches, unanchored like sed.
    Regex(Regex),
}

/// The only two commands this tool accepts.
enum Command {
    /// `p`: print the selected line.
    Print,
    /// `d`: stop processing the line, so no later command sees it.
    Delete,
}

/// One parsed `<address><command>`, plus the range state it carries
/// from line to line while the file is walked.
struct Rule {
    /// `None` for a command with no address: it selects every line.
    start: Option<Address>,
    /// `Some` only for a two-address range `A,B`.
    ///
    /// A numeric `B` at or before the line `A` matched closes the range
    /// on that line, so `3,2p` selects one line; a regex `B` is tested
    /// onward from it and, never matching, leaves the range open to the
    /// end of the file. Both are what sed does.
    end: Option<Address>,
    /// Whether a two-address range is currently open. A range that is
    /// open keeps selecting lines even on lines `A` no longer matches.
    active: bool,
    cmd: Command,
}

impl Rule {
    /// Whether this rule selects line `n`, advancing the range state.
    fn matches(&mut self, n: usize, line: &str, total: usize) -> bool {
        let Some(start) = self.start.as_ref() else {
            // No address selects every line. Parsing never builds a
            // range without a start, so `end` is `None` here too.
            return true;
        };
        let Some(end) = self.end.as_ref() else {
            return address_matches(start, n, line, total);
        };
        if !self.active {
            if !address_matches(start, n, line, total) {
                return false;
            }
            self.active = true;
            // A numeric end at or before the start line can never be
            // reached in file order, so the range is not opened: it
            // selects just this line, the way `3,2p` selects line 3 in
            // sed rather than everything to the end of the file.
            if matches!(end, Address::Line(stop) if *stop <= n) {
                self.active = false;
            }
        }
        // A regex end is different: it has no position to be "before"
        // the start, so it is tested on the start line and every line
        // after it, and an end that never matches leaves the range open
        // to the end of the file — `5,/nomatch/p` prints 5 to the end,
        // in sed as here. A single line matching both closes the range
        // there, and so does `$` on the last line.
        if address_matches(end, n, line, total) {
            self.active = false;
        }
        true
    }
}

fn address_matches(addr: &Address, n: usize, line: &str, total: usize) -> bool {
    match addr {
        Address::Line(want) => *want == n,
        Address::Last => n == total,
        Address::Regex(re) => re.is_match(line),
    }
}

// ---------------------------------------------------------------------
// Parsing

/// Parse `script` into the rules to run, refusing anything that is not
/// `<address><p|d>` with a message naming the offending fragment.
fn parse_script(script: &str) -> Result<Vec<Rule>> {
    if script.trim().is_empty() {
        anyhow::bail!("sed: empty script");
    }
    // A leading quiet flag is dropped, not obeyed; see `strip_quiet_flags`.
    let script = strip_quiet_flags(script)?;
    let mut rules = Vec::new();
    for chunk in split_commands(script) {
        if let Some(rule) = parse_command(chunk)? {
            rules.push(rule);
        }
    }
    if rules.is_empty() {
        anyhow::bail!("sed: empty script");
    }
    Ok(rules)
}

/// Drop the leading flags this tool accepts and refuse the rest.
///
/// `-n`, `--quiet` and `--silent` are no-ops here (quiet is the only
/// mode) and are stripped; a repeated one is stripped too. `-i` /
/// `--in-place` mean a write this tool cannot do, so they are refused
/// with the form to use instead. Every other flag is refused as well:
/// a flag is never honoured by accident, and a leading flag is never
/// passed down to the parser as if it were a script.
fn strip_quiet_flags(script: &str) -> Result<&str> {
    let mut rest = script.trim_start();
    while let Some(flag) = rest
        .split_whitespace()
        .next()
        .filter(|f| f.starts_with('-'))
    {
        if matches!(flag, "-n" | "--quiet" | "--silent") {
            rest = rest[flag.len()..].trim_start();
            continue;
        }
        return Err(flag_refused(flag, false));
    }
    Ok(rest)
}

/// The refusal for one flag. `-i`, `-i.bak` and `--in-place` mean a
/// write, which is never done; `mid_script` picks the wording for a
/// flag found after or between commands, where even a quiet flag is a
/// mistake because the script is already under way.
fn flag_refused(flag: &str, mid_script: bool) -> anyhow::Error {
    if flag.starts_with("--in-place") || flag.starts_with("-i") {
        return anyhow::anyhow!(
            "sed: in-place editing is not supported: this tool only reads the file, so the flag \
             '{flag}' is refused and nothing was written. Use the edit tool to change a file"
        );
    }
    if mid_script {
        return anyhow::anyhow!(
            "sed: flags are not supported after the script: '{flag}' is refused. Only a leading \
             -n, --quiet or --silent is accepted and ignored; write the script alone, e.g. 10,20p \
             or 1p;3p"
        );
    }
    anyhow::anyhow!(
        "sed: flags are not supported: '{flag}' is refused, this tool takes a script only. Output \
         is already quiet like sed -n, so write the script alone, e.g. 10,20p, /re/p or 1p;3p"
    )
}

/// Split a script into its commands. `;` and a newline separate
/// commands, but not inside a `/.../` regex: `/a;b/p` is one command.
/// A backslash escapes the next character inside a regex, so `\/`
/// stays inside it rather than ending it.
fn split_commands(script: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut in_regex = false;
    let mut escaped = false;
    for (i, c) in script.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_regex => escaped = true,
            '/' => in_regex = !in_regex,
            ';' | '\n' if !in_regex => {
                chunks.push(&script[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    chunks.push(&script[start..]);
    chunks
}

/// Parse one command chunk. `Ok(None)` for a chunk that holds nothing
/// but whitespace, which is what a trailing `;` or a blank line in the
/// script leaves behind.
fn parse_command(chunk: &str) -> Result<Option<Rule>> {
    let whole = chunk.trim();
    if whole.is_empty() {
        return Ok(None);
    }
    // A flag only belongs at the very front of the script, and only a
    // quiet one; anywhere else it is a mistake with its own message.
    if whole.starts_with('-') {
        let flag = whole.split_whitespace().next().unwrap_or(whole);
        return Err(flag_refused(flag, true));
    }
    let (start, rest) = parse_address(whole, whole)?;
    let rest = rest.trim_start();
    let (end, rest) = match rest.strip_prefix(',') {
        Some(after) => {
            if start.is_none() {
                anyhow::bail!(
                    "sed: invalid range ',{after}' in '{whole}': a range needs an address before \
                     the comma"
                );
            }
            let (second, rest) = parse_address(after.trim_start(), whole)?;
            match second {
                Some(addr) => (Some(addr), rest),
                None => anyhow::bail!(
                    "sed: missing address after ',' in '{whole}': a range is A,B with an address \
                     on both sides"
                ),
            }
        }
        None => (None, rest),
    };

    let rest = rest.trim_start();
    let Some(cmd_char) = rest.chars().next() else {
        anyhow::bail!(
            "sed: missing command after the address in '{whole}': add p (print) or d (delete)"
        );
    };
    let cmd = match cmd_char {
        'p' => Command::Print,
        'd' => Command::Delete,
        's' => anyhow::bail!(
            "sed: substitution is not supported: this tool only reads, use the edit tool to \
             change a file and grep to see matches"
        ),
        ',' => anyhow::bail!(
            "sed: too many addresses in '{whole}': a command takes one address or a range A,B"
        ),
        other => anyhow::bail!(
            "sed: unsupported command '{other}': only p (print) and d (delete) are read-only"
        ),
    };
    let tail = rest[cmd_char.len_utf8()..].trim();
    if !tail.is_empty() {
        anyhow::bail!(
            "sed: unexpected text '{tail}' after '{cmd_char}' in '{whole}': a command is an \
             address followed by p or d, separated by ; or a newline"
        );
    }
    Ok(Some(Rule {
        start,
        end,
        active: false,
        cmd,
    }))
}

/// Parse one address off the front of `s`, returning it and the rest.
/// `Ok((None, s))` means `s` does not start with an address at all, so
/// the caller looks for a command character instead.
fn parse_address<'a>(s: &'a str, whole: &str) -> Result<(Option<Address>, &'a str)> {
    if let Some(rest) = s.strip_prefix('$') {
        return Ok((Some(Address::Last), rest));
    }
    if let Some(rest) = s.strip_prefix('/') {
        let (source, rest) = scan_regex(rest, whole)?;
        let regex = Regex::new(&source)
            .map_err(|e| anyhow::anyhow!("sed: invalid regex '{source}': {e}"))?;
        return Ok((Some(Address::Regex(regex)), rest));
    }
    let digits_len = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if digits_len == 0 {
        return Ok((None, s));
    }
    let digits = &s[..digits_len];
    let n: usize = digits.parse().map_err(|_| {
        anyhow::anyhow!("sed: invalid line address '{digits}': too large to be a line number")
    })?;
    if n == 0 {
        anyhow::bail!("sed: invalid line address '0': line numbers start at 1");
    }
    Ok((Some(Address::Line(n)), &s[digits_len..]))
}

/// Scan the body of a `/regex/` that starts right after the opening
/// `/`, returning the regex source and the text after the closing `/`.
fn scan_regex<'a>(s: &'a str, whole: &str) -> Result<(String, &'a str)> {
    let mut source = String::new();
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            source.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' => {
                source.push(c);
                escaped = true;
            }
            '/' => return Ok((source, &s[i + 1..])),
            _ => source.push(c),
        }
    }
    anyhow::bail!("sed: unterminated regex in '{whole}': add the closing /")
}

// ---------------------------------------------------------------------
// Running

/// Apply `rules` to `text` and return what `p` printed. Lines are
/// visited in file order, CR-stripped, each newline-terminated.
fn run(text: &str, rules: &mut [Rule]) -> String {
    let total = line_count(text);
    let mut out = String::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = strip_cr(raw);
        let n = idx + 1;
        for rule in rules.iter_mut() {
            if !rule.matches(n, line, total) {
                continue;
            }
            match rule.cmd {
                Command::Print => {
                    out.push_str(line);
                    out.push('\n');
                }
                // `d` ends this line: no command after it sees the line.
                Command::Delete => break,
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aivora-sed-test-{}-{}-{}",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path.to_string_lossy().to_string()
    }

    fn numbered(n: usize) -> String {
        let mut body = String::new();
        for i in 1..=n {
            body.push_str(&format!("line {i}\n"));
        }
        body
    }

    fn run_script(path: &str, script: &str) -> String {
        let args = json!({"path": path, "script": script});
        sed(&args).unwrap_or_else(|e| panic!("sed {script:?} failed: {e:#}"))
    }

    fn run_script_err(path: &str, script: &str) -> String {
        let args = json!({"path": path, "script": script});
        match sed(&args) {
            Ok(out) => panic!("sed {script:?} should have failed, got: {out}"),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    fn range_on_a_300_line_file_prints_the_range() {
        let dir = temp_dir("range300");
        let path = write(&dir, "lines.txt", &numbered(300));
        assert_eq!(run_script(&path, "10,12p"), "line 10\nline 11\nline 12\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_line_address_prints_one_line() {
        let dir = temp_dir("line10");
        let path = write(&dir, "lines.txt", &numbered(300));
        assert_eq!(run_script(&path, "10p"), "line 10\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_line_address_prints_the_last_line() {
        let dir = temp_dir("last");
        let path = write(&dir, "lines.txt", &numbered(300));
        assert_eq!(run_script(&path, "$p"), "line 300\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regex_address_matches_anywhere_in_the_line() {
        let dir = temp_dir("regex-any");
        let path = write(
            &dir,
            "mixed.txt",
            "plain\nneedle here\nmid needle mid\nnothing\nhaystack needle at end\n",
        );
        assert_eq!(
            run_script(&path, "/needle/p"),
            "needle here\nmid needle mid\nhaystack needle at end\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anchored_regex_starts_at_the_line_start() {
        let dir = temp_dir("regex-anchored");
        let path = write(
            &dir,
            "mixed.txt",
            "start here\nnot start\nstarter\nend start\n",
        );
        assert_eq!(run_script(&path, "/^start/p"), "start here\nstarter\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_single_addresses_print_in_file_order() {
        let dir = temp_dir("two-single");
        let path = write(&dir, "lines.txt", "one\ntwo\nthree\nfour\n");
        assert_eq!(run_script(&path, "1p;3p"), "one\nthree\n");
        // A newline separates commands just as `;` does.
        assert_eq!(run_script(&path, "3p\n1p"), "one\nthree\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_range_prints_nothing() {
        let dir = temp_dir("delete");
        let path = write(&dir, "lines.txt", &numbered(10));
        assert_eq!(run_script(&path, "5,7d"), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn range_never_reads_past_its_end() {
        let dir = temp_dir("range-end");
        // The file is much longer than the range: the range closes on
        // its end line and every later line is untouched.
        let path = write(&dir, "lines.txt", &numbered(40));
        let out = run_script(&path, "3,5p");
        assert_eq!(out, "line 3\nline 4\nline 5\n");
        assert_eq!(out.lines().count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_address_past_the_end_of_the_file_prints_nothing() {
        let dir = temp_dir("past-eof");
        let path = write(&dir, "lines.txt", &numbered(300));
        // Past EOF is not an error, it simply selects nothing.
        assert_eq!(run_script(&path, "500,510p"), "");
        assert_eq!(run_script(&path, "500p"), "");
        assert_eq!(run_script(&path, "/^line 999$/p"), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reversed_numeric_range_selects_one_line() {
        let dir = temp_dir("reversed-range");
        let path = write(&dir, "lines.txt", &numbered(10));
        // End at or before the start line: sed closes the range on the
        // start line, so exactly one line is selected.
        assert_eq!(run_script(&path, "3,2p"), "line 3\n");
        assert_eq!(run_script(&path, "9,4p"), "line 9\n");
        // Equal addresses are a one-line range too.
        assert_eq!(run_script(&path, "5,5p"), "line 5\n");
        // The same rule applies when the start is a regex, as in sed.
        assert_eq!(run_script(&path, "/^line 3$/,2p"), "line 3\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_regex_end_that_never_matches_stays_open_to_the_end() {
        let dir = temp_dir("open-range");
        let path = write(&dir, "lines.txt", &numbered(10));
        // Unlike a numeric end, an end regex has no position to be
        // "before" the start: it is tested onward from the start line
        // and, never matching, leaves the range open to the end.
        assert_eq!(
            run_script(&path, "2,/nomatch/p"),
            "line 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\n"
        );
        // A regex end that matches only earlier in the file is the same
        // case: the range opens at line 9, nothing after it matches
        // /line 3/, so it runs to the end rather than looping back.
        assert_eq!(run_script(&path, "/line 9/,/line 3/p"), "line 9\nline 10\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn range_spans_lines_and_resets_after_its_end() {
        let dir = temp_dir("range-span");
        let path = write(
            &dir,
            "blocks.txt",
            "start\nmid\nend\ngap\nstart\nmid\nend\ntail\n",
        );
        assert_eq!(
            run_script(&path, "/start/,/end/p"),
            "start\nmid\nend\nstart\nmid\nend\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_stops_the_line_for_later_commands() {
        let dir = temp_dir("delete-first");
        let path = write(&dir, "x.txt", "x1\nx2\nx3\n");
        // Line 1 matches `d` and is dropped; `/x/` still prints 2 and 3.
        assert_eq!(run_script(&path, "1d;/x/p"), "x2\nx3\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_file_prints_nothing() {
        let dir = temp_dir("empty");
        let path = write(&dir, "empty.txt", "");
        assert_eq!(run_script(&path, "1,10p"), "");
        assert_eq!(run_script(&path, "$p"), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_script_is_refused() {
        let dir = temp_dir("empty-script");
        let path = write(&dir, "lines.txt", "a\nb\n");
        for script in ["", "   ", " \n\t ", ";", "\n;\n"] {
            let err = run_script_err(&path, script);
            assert!(err.contains("sed: empty script"), "{script:?} gave {err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_reported() {
        let dir = temp_dir("missing");
        let path = dir.join("nope.txt").to_string_lossy().to_string();
        let err = run_script_err(&path, "1p");
        assert!(err.contains("sed: cannot read"), "{err}");
        assert!(err.contains("nope.txt"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_file_is_refused() {
        let dir = temp_dir("binary");
        let path = dir.join("blob.bin");
        std::fs::write(&path, [b'a', 0, b'b', b'\n']).unwrap();
        let err = run_script_err(&path.to_string_lossy(), "1p");
        assert!(err.contains("binary"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vietnamese_text_is_printed_intact() {
        let dir = temp_dir("vietnamese");
        let path = write(
            &dir,
            "vi.txt",
            "dòng một\nDòng hai: tiếng Việt có dấu\n    thụt lề ba\n",
        );
        assert_eq!(run_script(&path, "2p"), "Dòng hai: tiếng Việt có dấu\n");
        // Matching is case-sensitive like sed's default: only line 1.
        assert_eq!(run_script(&path, "/dòng/p"), "dòng một\n");
        assert_eq!(
            run_script(&path, "/[dD]òng/p"),
            "dòng một\nDòng hai: tiếng Việt có dấu\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crlf_lines_are_cr_stripped() {
        let dir = temp_dir("crlf");
        let path = write(&dir, "crlf.txt", "a\r\nb\r\n");
        assert_eq!(run_script(&path, "1,2p"), "a\nb\n");
        assert_eq!(run_script(&path, "/^b$/p"), "b\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn substitution_is_refused() {
        let dir = temp_dir("substitution");
        let path = write(&dir, "lines.txt", "a\nb\n");
        let err = run_script_err(&path, "s/a/b/");
        assert!(
            err.contains(
                "sed: substitution is not supported: this tool only reads, use the edit tool to \
                 change a file and grep to see matches"
            ),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_flag_in_a_substitution_is_refused_and_the_file_is_untouched() {
        let dir = temp_dir("subst-w");
        let path = write(&dir, "lines.txt", "a\nb\n");
        let err = run_script_err(&path, "s/a/b/w out.txt");
        assert!(err.contains("substitution is not supported"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "a\nb\n",
            "the input file must not change"
        );
        assert!(!dir.join("out.txt").exists(), "no w target may be created");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Quiet is this tool's only mode, so a leading `-n`, `--quiet` or
    /// `--silent` is dropped and the rest of the script parsed as
    /// usual: the bash habit `sed -n "10,20p"` works as written.
    #[test]
    fn a_leading_quiet_flag_is_accepted_and_ignored() {
        let dir = temp_dir("quiet-flag");
        let path = write(&dir, "lines.txt", &numbered(300));
        for script in [
            "-n 10,12p",
            "--quiet 10,12p",
            "--silent 10,12p",
            "-n\n10,12p",
            "  -n   10,12p  ",
            "-n -n 10,12p",
        ] {
            assert_eq!(
                run_script(&path, script),
                "line 10\nline 11\nline 12\n",
                "{script:?}"
            );
        }
        // The script after the flag is parsed exactly as if it were alone.
        assert_eq!(run_script(&path, "-n 1p;3p"), "line 1\nline 3\n");
        assert_eq!(run_script(&path, "-n /^line 30$/p"), "line 30\n");
        assert_eq!(run_script(&path, "--quiet $p"), "line 300\n");
        // The flag alone leaves no script at all.
        let err = run_script_err(&path, "-n");
        assert!(err.contains("sed: empty script"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_leading_in_place_flag_is_refused_and_the_file_is_untouched() {
        let dir = temp_dir("in-place");
        let path = write(&dir, "lines.txt", "a\nb\n");
        for script in ["-i", "-i.bak 1p", "--in-place 1p", "--in-place=bak 1p"] {
            let err = run_script_err(&path, script);
            assert!(
                err.contains("in-place editing is not supported"),
                "{script:?}: {err}"
            );
            assert!(err.contains("nothing was written"), "{script:?}: {err}");
        }
        for script in ["-i", "--in-place 1p"] {
            let err = run_script_err(&path, script);
            let flag = script.split_whitespace().next().unwrap();
            assert!(
                err.contains(&format!("'{flag}'")),
                "the flag is named: {err}"
            );
        }
        // A quiet flag does not license a write: `-n -i` is still refused
        // as an in-place edit.
        let err = run_script_err(&path, "-n -i 1p");
        assert!(err.contains("in-place editing is not supported"), "{err}");
        assert!(err.contains("'-i'"), "{err}");
        // Any other flag keeps its own refusal.
        let err = run_script_err(&path, "-E 1p");
        assert!(err.contains("flags are not supported"), "{err}");
        assert!(err.contains("'-E'"), "{err}");
        // A flag after or between the commands is an error too, even a
        // quiet one: only a leading flag is dropped.
        for script in ["1p -n", "1p; -n 3p"] {
            let err = run_script_err(&path, script);
            assert!(
                err.contains("flags are not supported") || err.contains("unexpected text"),
                "{script:?}: {err}"
            );
            assert!(err.contains("'-n"), "{script:?}: {err}");
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "a\nb\n",
            "the input file must not change"
        );
        assert!(!dir.join("bak").exists(), "no backup file may be created");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_regex_names_the_pattern_and_the_reason() {
        let dir = temp_dir("bad-regex");
        let path = write(&dir, "lines.txt", "a\nb\n");
        let err = run_script_err(&path, "/a(/p");
        assert!(err.contains("sed: invalid regex 'a('"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_regex_containing_a_semicolon_stays_one_command() {
        let dir = temp_dir("regex-semicolon");
        let path = write(&dir, "semi.txt", "a;b\nxa;by\nplain\n");
        // Split naively at `;` this becomes two broken commands; a real
        // scan of the regex keeps it whole.
        assert_eq!(run_script(&path, "/a;b/p"), "a;b\nxa;by\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_commands_are_named() {
        let dir = temp_dir("unsupported");
        let path = write(&dir, "lines.txt", "a\nb\n");
        for (script, fragment) in [
            ("1q", "'q'"),
            ("1w out.txt", "'w'"),
            ("1=", "'='"),
            ("1!d", "'!'"),
            ("1y/a/b/", "'y'"),
        ] {
            let err = run_script_err(&path, script);
            assert!(
                err.contains("only p (print) and d (delete) are read-only"),
                "{script}: {err}"
            );
            assert!(err.contains(fragment), "{script}: {err}");
        }
        assert!(!dir.join("out.txt").exists(), "no w target may be created");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\nb\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
