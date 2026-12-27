//! search_text, find_files and list_dir: the read-only discovery
//! tools. All three share the walker in `walk.rs` (hidden + gitignore
//! rules) and the output budget in `budget.rs`.

use crate::budget;
use crate::walk;
use anyhow::{Context, Result};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// search_text stops after this many results (match lines, files, or
/// per-file count lines, depending on output mode).
const MAX_RESULTS: usize = 500;
/// A single matched line is cut at this many characters.
const MAX_LINE_CHARS: usize = 2_000;

/// The most paths one `find_files` call returns.
///
/// Five hundred paths is far more than a model can act on in one turn and far
/// fewer than a glob over a home directory or a build output folder matches, so
/// the ceiling is what keeps the answer useful instead of merely long. It is also
/// the number `search_text` stops at, and the number of ordinary-length paths that
/// still fit the crate's shared result budget: a ceiling the byte budget would cut
/// first would be a promise the tool cannot keep.
const MAX_FIND_RESULTS: usize = 500;

/// The most entries one `find_files` call walks while filling that list.
///
/// This bounds the work, not only the answer: the walk stops at the ceiling, so a
/// matching path deeper in a huge tree can be missed. That is why the result says
/// the walk stopped — a short list that did not say so would read as "there is
/// nothing else". Two hundred thousand entries is a second or so of directory
/// reads, which is as long as one read-only tool may hold a turn.
const MAX_FIND_ENTRIES: usize = 200_000;

/// The two ceilings of one `find_files` call.
///
/// They are a parameter rather than constants read inside the search so a test can
/// hand over ceilings it can actually build a tree for, and assert what happens
/// when they are reached, without writing two hundred thousand files first.
#[derive(Debug, Clone, Copy)]
struct Limits {
    results: usize,
    entries: usize,
}

impl Limits {
    /// The ceilings a real call runs under.
    fn shipped() -> Self {
        Self {
            results: MAX_FIND_RESULTS,
            entries: MAX_FIND_ENTRIES,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn grep(
    pattern: &str,
    path: &str,
    glob: Option<&str>,
    ignore_case: bool,
    output_mode: &str,
    hidden: bool,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| anyhow::anyhow!("search_text: invalid regex {:?}: {}", pattern, e))?;

    let root = Path::new(path);
    // (display path, file path) pairs to search.
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    // The same walk and the same ceiling `find_files` uses: a text search over a
    // home directory or a build output folder has to answer in bounded time too,
    // and a turn that was cancelled must not keep walking. The ceiling counts
    // entries walked rather than matches, because what it bounds is the work.
    let mut walked_out = false;
    if root.is_file() {
        files.push((display_join(path, ""), root.to_path_buf()));
    } else if root.is_dir() {
        let (entries, cut) = walk::walk_limited(root, hidden, MAX_FIND_ENTRIES, cancel);
        if cut == Some(walk::Cut::Cancelled) {
            anyhow::bail!("search_text: cancelled");
        }
        walked_out = cut == Some(walk::Cut::Entries);
        for entry in entries {
            if entry.is_dir {
                continue;
            }
            if glob.is_some_and(|g| !walk::glob_filter_match(g, &entry.rel)) {
                continue;
            }
            files.push((display_join(path, &entry.rel), entry.path));
        }
    } else {
        anyhow::bail!("search_text: path does not exist: {path}");
    }

    let mut lines: Vec<String> = Vec::new();
    let mut total_matches = 0usize;
    let mut capped = false;
    // Lines and files that were not valid UTF-8. They are searched anyway (see
    // below) and they are counted, because a replacement character in a result is
    // otherwise indistinguishable from a file that really holds one.
    let mut decoded_loosely = 0usize;
    let mut files_decoded_loosely = 0usize;
    'outer: for (display, file) in &files {
        // Stream line by line so a huge log file cannot blow memory.
        let handle = match std::fs::File::open(file) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let mut reader = std::io::BufReader::new(handle);
        let binary = {
            use std::io::BufRead;
            match reader.fill_buf() {
                Ok(buf) => crate::text::looks_binary(buf),
                Err(_) => continue,
            }
        };
        if binary {
            continue;
        }
        let mut file_matches = 0usize;
        let mut loose_here = false;
        let mut line_no = 0usize;
        let mut raw: Vec<u8> = Vec::new();
        loop {
            // Read a line as bytes, not as a `String`: `lines()` stops at the
            // first byte that is not UTF-8 and hands back an error, which is how a
            // file in a legacy encoding used to be skipped in silence. An answer
            // of "no matches" for a file that was never read is the one wrong
            // answer a search can give that looks like a fact, so the bytes are
            // decoded with replacement characters and the count of such lines is
            // reported with the result.
            raw.clear();
            match std::io::BufRead::read_until(&mut reader, b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
            line_no += 1;
            let body = trim_line_end(&raw);
            let line = match std::str::from_utf8(body) {
                Ok(text) => std::borrow::Cow::Borrowed(text),
                Err(_) => {
                    decoded_loosely += 1;
                    if !loose_here {
                        loose_here = true;
                        files_decoded_loosely += 1;
                    }
                    String::from_utf8_lossy(body)
                }
            };
            if !regex.is_match(&line) {
                continue;
            }
            file_matches += 1;
            total_matches += 1;
            if output_mode == "content" {
                if lines.len() >= MAX_RESULTS {
                    capped = true;
                    break 'outer;
                }
                lines.push(format!("{}:{}:{}", display, line_no, cut_line(&line)));
            }
        }
        if file_matches > 0 && output_mode != "content" {
            if lines.len() >= MAX_RESULTS {
                capped = true;
                break;
            }
            if output_mode == "files" {
                lines.push(display.clone());
            } else {
                // count mode
                lines.push(format!("{display}:{file_matches}"));
            }
        }
    }

    // The note a loose decode earns, or nothing when every line was UTF-8.
    let loose_note = if decoded_loosely == 0 {
        String::new()
    } else {
        format!(
            "\n[{decoded_loosely} line(s) in {files_decoded_loosely} file(s) are not valid UTF-8 and \
             were searched with replacement characters: a match there is real, its text is not]"
        )
    };

    if lines.is_empty() && !capped && !walked_out {
        return Ok(format!(
            "no matches for /{pattern}/ under {path} (hidden files, gitignored files, and the \
             dependency and build directories are skipped unless hidden=true){loose_note}"
        ));
    }
    let mut out = lines.join("\n");
    // A short answer that did not say why it was short would read as "the tree
    // holds nothing else", so the walk ceiling is named in the same terms
    // `find_files` names it.
    if walked_out {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "[the walk stopped after {MAX_FIND_ENTRIES} entries: the tree is larger than one \
             call reads, so a match deeper in it was not seen; point path at a subdirectory, or \
             narrow the glob]"
        ));
    }
    if capped {
        out.push_str(&format!(
            "\n[stopped at {} results; narrow with a more specific pattern, path, or glob]",
            MAX_RESULTS
        ));
    } else if output_mode != "content" {
        out.push_str(&format!(
            "\n[{} matches in {} files]",
            total_matches,
            lines.len()
        ));
    }
    out.push_str(&loose_note);
    Ok(budget::truncate_head(
        &out,
        "Narrow with a more specific pattern, path, or glob, or use outputMode=files/count.",
    ))
}

/// A `find_files` call that narrows the walk: which kinds of entry it may
/// return, and how deep it may go.
///
/// Both are ways to ask a question the caller actually has. A model looking for
/// files was being handed the directories the walk also matched and had to throw
/// them away itself; a model mapping a project's shape had no way to stop at the
/// top two levels and instead walked a whole tree to read its first hundred
/// lines.
#[derive(Debug, Clone, Copy, Default)]
pub struct GlobOptions {
    /// Which entries may appear in the answer.
    pub entry: EntryType,
    /// Levels below `path` to search; `None` walks the whole tree.
    pub max_depth: Option<usize>,
}

/// The kinds of entry a path listing can be asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EntryType {
    /// Files and directories alike: what `find_files` has always returned.
    #[default]
    Any,
    /// Files only.
    File,
    /// Directories only.
    Dir,
}

impl EntryType {
    /// The value the `entryType` argument carries, or the default for a call
    /// that does not name one. Validation has already refused anything else.
    pub fn parse(given: Option<&str>) -> Self {
        match given {
            Some("file") => Self::File,
            Some("dir") => Self::Dir,
            _ => Self::Any,
        }
    }

    /// Whether an entry of this kind belongs in the answer.
    fn accepts(self, is_dir: bool) -> bool {
        match self {
            Self::Any => true,
            Self::File => !is_dir,
            Self::Dir => is_dir,
        }
    }

    /// How the answer names this narrowing, for the one message that has to
    /// explain an empty result.
    fn words(self) -> &'static str {
        match self {
            Self::Any => "paths",
            Self::File => "files",
            Self::Dir => "directories",
        }
    }
}

pub fn glob_matching(
    pattern: &str,
    path: &str,
    hidden: bool,
    options: GlobOptions,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    glob_with(pattern, path, hidden, Limits::shipped(), options, cancel)
}

/// The search itself, with the ceilings handed in.
fn glob_with(
    pattern: &str,
    path: &str,
    hidden: bool,
    limits: Limits,
    options: GlobOptions,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    let root = Path::new(path);
    if !root.is_dir() {
        anyhow::bail!("find_files: path is not a directory: {path}");
    }
    let pattern = pattern.trim_end_matches('/');
    let (entries, cut) = walk::walk_depth(root, hidden, limits.entries, options.max_depth, cancel);
    // A stopped turn answers nothing rather than a list the model would read as
    // complete; the wording is the crate's own for every stopped read.
    if cut == Some(walk::Cut::Cancelled) {
        anyhow::bail!("find_files: cancelled");
    }
    let mut hits: Vec<String> = Vec::new();
    let mut stopped_at_results = false;
    for entry in entries {
        // The kind is filtered before the ceiling, so a caller asking for
        // directories does not spend its five hundred paths on the files it is
        // about to discard.
        if !options.entry.accepts(entry.is_dir) {
            continue;
        }
        if hits.len() >= limits.results {
            stopped_at_results = true;
            break;
        }
        if walk::glob_filter_match(pattern, &entry.rel) {
            let mut display = display_join(path, &entry.rel);
            if entry.is_dir {
                display.push('/');
            }
            hits.push(display);
        }
    }
    let cut_entries = cut == Some(walk::Cut::Entries);
    if hits.is_empty() && !cut_entries {
        // The default wording is kept exactly, and a narrowed call says what it
        // narrowed: "no paths match" would be the wrong sentence for an answer
        // that only ever considered directories.
        return Ok(format!(
            "no {} match {:?} under {} (hidden and gitignored paths are skipped unless hidden=true; \
             a pattern without / matches the file name at any depth, otherwise it matches the path relative to {})",
            options.entry.words(),
            pattern,
            path,
            path
        ));
    }
    hits.sort();
    let total = hits.len();
    let mut out = hits.join("\n");
    if !hits.is_empty() {
        out.push_str(&format!("\n[{total} paths]"));
    }
    // Say which ceiling stopped the call, in the terms the model needs to ask a
    // smaller question: a shorter list that does not say why it is short is worse
    // than no list at all.
    if stopped_at_results {
        out.push_str(&format!(
            "\n[stopped at {} paths: more than one call returns; narrow the pattern, or point \
             path at a subdirectory]",
            limits.results
        ));
    }
    if cut_entries {
        out.push_str(&format!(
            "\n[the walk stopped after {} entries: the tree is larger than one call reads, so a \
             matching path deeper in it was not seen; point path at a subdirectory, or narrow the \
             pattern]",
            limits.entries
        ));
    }
    let hint = "Narrow the pattern or point path at a subdirectory.";
    Ok(budget::truncate_head(out.trim_start_matches('\n'), hint))
}

/// The most entries one `list_dir` call prints when it is asked to go deeper
/// than one level.
///
/// A tree listing is the one read whose output grows with the tree rather than
/// with the question, so it needs a ceiling the single-level listing never
/// needed. Two thousand lines is already more than a model reads in one turn and
/// comfortably more than the shape of a project needs at depth two, and the
/// answer says when the ceiling stopped it.
const MAX_LS_TREE_ENTRIES: usize = 2_000;

/// The deepest `list_dir` will descend, whatever the caller asks for.
///
/// The entry ceiling bounds the output but not the work: a depth of forty over a
/// directory of ten subdirectories each is a walk of the whole tree to print its
/// first two thousand names. Five levels is more than enough to see a project's
/// shape, and a caller who needs more points `path` lower down.
pub const MAX_LS_DEPTH: usize = 5;

/// What one `list_dir` call asks for beyond the default single-level listing.
///
/// All three are additive: the default value of each is exactly what the tool
/// did before they existed, and `ls` with the default prints the same bytes it
/// always printed.
#[derive(Debug, Clone, Copy)]
pub struct LsOptions {
    /// List subdirectories only, no files.
    pub dirs_only: bool,
    /// Levels below `path` to list; 1 is the directory itself.
    pub depth: usize,
    /// Print a line's own file and subdirectory counts beside it.
    pub summary: bool,
}

impl Default for LsOptions {
    fn default() -> Self {
        Self {
            dirs_only: false,
            depth: 1,
            summary: false,
        }
    }
}

pub fn ls_with(path: &str, options: LsOptions) -> Result<String> {
    let root = Path::new(path);
    if root.is_file() {
        let size = std::fs::metadata(root).map(|m| m.len()).unwrap_or(0);
        return Ok(format!("{path} ({size} bytes, file)"));
    }
    if !root.is_dir() {
        anyhow::bail!("list_dir: path does not exist: {path}");
    }
    if options.depth > 1 {
        return ls_tree(path, root, options);
    }
    let read = std::fs::read_dir(root).with_context(|| format!("list_dir: cannot read {path}"))?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut hidden_state = 0usize;
    // Files that are there but not printed, because the call asked for
    // directories only. Counted so an empty answer can say which kind of empty it
    // is.
    let mut files_present = 0usize;
    for entry in read.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().to_string();
        // Aivora's own directory inside the workspace is state, not project
        // content, so a listing does not offer it — the walker behind
        // `find_files` and `search_text` skips it the same way, and `hidden`
        // does not change either answer. `read_file` still reads a file in it by
        // name, which is how a project's own config is meant to be reached.
        if crate::state::is_workspace_state_dir(&name) {
            hidden_state += 1;
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            let mut line = format!("{name}/");
            if options.summary {
                line.push_str(&counts_suffix(&entry.path()));
            }
            dirs.push(line);
        } else {
            files_present += 1;
            if options.dirs_only {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            files.push(format!("{name} ({size} bytes)"));
        }
    }
    dirs.sort();
    files.sort();
    let total = dirs.len() + files.len();
    if total == 0 {
        // A directory holding only Aivora's own folder is not empty, and saying
        // so would read as a directory the user never populated.
        return Ok(if options.dirs_only && files_present > 0 {
            // Not empty, and not empty of directories either: the caller asked
            // for a kind this directory does not hold, which is a different
            // answer from "nothing here".
            format!(
                "{path} holds no subdirectories: {} here, hidden by dirsOnly",
                count_of(files_present, "file")
            )
        } else if hidden_state > 0 {
            format!(
                "{path} holds only Aivora's own {} directory, which listings skip",
                crate::state::WORKSPACE_STATE_DIR
            )
        } else {
            format!("{path} is empty")
        });
    }
    let mut lines = dirs;
    lines.extend(files);
    let mut out = lines.join("\n");
    // The footer is the one line whose wording a caller may already parse, so the
    // plain listing keeps exactly the one it had and only the summary adds the
    // counts it is being asked for.
    if options.summary {
        let (all_files, all_dirs) = counts(root);
        out.push_str(&format!(
            "\n[{total} entries in {path}: {}, {}]",
            count_of(all_files, "file"),
            directories(all_dirs)
        ));
    } else {
        out.push_str(&format!("\n[{total} entries in {path}]"));
    }
    Ok(budget::truncate_head(
        &out,
        "Point path at a subdirectory, or use find_files to filter by name.",
    ))
}

/// The listing of more than one level: a tree, one line per entry, indented by
/// its level, with the same `name/` and `name (N bytes)` shapes at every depth.
///
/// Depth-first and grouped the way the one-level listing groups: a directory's
/// own entries follow it, so a chain of nested directories reads as an outline of
/// the tree rather than a flat list wearing indentation.
fn ls_tree(path: &str, root: &Path, options: LsOptions) -> Result<String> {
    let mut lines: Vec<String> = Vec::new();
    let depth = options.depth.clamp(1, MAX_LS_DEPTH);
    count_tree(root, 1, depth, &options, &mut lines);
    let total = lines.len();
    if total == 0 {
        return Ok(format!("{path} holds nothing to list at depth {depth}"));
    }
    let mut out = lines.join("\n");
    out.push_str(&format!("\n[{total} entries in {path}, depth {depth}]"));
    if total >= MAX_LS_TREE_ENTRIES {
        // Said in the terms the caller needs to ask a smaller question, the way
        // every other stopped read in this crate says it.
        out.push_str(&format!(
            "\n[stopped at {MAX_LS_TREE_ENTRIES} entries: point path at a subdirectory, or use a \
             smaller depth]"
        ));
    }
    Ok(budget::truncate_head(
        &out,
        "Point path at a subdirectory, or use a smaller depth.",
    ))
}

/// Fill `lines` with the entries of `dir`, which sits at `level`, and of the
/// directories below it until `depth`. Returns whether the entry ceiling was
/// reached.
fn count_tree(
    dir: &Path,
    level: usize,
    depth: usize,
    options: &LsOptions,
    lines: &mut Vec<String>,
) -> bool {
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        // A directory the process may not read is left out rather than failing
        // the whole listing: one unreadable folder under a project should not
        // cost the caller the shape of the rest of it.
        Err(_) => return false,
    };
    let indent = "  ".repeat(level - 1);
    let mut subdirs: Vec<std::path::PathBuf> = Vec::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    for entry in read.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().to_string();
        // The same two rules as everywhere in this crate: Aivora's own directory
        // is state, and `.git/` is never read.
        if crate::state::is_workspace_state_dir(&name) || name == ".git" {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            subdirs.push(entry.path());
        } else {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            files.push((name, size));
        }
    }
    subdirs.sort();
    files.sort();
    for sub in &subdirs {
        if lines.len() >= MAX_LS_TREE_ENTRIES {
            return true;
        }
        let name = sub
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut line = format!("{indent}{name}/");
        if options.summary {
            line.push_str(&counts_suffix(sub));
        }
        lines.push(line);
        if level < depth && count_tree(sub, level + 1, depth, options, lines) {
            return true;
        }
    }
    if !options.dirs_only {
        for (name, size) in files {
            if lines.len() >= MAX_LS_TREE_ENTRIES {
                return true;
            }
            lines.push(format!("{indent}{name} ({size} bytes)"));
        }
    }
    false
}

/// ` [3 files, 2 directories]` for the directory at `dir`, or nothing when it
/// holds neither.
fn counts_suffix(dir: &Path) -> String {
    let (files, dirs) = counts(dir);
    if files == 0 && dirs == 0 {
        return " [empty]".to_string();
    }
    format!(" [{}, {}]", count_of(files, "file"), directories(dirs))
}

/// How many files and how many subdirectories `dir` holds, counted the way a
/// listing shows them: Aivora's own state directory is not a subdirectory the
/// user put there, so it is not counted.
fn counts(dir: &Path) -> (usize, usize) {
    let mut files = 0usize;
    let mut dirs = 0usize;
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().to_string();
            if crate::state::is_workspace_state_dir(&name) {
                continue;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs += 1;
            } else {
                files += 1;
            }
        }
    }
    (files, dirs)
}

/// `1 file` / `3 files`: the count and its noun, because a summary that reads
/// "1 files" reads like a bug in the tool.
fn count_of(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("{n} {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// `1 directory` / `3 directories`: the plural of a noun ending in `y`.
fn directories(n: usize) -> String {
    if n == 1 {
        format!("{n} directory")
    } else {
        format!("{n} directories")
    }
}

/// Join the user-supplied root with a relative path for display,
/// normalizing separators to `/`. A root of `.` displays bare
/// relative paths.
fn display_join(root: &str, rel: &str) -> String {
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    if rel.is_empty() {
        return root.to_string();
    }
    if root.is_empty() || root == "." {
        rel.to_string()
    } else {
        format!("{root}/{rel}")
    }
}

fn cut_line(line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let cut: String = line.chars().take(MAX_LINE_CHARS).collect();
    format!("{cut}...[line truncated]")
}

/// One line of bytes with its own terminator taken off, `\r\n` included.
///
/// A line read by `read_until` carries the `\n` that ended it, and the `\r` of a
/// file written on Windows. Both belong to the file's shape, not to its text: a
/// pattern anchored with `$` must match the same way in either kind of file.
fn trim_line_end(raw: &[u8]) -> &[u8] {
    let mut end = raw.len();
    if end > 0 && raw[end - 1] == b'\n' {
        end -= 1;
    }
    if end > 0 && raw[end - 1] == b'\r' {
        end -= 1;
    }
    &raw[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of `files` empty files, under a directory of the test's own.
    fn tree(tag: &str, files: usize) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("aivora-search-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for n in 0..files {
            std::fs::write(root.join(format!("note-{n:04}.txt")), "").unwrap();
        }
        root
    }

    /// The result ceiling is what the answer holds, no more, and the answer says
    /// the search stopped there.
    #[test]
    fn the_result_ceiling_is_the_number_of_paths_returned() {
        // Given a tree of five files and a ceiling of two results.
        let root = tree("results", 5);
        let path = root.to_string_lossy().to_string();

        // When the tree holds more matches than the ceiling allows.
        let out = glob_with(
            "*.txt",
            &path,
            false,
            Limits {
                results: 2,
                entries: 100,
            },
            GlobOptions::default(),
            None,
        )
        .expect("the search runs");

        // Then exactly two paths come back, and the note says why.
        let listed = out.lines().filter(|line| line.ends_with(".txt")).count();
        assert_eq!(listed, 2, "{out}");
        assert!(out.contains("[2 paths]"), "{out}");
        assert!(out.contains("[stopped at 2 paths"), "{out}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A listing does not offer Aivora's own directory, and a directory holding
    /// nothing else says so instead of reading as empty.
    #[test]
    fn a_listing_skips_aivoras_own_directory() {
        // Given a directory whose only entry is Aivora's leftover state.
        let root = tree("ls-state", 1);
        let state = root.join(crate::state::WORKSPACE_STATE_DIR);
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("events.sqlite"), "rows").unwrap();
        let path = root.to_string_lossy().to_string();

        // When it is listed.
        let out = ls_with(&path, LsOptions::default()).expect("the listing runs");

        // Then the project's file is listed and Aivora's directory is not.
        assert!(out.contains("note-0000.txt"), "{out}");
        assert!(!out.contains(".aivora"), "{out}");

        // And a directory holding only Aivora's own folder is not "empty".
        let only_state =
            std::env::temp_dir().join(format!("aivora-ls-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&only_state);
        std::fs::create_dir_all(only_state.join(".aivora")).unwrap();
        let out =
            ls_with(&only_state.to_string_lossy(), LsOptions::default()).expect("the listing runs");
        assert!(out.contains("only"), "{out}");
        assert!(!out.contains("is empty"), "{out}");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&only_state);
    }

    /// A walk ceiling reached before the results are found is reported too: a short
    /// list must say whether the tree or the ceiling made it short.
    #[test]
    fn a_walk_that_reaches_its_ceiling_is_reported_as_a_short_list() {
        // Given a tree of six files and a walk ceiling of two entries.
        let root = tree("entries", 6);
        let path = root.to_string_lossy().to_string();

        // When it is searched.
        let out = glob_with(
            "*.txt",
            &path,
            false,
            Limits {
                results: 100,
                entries: 2,
            },
            GlobOptions::default(),
            None,
        )
        .expect("the search runs");

        // Then the answer says the walk stopped, and it is shorter than the tree.
        assert!(out.contains("[the walk stopped after 2 entries"), "{out}");
        let listed = out.lines().filter(|line| line.ends_with(".txt")).count();
        assert!(listed < 6, "the walk stopped early: {out}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A directory built from a list of paths, all empty files, in a directory of
    /// the test's own.
    fn scaffold(tag: &str, dirs: &[&str], files: &[&str]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("aivora-ls-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for dir in dirs {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in files {
            std::fs::write(root.join(file), "").unwrap();
        }
        root
    }

    /// A call that names none of the new arguments prints exactly the bytes the
    /// listing printed before they existed.
    ///
    /// Asserted as the whole string rather than as a few `contains`, because the
    /// promise is that an existing caller cannot tell the extension happened:
    /// the order (directories, then files), the trailing slash, the sizes and
    /// the footer are all part of that answer.
    #[test]
    fn the_plain_listing_is_the_one_it_always_printed() {
        // Given a directory holding one subdirectory and two files.
        let root = scaffold("plain", &["sub"], &["note-a.txt", "note-b.txt"]);
        let path = root.to_string_lossy().to_string();

        // When it is listed with no arguments beyond the path.
        let out = ls_with(&path, LsOptions::default()).expect("the listing runs");

        // Then the answer is the historical one, line for line.
        assert_eq!(
            out,
            format!("sub/\nnote-a.txt (0 bytes)\nnote-b.txt (0 bytes)\n[3 entries in {path}]"),
            "{out}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `dirsOnly` leaves the files out, and a directory that holds only files
    /// says which kind of empty it is instead of reading as an empty directory.
    #[test]
    fn dirs_only_lists_directories_and_explains_what_it_hid() {
        // Given a directory with one subdirectory and two files.
        let root = scaffold("dirs-only", &["sub"], &["note-a.txt", "note-b.txt"]);
        let path = root.to_string_lossy().to_string();

        // When it is listed for directories only.
        let out = ls_with(
            &path,
            LsOptions {
                dirs_only: true,
                ..LsOptions::default()
            },
        )
        .expect("the listing runs");

        // Then the subdirectory is listed and no file is.
        assert!(out.contains("sub/"), "{out}");
        assert!(!out.contains("note-a.txt"), "{out}");
        assert!(out.contains("[1 entries in"), "{out}");

        // And a directory of files only does not read as an empty directory.
        let files_only = scaffold("dirs-only-files", &[], &["a.txt", "b.txt"]);
        let out = ls_with(
            &files_only.to_string_lossy(),
            LsOptions {
                dirs_only: true,
                ..LsOptions::default()
            },
        )
        .expect("the listing runs");
        assert!(out.contains("no subdirectories"), "{out}");
        assert!(out.contains("2 files"), "{out}");
        assert!(!out.contains("is empty"), "{out}");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&files_only);
    }

    /// A depth of two lists the level below and indents it, and stops there: the
    /// third level is what the caller did not ask for.
    #[test]
    fn a_depth_lists_the_levels_below_it_and_stops() {
        // Given a tree two levels deep.
        let root = scaffold(
            "depth",
            &["src", "src/deep"],
            &["readme.md", "src/lib.rs", "src/deep/buried.rs"],
        );
        let path = root.to_string_lossy().to_string();

        // When it is listed at depth 2.
        let out = ls_with(
            &path,
            LsOptions {
                depth: 2,
                ..LsOptions::default()
            },
        )
        .expect("the listing runs");

        // Then the first level is unindented, the second is indented, and the
        // third is absent.
        assert!(out.lines().any(|line| line == "src/"), "{out}");
        assert!(
            out.lines()
                .any(|line| line.starts_with("  lib.rs (0 bytes)")),
            "{out}"
        );
        assert!(out.lines().any(|line| line == "  deep/"), "{out}");
        assert!(out.contains("readme.md"), "{out}");
        assert!(
            !out.contains("buried.rs"),
            "depth 2 stops at level two: {out}"
        );
        assert!(out.contains("depth 2"), "the depth is named: {out}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `summary` counts each directory's own contents, and the footer counts the
    /// whole level — the numbers a model needs to know the shape of a project
    /// without listing every directory in it.
    #[test]
    fn summary_writes_the_counts_of_each_directory() {
        // Given a directory holding one subdirectory of two files, and one file.
        let root = scaffold("summary", &["sub"], &["sub/a.txt", "sub/b.txt", "top.txt"]);
        let path = root.to_string_lossy().to_string();

        // When it is listed with a summary.
        let out = ls_with(
            &path,
            LsOptions {
                summary: true,
                ..LsOptions::default()
            },
        )
        .expect("the listing runs");

        // Then the subdirectory carries its own counts, and the footer totals.
        assert!(out.contains("sub/ [2 files, 0 directories]"), "{out}");
        assert!(out.contains("1 file, 1 directory]"), "{out}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `entryType` answers files or directories alone, so a caller looking for
    /// one kind does not have to discard the other.
    #[test]
    fn find_files_returns_only_the_kind_asked_for() {
        // Given a directory with a subdirectory and a file of the same stem. The
        // subdirectory is not named after a build or dependency directory: the
        // walker skips those whatever `.gitignore` says, and this test is about
        // the entry kind.
        let root = scaffold("entry-type", &["sub"], &["sub.txt"]);
        let path = root.to_string_lossy().to_string();

        // When each kind is asked for in turn.
        let files = glob_matching(
            "*",
            &path,
            false,
            GlobOptions {
                entry: EntryType::File,
                ..GlobOptions::default()
            },
            None,
        )
        .expect("the search runs");
        let dirs = glob_matching(
            "*",
            &path,
            false,
            GlobOptions {
                entry: EntryType::Dir,
                ..GlobOptions::default()
            },
            None,
        )
        .expect("the search runs");

        // Then each answer holds its own kind and nothing else. A directory is
        // the entry that ends with the slash, as it does in every listing.
        assert!(files.contains("sub.txt"), "{files}");
        assert!(!files.contains("sub/"), "{files}");
        assert!(dirs.contains("sub/"), "{dirs}");
        assert!(!dirs.contains("sub.txt"), "{dirs}");

        // And a kind the tree does not hold says which kind was missing.
        let none = glob_matching(
            "*.rs",
            &path,
            false,
            GlobOptions {
                entry: EntryType::Dir,
                ..GlobOptions::default()
            },
            None,
        )
        .expect("the search runs");
        assert!(none.contains("no directories match"), "{none}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `maxDepth` stops the walk: the file one level lower is found, the one two
    /// levels lower is not, because the caller asked only for the top of the tree.
    #[test]
    fn max_depth_stops_the_walk() {
        // Given a tree with a text file at each of three levels.
        let root = scaffold(
            "max-depth",
            &["one", "one/two"],
            &["top.txt", "one/middle.txt", "one/two/deep.txt"],
        );
        let path = root.to_string_lossy().to_string();

        // When the walk is stopped two levels below the root.
        let out = glob_matching(
            "*.txt",
            &path,
            false,
            GlobOptions {
                max_depth: Some(2),
                ..GlobOptions::default()
            },
            None,
        )
        .expect("the search runs");

        // Then the top and middle files are found and the deep one is not.
        assert!(out.contains("top.txt"), "{out}");
        assert!(out.contains("middle.txt"), "{out}");
        assert!(!out.contains("deep.txt"), "{out}");

        // And the same call without a depth is the whole tree, which is what
        // makes the depth worth asking for.
        let all = glob_matching("*.txt", &path, false, GlobOptions::default(), None)
            .expect("the search runs");
        assert!(all.contains("deep.txt"), "{all}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
