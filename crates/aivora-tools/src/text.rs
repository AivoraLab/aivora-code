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
