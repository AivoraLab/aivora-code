//! Shared text helpers for the read-only readers (`read_lines`,
//! `read_start`, `read_end`, `read_numbered`, `count_file` and
//! `list_symbols`). One place reads a file as UTF-8 with the same error
//! shape and the same binary refusal, so the six cannot disagree about
//! what a readable file is.

use std::fs;

/// Read `path` as UTF-8 text, naming `tool` in every error so the
/// model knows which call failed and can tell a missing file from a
/// binary one.
///
/// A NUL byte in the first 8192 bytes means binary and is refused
/// rather than truncated at the first NUL; invalid UTF-8 is refused
/// with the decoder's reason. An empty file is `Ok("")` — empty is a
/// legitimate answer for these tools, not an error.
pub(crate) fn read_text(path: &str, tool: &str) -> anyhow::Result<String> {
    let bytes = fs::read(path).map_err(|e| anyhow::anyhow!("{tool}: cannot read {path}: {e}"))?;
    if bytes.iter().take(8_192).any(|b| *b == 0) {
        anyhow::bail!(
            "{tool}: {path} looks like a binary file ({} bytes)",
            bytes.len()
        );
    }
    let text = String::from_utf8(bytes)
        .map_err(|e| anyhow::anyhow!("{tool}: {path} is not valid UTF-8 text ({e})"))?;
    Ok(text)
}

/// Count lines the way line-addressed tools number them: a final line
/// without a trailing newline still counts, so `"a\nb\n"` is 2,
/// `"a\nb"` is 2 and `""` is 0.
pub(crate) fn line_count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let n = text.matches('\n').count();
    if text.ends_with('\n') {
        n
    } else {
        n + 1
    }
}

/// Drop the trailing `\r` of a CRLF line, so callers can print and
/// compare lines without first normalizing the whole file.
pub(crate) fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}
