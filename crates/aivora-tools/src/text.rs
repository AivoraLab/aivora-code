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
//! own answer except the tool's name, so a file is read once. [`refuse_binary`]
//! is the one check a tool needs when it does not take the text: the crate's
//! decoders for byte windows and counters say nothing about binary, and a tool
//! must never print one as if it were text.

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

/// Refuse `path` when the crate's decoder calls it binary.
///
/// For the tools that do not take the text — the counter — this is the crate's
/// verdict read through the same cache, so the sample is the one the crate
/// stores by and the two cannot disagree about what looks binary.
pub(crate) fn refuse_binary(path: &str, tool: &str) -> anyhow::Result<()> {
    let bytes = aivora_exec::read_file_verified(Path::new(path))
        .map_err(|e| anyhow::anyhow!("{tool}: cannot read {path}: {e}"))?;
    refuse_binary_bytes(&bytes, path, tool)
}

/// Refuse bytes the crate's decoder calls binary, for a reader that already
/// holds them: a byte window must not be printed as text.
pub(crate) fn refuse_binary_bytes(bytes: &[u8], path: &str, tool: &str) -> anyhow::Result<()> {
    if aivora_exec::decode(bytes).is_binary {
        anyhow::bail!(
            "{tool}: {path} looks like a binary file ({} bytes)",
            bytes.len()
        );
    }
    Ok(())
}
