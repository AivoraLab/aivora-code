//! Shared plumbing for the read-only readers (`read_lines`, `read_start`,
//! `read_end`, `read_numbered`, `count_file` and `list_symbols`).
//!
//! The reading and the decoding are `aivora-exec`'s, and these tools follow it:
//! bytes that are not UTF-8 are decoded with replacement characters instead of
//! being refused, a payload the decoder reads behind a UTF-16 byte-order mark
//! comes back as its text, and only a binary sample — a NUL in the crate's
//! binary window — is an error. Nothing here decodes a second time.
//!
//! [`read_text`] is the whole-file entry point and adds nothing to the crate's
//! own answer except the tool's name, so a file is read once — and decoded once,
//! because every other reader asks the crate for a kernel that decides about
//! binary itself.

use std::path::Path;

/// How much of a payload is looked at before deciding that it is not text.
///
/// Eight kibibytes is past the header of every format this crate meets: an
/// archive, an image and an executable all show a NUL well inside it, and a text
/// file of any length starts with eight kibibytes of text. The same window is used
/// for a file on disk and for a command's output, so the crate has one answer to
/// "is this text" rather than one per tool.
pub(crate) const BINARY_WINDOW: usize = 8_192;

/// Whether a sample is too far from text to show: a NUL inside
/// [`BINARY_WINDOW`] bytes.
///
/// A NUL is the one byte a text file has no reason to hold, and the one every
/// encoded payload has by its header; a payload that is text behind a UTF-16
/// byte-order mark therefore reads as binary here, which is deliberate — the
/// readers decode it before asking, and a command's output is judged from its raw
/// bytes, before any decoding has happened.
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_WINDOW).any(|byte| *byte == 0)
}

/// Read `path` as text, naming `tool` in every error so the model knows which
/// call failed.
///
/// The text is the crate's: one cached read, one decode, replacement characters
/// where the bytes were not UTF-8, and its own refusal for a binary sample. An
/// empty file is `Ok("")` — empty is a legitimate answer for these tools, not an
/// error.
pub(crate) fn read_text(path: &str, tool: &str) -> anyhow::Result<String> {
    aivora_exec::read_text(Path::new(path))
        .map(|read| read.text)
        .map_err(|error| anyhow::anyhow!("{tool}: {error}"))
}
