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

pub fn glob(
    pattern: &str,
    path: &str,
    hidden: bool,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    glob_with(pattern, path, hidden, Limits::shipped(), cancel)
}

/// The search itself, with the ceilings handed in.
fn glob_with(
    pattern: &str,
    path: &str,
    hidden: bool,
    limits: Limits,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    let root = Path::new(path);
    if !root.is_dir() {
        anyhow::bail!("find_files: path is not a directory: {path}");
    }
    let pattern = pattern.trim_end_matches('/');
    let (entries, cut) = walk::walk_limited(root, hidden, limits.entries, cancel);
    // A stopped turn answers nothing rather than a list the model would read as
    // complete; the wording is the crate's own for every stopped read.
    if cut == Some(walk::Cut::Cancelled) {
        anyhow::bail!("find_files: cancelled");
    }
    let mut hits: Vec<String> = Vec::new();
    let mut stopped_at_results = false;
    for entry in entries {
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
        return Ok(format!(
            "no paths match {:?} under {} (hidden and gitignored paths are skipped unless hidden=true; \
             a pattern without / matches the file name at any depth, otherwise it matches the path relative to {})",
            pattern, path, path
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

pub fn ls(path: &str) -> Result<String> {
    let root = Path::new(path);
    if root.is_file() {
        let size = std::fs::metadata(root).map(|m| m.len()).unwrap_or(0);
        return Ok(format!("{path} ({size} bytes, file)"));
    }
    if !root.is_dir() {
        anyhow::bail!("list_dir: path does not exist: {path}");
    }
    let read = std::fs::read_dir(root).with_context(|| format!("list_dir: cannot read {path}"))?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut hidden_state = 0usize;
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
            dirs.push(format!("{name}/"));
        } else {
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
        return Ok(if hidden_state > 0 {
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
    out.push_str(&format!("\n[{total} entries in {path}]"));
    Ok(budget::truncate_head(
        &out,
        "Point path at a subdirectory, or use find_files to filter by name.",
    ))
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
        let out = ls(&path).expect("the listing runs");

        // Then the project's file is listed and Aivora's directory is not.
        assert!(out.contains("note-0000.txt"), "{out}");
        assert!(!out.contains(".aivora"), "{out}");

        // And a directory holding only Aivora's own folder is not "empty".
        let only_state =
            std::env::temp_dir().join(format!("aivora-ls-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&only_state);
        std::fs::create_dir_all(only_state.join(".aivora")).unwrap();
        let out = ls(&only_state.to_string_lossy()).expect("the listing runs");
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
            None,
        )
        .expect("the search runs");

        // Then the answer says the walk stopped, and it is shorter than the tree.
        assert!(out.contains("[the walk stopped after 2 entries"), "{out}");
        let listed = out.lines().filter(|line| line.ends_with(".txt")).count();
        assert!(listed < 6, "the walk stopped early: {out}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
