//! The in-process file-reading core behind the read-only tools.
//!
//! This crate carries the implementation of the operations the read tools
//! need: a verified cached file read, the byte-to-text decoding rules, the
//! line-window kernels (`read_start`, `read_end`, `read_numbered`), the range
//! reader (`read_lines`), the file counter (`count_file`) and the symbol table
//! (`list_symbols`).
//!
//! The remaining read-only tools sit on one module each: file and path facts
//! (`meta`), a file comparison (`diffing`), the line filters (`filters`), file
//! digests (`hash`), encoding conversion (`encoding`), JSON queries (`jsonq`)
//! and field programs (`fields`). Each of them documents the subset it covers
//! and refuses the rest with an error naming the construct.
//!
//! Nothing here knows about tools, JSON arguments, the permission gate or a
//! model. Arguments and results are typed, paths are absolute, and every
//! function is synchronous: the caller decides how a failure reads and how a
//! result is rendered.

mod cache;
mod cancel;
mod decode;
mod diffing;
mod encoding;
mod fields;
mod filters;
mod fs_write;
mod hash;
mod jsonq;
mod meta;
mod posix;
mod slice;
mod symbols;
mod text;

pub use cache::{cache_stats, clear_cache, invalidate, read_file_verified, BINARY_PROBE_BYTES};
pub use decode::{decode, Decoded};
pub use diffing::compare_files;
pub use encoding::{convert_encoding, encoding_names};
pub use fields::process_fields;
pub use filters::{
    select_columns, sort_lines, translate_chars, unique_lines, ColumnOptions, SortOptions,
    TranslateOptions, UniqueOptions,
};
pub use fs_write::{copy_path, delete_path, make_dir, move_path, stamp_path, write_many_files};
pub use hash::{algorithm_names, hash_file, parse_algorithm, Algorithm};
pub use jsonq::query_json;
pub use meta::{dir_size, file_info, find_program, path_dir_name, path_file_name, resolve_path};
pub use posix::{try_run, Outcome, Request};
pub use slice::{parse_range_spec, read_lines, LineChunk, RangeRequest};
pub use symbols::{list_symbols, Symbol};
pub use text::{
    count_file, read_end, read_numbered, read_start, read_text, Counts, Text, MAX_FORMAT_WIDTH,
};

/// The largest single file the cache will keep, in bytes.
///
/// A larger file is still read and returned; it is simply not stored, which is
/// what keeps the cache bounded.
pub const MAX_CACHED_FILE_BYTES: usize = 512 * 1024;
