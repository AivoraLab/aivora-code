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

fn collect_skill_files(
    dir: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    // Guard against symlink cycles: each real directory once per root.
    let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(key) {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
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

