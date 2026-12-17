//! grep, glob and ls: the read-only discovery tools. All three
//! share the walker in `walk.rs` (hidden + gitignore rules) and the
//! output budget in `budget.rs`.

use crate::budget;
use crate::walk;
use anyhow::{Context, Result};
use std::path::Path;

/// grep stops after this many results (match lines, files, or
/// per-file count lines, depending on output mode).
const MAX_RESULTS: usize = 500;
/// A single matched line is cut at this many characters.
const MAX_LINE_CHARS: usize = 2_000;

pub fn grep(
    pattern: &str,
    path: &str,
    glob: Option<&str>,
    ignore_case: bool,
    output_mode: &str,
    hidden: bool,
) -> Result<String> {
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| anyhow::anyhow!("grep: invalid regex {:?}: {}", pattern, e))?;

    let root = Path::new(path);
    // (display path, file path) pairs to search.
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    if root.is_file() {
        files.push((display_join(path, ""), root.to_path_buf()));
    } else if root.is_dir() {
        for entry in walk::walk(root, hidden) {
            if entry.is_dir {
                continue;
            }
            if glob.is_some_and(|g| !walk::glob_filter_match(g, &entry.rel)) {
                continue;
            }
            files.push((display_join(path, &entry.rel), entry.path));
        }
    } else {
        anyhow::bail!("grep: path does not exist: {path}");
    }

    let mut lines: Vec<String> = Vec::new();
    let mut total_matches = 0usize;
    let mut capped = false;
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
                Ok(buf) => is_binary(buf),
                Err(_) => continue,
            }
        };
        if binary {
            continue;
        }
        let mut file_matches = 0usize;
        for (idx, line) in std::io::BufRead::lines(reader).enumerate() {
            let line = match line {
                Ok(l) => l,
                Err(_) => continue, // non-UTF8 line: skip, keep going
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
                lines.push(format!(
                    "{}:{}:{}",
                    display,
                    idx + 1,
                    cut_line(&line)
                ));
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

    if lines.is_empty() && !capped {
        return Ok(format!(
            "no matches for /{pattern}/ under {path} (hidden and gitignored files are skipped unless hidden=true)"));
    }
    let mut out = lines.join("\n");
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
    Ok(budget::truncate_head(
        &out,
        "Narrow with a more specific pattern, path, or glob, or use outputMode=files/count.",
    ))
}

pub fn glob(pattern: &str, path: &str, hidden: bool) -> Result<String> {
    let root = Path::new(path);
    if !root.is_dir() {
        anyhow::bail!("glob: path is not a directory: {path}");
    }
    let pattern = pattern.trim_end_matches('/');
    let mut hits: Vec<String> = Vec::new();
    for entry in walk::walk(root, hidden) {
        if walk::glob_filter_match(pattern, &entry.rel) {
            let mut display = display_join(path, &entry.rel);
            if entry.is_dir {
                display.push('/');
            }
            hits.push(display);
        }
    }
    hits.sort();
    if hits.is_empty() {
        return Ok(format!(
            "no paths match {:?} under {} (hidden and gitignored paths are skipped unless hidden=true; \
             a pattern without / matches the file name at any depth, otherwise it matches the path relative to {})",
            pattern, path, path
        ));
    }
    let total = hits.len();
    let mut out = hits.join("\n");
    out.push_str(&format!("\n[{total} paths]"));
    Ok(budget::truncate_head(
        &out,
        "Narrow the pattern or point path at a subdirectory.",
    ))
}

pub fn ls(path: &str) -> Result<String> {
    let root = Path::new(path);
    if root.is_file() {
        let size = std::fs::metadata(root).map(|m| m.len()).unwrap_or(0);
        return Ok(format!("{path} ({size} bytes, file)"));
    }
    if !root.is_dir() {
        anyhow::bail!("ls: path does not exist: {path}");
    }
    let read = std::fs::read_dir(root).with_context(|| format!("ls: cannot read {path}"))?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for entry in read.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().to_string();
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
        return Ok(format!("{path} is empty"));
    }
    let mut lines = dirs;
    lines.extend(files);
    let mut out = lines.join("\n");
    out.push_str(&format!("\n[{total} entries in {path}]"));
    Ok(budget::truncate_head(
        &out,
        "Point path at a subdirectory, or use glob to filter by name.",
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

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8_192).any(|b| *b == 0)
}

fn cut_line(line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let cut: String = line.chars().take(MAX_LINE_CHARS).collect();
    format!("{cut}...[line truncated]")
}
