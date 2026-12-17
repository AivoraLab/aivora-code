//! Context files: standing instructions the user keeps next to their
//! code (`AGENTS.md`, `CLAUDE.md`, `CLAUDE.local.md`) plus the prompt
//! override channels (`SYSTEM.md` replaces, `APPEND_SYSTEM.md` adds).
//!
//! Load order is global first, then every ancestor directory from the
//! filesystem root down to the project dir, so the closest file is
//! read last and can refine what came before. Identical paths and
//! identical contents are de-duplicated (a symlinked or copied file
//! should not repeat itself in the prompt).

use crate::aivora_home;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const CONTEXT_FILE_NAMES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "CLAUDE.local.md"];

#[derive(Debug, Clone)]
pub struct ContextFile {
    pub path: PathBuf,
    pub content: String,
}

/// Prompt override channels found on disk.
#[derive(Debug, Clone, Default)]
pub struct PromptFiles {
    /// `SYSTEM.md` body (project dir wins over agent dir), replacing
    /// the built-in system prompt when present.
    pub replace: Option<ContextFile>,
    /// `APPEND_SYSTEM.md` bodies, agent dir first then project dir,
    /// appended after everything else.
    pub append: Vec<ContextFile>,
}

fn read_nonempty(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Identity key for a path: canonical form when the OS can give one
/// (resolves symlinks and `.`/`..`), else the path as written.
fn path_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// All context files for project dir `cwd`, in prompt order:
/// agent dir first, then ancestors root -> cwd. Within one directory
/// the order is AGENTS.md, CLAUDE.md, CLAUDE.local.md.
pub fn load_context_files(cwd: &Path) -> Vec<ContextFile> {
    let mut dirs: Vec<PathBuf> = vec![aivora_home()];
    let mut ancestors: Vec<PathBuf> = cwd
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .collect();
    ancestors.reverse();
    dirs.extend(ancestors);

    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut seen_content: HashSet<String> = HashSet::new();
    let mut out: Vec<ContextFile> = Vec::new();
    for dir in dirs {
        for name in CONTEXT_FILE_NAMES {
            let path = dir.join(name);
            if !seen_paths.insert(path_key(&path)) {
                continue;
            }
            if let Some(content) = read_nonempty(&path) {
                if !seen_content.insert(content.trim().to_string()) {
                    continue;
                }
                out.push(ContextFile { path, content });
            }
        }
    }
    out
}

/// `SYSTEM.md` / `APPEND_SYSTEM.md` from the project dir and agent dir.
pub fn load_prompt_files(cwd: &Path) -> PromptFiles {
    let home = aivora_home();
    let replace = [cwd.join("SYSTEM.md"), home.join("SYSTEM.md")]
        .into_iter()
        .find_map(|path| {
            read_nonempty(&path).map(|content| ContextFile { path, content })
        });

    let mut append = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for path in [home.join("APPEND_SYSTEM.md"), cwd.join("APPEND_SYSTEM.md")] {
        if let Some(content) = read_nonempty(&path) {
            if seen.insert(content.trim().to_string()) {
                append.push(ContextFile { path, content });
            }
        }
    }

    PromptFiles { replace, append }
}

