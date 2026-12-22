//! Skills: reusable instruction packs discovered as `SKILL.md` files
//! under the skill roots (see [`crate::skill_dirs`]). Only the
//! frontmatter (`name`, `description`, `disable-model-invocation`)
//! is read up front; enabled skills are listed in the system prompt
//! with their path so the model can read the full file when a task
//! matches. The parser is deliberately tiny: `key: value` lines
//! between `---` fences, no YAML dependency.

use crate::skill_dirs;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// Path of the `SKILL.md` file itself.
    pub path: PathBuf,
    /// Frontmatter `disable-model-invocation: true`: the skill stays
    /// out of the system prompt (user-invoked only, once that exists).
    pub disable_model_invocation: bool,
}

impl Skill {
    pub fn enabled(&self) -> bool {
        !self.disable_model_invocation
    }
}

/// Discover skills for project dir `cwd`. Roots are scanned global
/// first, project last; on a name clash the later (closer) root wins.
/// Result is sorted by name for a stable prompt and listing.
pub fn discover_skills(cwd: &Path) -> Vec<Skill> {
    let mut by_name: BTreeMap<String, Skill> = BTreeMap::new();
    for root in skill_dirs(cwd) {
        let mut visited: HashSet<PathBuf> = HashSet::new();
        let mut found: Vec<PathBuf> = Vec::new();
        collect_skill_files(&root, 0, &mut visited, &mut found);
        found.sort();
        for path in found {
            if let Some(skill) = parse_skill_file(&path) {
                by_name.insert(skill.name.clone(), skill);
            }
        }
    }
    by_name.into_values().collect()
}

const MAX_DEPTH: usize = 8;

/// Collect every `SKILL.md` under `dir`.
///
/// The walk is the slow part of startup — a skill root installed by a package
/// manager holds thousands of files around a handful of skills — so it asks the
/// filesystem for nothing it was not already handed: `read_dir` reports each
/// entry's type, and only a link is resolved, because a link is the only way a
/// directory can be reached twice and the only case where the type the
/// enumeration reports is not the whole story. Asking `Path::is_dir` of every
/// entry and canonicalizing every directory, which this did, costs a real
/// system call each, on a tree where almost all of them are files nobody wants.
fn collect_skill_files(
    dir: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut children: Vec<(PathBuf, std::fs::FileType)> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            Some((entry.path(), kind))
        })
        .collect();
    children.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, kind) in children {
        if kind.is_symlink() {
            // Follow the link — that is how a skill pack kept outside the root
            // is installed — but resolve it first: its target is its identity,
            // so two links to one directory are walked once and a link back up
            // the tree cannot loop.
            let target = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if target.is_dir() && visited.insert(target.clone()) {
                collect_skill_files(&target, depth + 1, visited, out);
            }
            continue;
        }
        if kind.is_dir() {
            collect_skill_files(&path, depth + 1, visited, out);
        } else if path.file_name().map(|n| n == "SKILL.md").unwrap_or(false) {
            out.push(path);
        }
    }
}

fn parse_skill_file(path: &Path) -> Option<Skill> {
    let text = std::fs::read_to_string(path).ok()?;
    let (name, description, disabled) = parse_frontmatter(&text);
    let fallback_name = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".to_string());
    Some(Skill {
        name: name.filter(|n| !n.is_empty()).unwrap_or(fallback_name),
        description: description.unwrap_or_default(),
        path: path.to_path_buf(),
        disable_model_invocation: disabled,
    })
}

/// Returns (name, description, disable-model-invocation).
fn parse_frontmatter(text: &str) -> (Option<String>, Option<String>, bool) {
    let mut name = None;
    let mut description = None;
    let mut disabled = false;

    let mut lines = text.lines();
    match lines.next() {
        Some(first) if first.trim() == "---" => {}
        _ => return (name, description, disabled),
    }
    for line in lines {
        let line = line.trim_end();
        if line.trim() == "---" {
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = unquote(value.trim());
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = Some(value),
            "disable-model-invocation" => {
                disabled = matches!(value.to_lowercase().as_str(), "true" | "yes" | "1");
            }
            _ => {}
        }
    }
    (name, description, disabled)
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

/// System-prompt section listing enabled skills, or "" when there are
/// none. Name + description tell the model when a skill applies; the
/// path lets it read the full instructions with the read tool.
pub fn format_skills_for_prompt(skills: &[Skill]) -> String {
    let enabled: Vec<&Skill> = skills.iter().filter(|s| s.enabled()).collect();
    if enabled.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "Available skills. When a task matches a skill's description, \
         read its SKILL.md file first and follow it:\n",
    );
    for skill in enabled {
        out.push_str(&format!(
            "- {}: {} ({})\n",
            skill.name,
            skill.description,
            skill.path.display()
        ));
    }
    out.trim_end().to_string()
}
