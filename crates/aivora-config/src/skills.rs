//! Skills: reusable instruction packs discovered as `SKILL.md` files
//! under the skill roots (see [`crate::skill_dirs`]). Only the
//! frontmatter (`name`, `description`, `disable-model-invocation`)
//! is read up front; enabled skills are listed in the system prompt
//! with their path so the model can read the full file when a task
//! matches. The parser is deliberately tiny: `key: value` lines and the
//! `key: >` / `key: |` block scalars a real `SKILL.md` writes a long
//! description as, between `---` fences, no YAML dependency.
//!
//! A skill is listed when its frontmatter allows it *and* its name is not in
//! the config's `disabled_skills`; that switch belongs to the user, so the
//! listing here takes the off names as an argument
//! ([`format_skills_for_prompt_for`]) and the panel can edit them
//! ([`set_skill_enabled`]) without a second write path.

use crate::skill_dirs;
use anyhow::Result;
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
    if depth > MAX_DEPTH || is_backup_dir(dir) {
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

/// A directory whose name carries `.bak` holds a copy of a skill, not a skill.
///
/// A pack manager that saves the previous version beside the live one leaves
/// `reverse-engineer-anything.bak-6.8.0-20261209` next to
/// `reverse-engineer-anything`, with the same frontmatter `name`. Discovery
/// keys skills by that name, so the copy would either win outright or shadow
/// the real one, and the model would read stale instructions while the live
/// `SKILL.md` sat unread. The walk therefore skips these subtrees and nothing
/// else: the backup stays on disk for the user to restore or delete.
fn is_backup_dir(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_lowercase().contains(".bak"))
        .unwrap_or(false)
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

    let mut lines = text.lines().peekable();
    match lines.next() {
        Some(first) if first.trim() == "---" => {}
        _ => return (name, description, disabled),
    }
    // `while let`, not `for`, so a block scalar can pull the lines that follow
    // its key out of the same iterator while the loop still continues from the
    // first line after the block.
    while let Some(line) = lines.next() {
        let line = line.trim_end();
        if line.trim() == "---" {
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        // A bare `>`, `|` or one with a chomping indicator says nothing on its
        // own: the value is the block indented under the key. Without this the
        // description of a skill written that way was the two characters `>-`,
        // which is what the prompt listing then printed.
        let value = match block_scalar_header(value) {
            Some((style, chomp)) => read_block(&mut lines, indentation(line), style, chomp),
            None => unquote(value),
        };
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

/// How a block scalar's lines are joined.
#[derive(Clone, Copy)]
enum BlockStyle {
    /// `>`: the lines are prose, so adjacent lines fold into one line.
    Folded,
    /// `|`: the lines keep the line breaks they were written with.
    Literal,
}

/// What a block scalar does with the newlines that end it.
#[derive(Debug, Clone, Copy)]
enum Chomp {
    /// `-`: every trailing newline is dropped.
    Strip,
    /// No indicator: exactly one trailing newline.
    Clip,
    /// `+`: every trailing newline is kept.
    Keep,
}

/// `>` / `|`, an optional chomping indicator, and nothing else.
///
/// Anything longer is not a header this parser understands — `>2-` carries an
/// explicit indentation, which no `SKILL.md` in the wild uses — so it falls
/// through to the single-line path and keeps its old behaviour.
fn block_scalar_header(value: &str) -> Option<(BlockStyle, Chomp)> {
    let mut chars = value.chars();
    let style = match chars.next()? {
        '>' => BlockStyle::Folded,
        '|' => BlockStyle::Literal,
        _ => return None,
    };
    let chomp = match chars.next() {
        None => Chomp::Clip,
        Some('-') => Chomp::Strip,
        Some('+') => Chomp::Keep,
        Some(_) => return None,
    };
    match chars.next() {
        None => Some((style, chomp)),
        Some(_) => None,
    }
}

/// How deep a line is indented, a tab counting as one column.
///
/// YAML forbids tabs for indentation and this parser does not police it: the
/// only two things asked of a depth here are comparing two of them and
/// stripping a shared margin, and one column per tab does both without
/// panicking on a file that has one.
fn indentation(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

/// `line` without up to `margin` leading whitespace chars.
fn strip_indent(line: &str, margin: usize) -> &str {
    let mut cut = 0;
    for (taken, (index, c)) in line.char_indices().enumerate() {
        if taken >= margin || (c != ' ' && c != '\t') {
            break;
        }
        cut = index + c.len_utf8();
    }
    &line[cut..]
}

/// Read the lines of a block scalar: from the key line to the first line not
/// indented deeper than it — the closing `---`, a following key, or the end of
/// the file.
///
/// The block's own margin is the least indentation of its non-empty lines,
/// which is only known once all of them are in hand: `SKILL.md` files in the
/// wild indent content by two spaces, by four, or with a tab, and the value is
/// what is left after that shared margin. A blank line is content — it is a
/// paragraph break in a folded block — and it never ends the block, so the only
/// thing that closes one is a line at or left of the key.
fn read_block(
    lines: &mut std::iter::Peekable<std::str::Lines<'_>>,
    key_indent: usize,
    style: BlockStyle,
    chomp: Chomp,
) -> String {
    let mut block: Vec<&str> = Vec::new();
    while let Some(line) = lines.peek().copied() {
        if !line.trim().is_empty() && indentation(line) <= key_indent {
            break;
        }
        lines.next();
        block.push(line);
    }

    let margin = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| indentation(line))
        .min()
        .unwrap_or(0);
    let content: Vec<String> = block
        .iter()
        .map(|line| strip_indent(line, margin).trim_end().to_string())
        .collect();

    // Trailing blank lines carry nothing but the newlines chomping decides on.
    let trailing = content
        .iter()
        .rev()
        .take_while(|line| line.is_empty())
        .count();
    let core = &content[..content.len() - trailing];
    if core.is_empty() {
        // An empty block is an empty value, whatever its indicator says.
        return String::new();
    }

    let mut out = match style {
        // A blank line between two prose lines is a paragraph break, and it
        // folds to the same single space as any other line break: one space,
        // never two.
        BlockStyle::Folded => core
            .iter()
            .filter(|line| !line.is_empty())
            .map(String::as_str)
            .collect::<Vec<&str>>()
            .join(" "),
        BlockStyle::Literal => core.join("\n"),
    };
    let newlines = match chomp {
        Chomp::Strip => 0,
        Chomp::Clip => 1,
        Chomp::Keep => trailing + 1,
    };
    for _ in 0..newlines {
        out.push('\n');
    }
    out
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

/// The directory name every skill root ends with (see [`crate::skill_dirs`]).
/// The prompt listing reads the root back out of a skill's path by it.
const SKILLS_DIR_NAME: &str = "skills";

/// How many chars of a description reach the prompt, ellipsis included.
///
/// Descriptions in the wild run to 756 bytes; the model only needs enough to
/// decide whether a skill applies, and this listing is paid for on every
/// session's first token.
const MAX_DESCRIPTION_CHARS: usize = 160;

/// Marks a description that was cut, so a truncated line never reads as the
/// skill's whole description.
const ELLIPSIS: char = '…';

/// System-prompt section listing enabled skills, or "" when there are
/// none. Name + description tell the model when a skill applies; the file
/// it has to read is `<root>/<slug>/SKILL.md`, so the listing prints each
/// root once and the skills under it, instead of repeating an absolute
/// path on every line.
///
/// Order is deterministic: roots in the order they first appear in `skills`,
/// skills by name within a root.
///
/// Nothing is switched off here: this is the listing for a caller that has no
/// `disabled_skills` to apply. A caller that does — the `/skills` panel, the
/// run that applies the config — passes it to
/// [`format_skills_for_prompt_for`], which is the same listing minus the names
/// it is given.
pub fn format_skills_for_prompt(skills: &[Skill]) -> String {
    format_skills_for_prompt_for(skills, &[])
}

/// [`format_skills_for_prompt`], without the skills named in `disabled`.
///
/// `disabled` is the switch the user owns: the names in the config's
/// `disabled_skills` plus whatever the current session turned off for itself,
/// which the caller joins before calling — one list, so a name cannot be on in
/// one half of the prompt and missing from the other. A skill whose frontmatter
/// opts out of the prompt stays out either way.
pub fn format_skills_for_prompt_for(skills: &[Skill], disabled: &[String]) -> String {
    format_catalog(skills.iter().filter(|s| in_catalog(s, disabled)))
}

/// The listing itself, over the skills that reach it.
fn format_catalog<'a>(enabled: impl Iterator<Item = &'a Skill>) -> String {
    let enabled: Vec<&Skill> = enabled.collect();
    if enabled.is_empty() {
        return String::new();
    }
    let mut groups: Vec<(PathBuf, Vec<&Skill>)> = Vec::new();
    for skill in enabled {
        let root = skill_root(&skill.path);
        match groups.iter_mut().find(|(known, _)| *known == root) {
            Some((_, group)) => group.push(skill),
            None => groups.push((root, vec![skill])),
        }
    }
    let mut out = String::from(
        "Available skills. Every skill is one file, `<root>/<slug>/SKILL.md`, \
         under one of the roots below, and its `slug` is the name on its line. \
         When a task matches a skill's description, read that file and follow \
         it. A line that ends in a path keeps its SKILL.md elsewhere under its \
         root.\n",
    );
    for (root, mut group) in groups {
        group.sort_by(|a, b| a.name.cmp(&b.name));
        out.push('\n');
        out.push('[');
        out.push_str(&display_root(&root));
        out.push_str("]\n");
        for skill in group {
            out.push_str(&catalog_line(&root, skill));
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// The line one skill contributes to the catalog: its name, its description, and
/// — only where the file is not at the plain `<root>/<slug>/SKILL.md` spot — the
/// relative path to read instead.
///
/// It is a function because two things need the exact same bytes: the listing
/// that goes into the prompt, and the per-skill cost the `/skills` panel shows.
/// An estimate taken over a line that differs from the printed one is an
/// estimate of nothing.
fn catalog_line(root: &Path, skill: &Skill) -> String {
    let mut line = String::from("- ");
    line.push_str(&skill.name);
    line.push_str(": ");
    line.push_str(&truncate_description(&skill.description));
    if let Some(relative) = unusual_location(root, skill) {
        line.push_str(" (");
        line.push_str(&relative);
        line.push(')');
    }
    line
}

/// Bytes one token is worth, as the rough estimate every token count in a run
/// uses. `aivora-agent` holds the same number for `estimate_text_tokens`, which
/// this crate cannot call — it sits below that crate in the graph — so the rule
/// is spelled twice and the two spellings have to stay one rule.
const BYTES_PER_TOKEN: u64 = 4;

/// The estimated tokens of one catalog line: its bytes over
/// [`BYTES_PER_TOKEN`], rounded up, which is the same estimate the context panel
/// spends on the whole listing.
fn line_tokens(line: &str) -> u64 {
    (line.len() as u64).div_ceil(BYTES_PER_TOKEN)
}

/// Whether a skill reaches the prompt catalog: its frontmatter has to allow it,
/// and its name must not be in `disabled`.
///
/// Names are compared as written, because that is what the config stores and
/// what the catalog prints; a skill's name is its identity here, so `PDF` and
/// `pdf` are two names even on a filesystem that would call them one file.
fn in_catalog(skill: &Skill, disabled: &[String]) -> bool {
    skill.enabled() && !disabled.iter().any(|name| name == &skill.name)
}

/// `skills` without the names in `disabled` — what [`format_skills_for_prompt_for`]
/// lists, as values rather than as text.
///
/// Pure: no file is read and nothing is written, so a panel can ask before it
/// shows anything and a store can ask again every turn. Order is the input
/// order, which [`discover_skills`] already sorted by name.
pub fn enabled_skills(skills: &[Skill], disabled: &[String]) -> Vec<Skill> {
    skills
        .iter()
        .filter(|skill| in_catalog(skill, disabled))
        .cloned()
        .collect()
}

/// One row of the `/skills` panel: a discovered skill as the panel lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRow {
    pub name: String,
    /// `"repo"` for a skill the project's own roots hold, `"global"` for one the
    /// user's do.
    pub source: String,
    /// The skill's own one-paragraph description, as its frontmatter wrote it.
    /// Carried so a surface that lists the rows can say what a row is before the
    /// reader switches it; the catalog line and its cost are computed from the
    /// same text, so the two cannot describe different files.
    pub description: String,
    /// Estimated tokens of this skill's line in the catalog — what switching it
    /// off gives back. Counted whether or not it is on, so the panel can say
    /// what turning it on would cost.
    pub tokens: u64,
    pub enabled: bool,
}

/// Every discovered skill as a panel row, in `skills` order.
///
/// `cwd` is the project the panel was opened for, and it is a parameter rather
/// than the process working directory: the roots that decide `source` are the
/// ones [`discover_skills`] walked for *that* directory, and a panel reading
/// `current_dir()` could label a project's own skills global while the run whose
/// prompt it is describing called them repo.
///
/// `disabled` is the same joined list [`format_skills_for_prompt_for`] takes, so
/// the rows and the prompt always agree about what is on.
pub fn skill_rows(cwd: &Path, skills: &[Skill], disabled: &[String]) -> Vec<SkillRow> {
    skills
        .iter()
        .map(|skill| {
            let root = skill_root(&skill.path);
            SkillRow {
                name: skill.name.clone(),
                source: skill_source(cwd, &skill.path).to_string(),
                description: skill.description.clone(),
                tokens: line_tokens(&catalog_line(&root, skill)),
                enabled: in_catalog(skill, disabled),
            }
        })
        .collect()
}

/// Which of the four roots a skill came from, as a word the panel prints.
///
/// The project's roots are all inside `cwd` (`.aivora/skills`,
/// `.agents/skills`) and the global ones are not, so the prefix decides it. A
/// workspace that is itself the home directory is the one spelling where a
/// global root is inside `cwd`; there the skill is the user's, but the panel
/// lists the directory the user opened and both answers name a real place.
fn skill_source(cwd: &Path, path: &Path) -> &'static str {
    if path.starts_with(cwd) {
        "repo"
    } else {
        "global"
    }
}

/// The config key holding the switched-off names: `disabled_skills = ["a", "b"]`.
const DISABLED_SKILLS_KEY: &str = "disabled_skills";

/// Switch `name` on or off in the config at `config_path`, by editing the one
/// key that records it: `disabled_skills`.
///
/// The write is the same one the model panel does — open the document with
/// `toml_edit`, change the one item this was asked about, hand it to
/// [`crate::models`]'s atomic write — so comments, key order and tables this
/// crate has never heard of survive, and a killed run leaves the old file whole.
///
/// `enabled = false` appends the name to the array, creating the array when the
/// file has none and never twice when the name is already there. `enabled =
/// true` takes it out, and when that empties the array the key itself goes: an
/// empty `disabled_skills` and no `disabled_skills` mean the same thing, and the
/// file reads better without the second spelling. Nothing is written when
/// nothing changes — switching on a name that was never off must not create a
/// config file, and must not touch an existing one.
///
/// The one thing this does not keep is a comment written directly above the key
/// in the moment the key is removed: it is the key's own decor, and toml_edit
/// takes it out with the key.
pub fn set_skill_enabled(config_path: &Path, name: &str, enabled: bool) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!(
            "a skill is switched on or off by name, and the name given is empty: the panel \
             passes the name it listed, which is the skill's `name` in its `SKILL.md`"
        );
    }
    let mut doc = crate::models::read_document(config_path)?;
    let changed = match doc.as_table_mut().get_mut(DISABLED_SKILLS_KEY) {
        Some(item) => {
            let Some(array) = item.as_array_mut() else {
                anyhow::bail!(
                    "`{DISABLED_SKILLS_KEY}` in {} is not a list of skill names, so no skill can \
                     be switched there; write it as `{DISABLED_SKILLS_KEY} = [\"name\", ...]` or \
                     remove the key",
                    config_path.display()
                );
            };
            match (position_of(array, name), enabled) {
                // Already in the state that was asked for: nothing to write.
                (Some(_), false) | (None, true) => false,
                (Some(index), true) => {
                    remove_name(array, index);
                    true
                }
                (None, false) => {
                    push_name(array, name);
                    true
                }
            }
        }
        None if enabled => false,
        None => {
            let mut array = toml_edit::Array::new();
            push_name(&mut array, name);
            doc.as_table_mut()
                .insert(DISABLED_SKILLS_KEY, toml_edit::Item::Value(array.into()));
            true
        }
    };
    if !changed {
        return Ok(());
    }
    let emptied = doc
        .as_table()
        .get(DISABLED_SKILLS_KEY)
        .and_then(toml_edit::Item::as_array)
        .is_some_and(toml_edit::Array::is_empty);
    if emptied {
        let _ = doc.as_table_mut().remove(DISABLED_SKILLS_KEY);
    }
    crate::models::write_document(config_path, &doc)
}

/// The index of `name` in `array`, if the array holds it as a string.
fn position_of(array: &toml_edit::Array, name: &str) -> Option<usize> {
    array.iter().position(|value| value.as_str() == Some(name))
}

/// Append `name` to `array`, keeping the layout the user wrote it in.
///
/// An array written on one line stays on one line, and a name added to one
/// written one-per-line starts on a line of its own, indented like its
/// neighbours: pushing with toml_edit's default decor would put the new name
/// after the previous one's comma, mid-line. The prefix comes off the last
/// element, so a comment trailing an element is left where it is either way.
fn push_name(array: &mut toml_edit::Array, name: &str) {
    let multiline = array
        .get(array.len().saturating_sub(1))
        .and_then(|last| last.decor().prefix().and_then(|prefix| prefix.as_str()))
        .filter(|prefix| prefix.contains('\n'))
        .map(str::to_string);
    match multiline {
        Some(prefix) => {
            let mut value = toml_edit::Value::from(name);
            // The suffix stays default: it is the element's own trailing
            // comment, and a new element has none.
            value.decor_mut().set_prefix(prefix);
            array.push_formatted(value);
        }
        None => array.push(name),
    }
}

/// Take the value at `index` out of `array`, keeping the layout of what is left.
///
/// Removing the first element would otherwise leave the second one's leading
/// space in place, so `["a", "b"]` lost its `a` as `[ "b"]`. The removed value's
/// own prefix moves onto the new first element, which is the same whitespace the
/// array opened with.
fn remove_name(array: &mut toml_edit::Array, index: usize) {
    let prefix = array
        .get(index)
        .and_then(|value| value.decor().prefix().cloned());
    array.remove(index);
    if index == 0 {
        if let (Some(prefix), Some(first)) = (prefix, array.get_mut(0)) {
            first.decor_mut().set_prefix(prefix);
        }
    }
}

/// The root a skill's `SKILL.md` was found under: the nearest ancestor whose
/// directory name is `skills`, which all four roots end with.
///
/// Nothing is hardcoded, so a root added later (or a test's temp tree) groups
/// correctly on its own. A path that has no such ancestor falls back to the
/// file's own directory, which still names a place the file can be read from.
fn skill_root(path: &Path) -> PathBuf {
    for ancestor in path.ancestors().skip(1) {
        let is_root = ancestor
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name == SKILLS_DIR_NAME)
            .unwrap_or(false);
        if is_root {
            return ancestor.to_path_buf();
        }
    }
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// A root as the header prints it. An empty root — a bare `SKILL.md` path with
/// no directory at all — would otherwise print as `[]`.
fn display_root(root: &Path) -> String {
    if root.as_os_str().is_empty() {
        ".".to_string()
    } else {
        root.display().to_string()
    }
}

/// The relative path to print beside a skill whose file is not at the plain
/// `<root>/<name>/SKILL.md` spot — `ui-forge/skill/SKILL.md`, say. Without it
/// the model would open the file the header implies, find nothing, and lose
/// the skill.
fn unusual_location(root: &Path, skill: &Skill) -> Option<String> {
    let relative = skill.path.strip_prefix(root).ok()?;
    let expected = Path::new(&skill.name).join("SKILL.md");
    if relative == expected.as_path() {
        return None;
    }
    Some(relative.display().to_string())
}

/// Cut a description to [`MAX_DESCRIPTION_CHARS`], ellipsis included; a
/// description that already fits is returned unchanged.
///
/// The budget is counted in chars, not bytes: a Vietnamese description with
/// diacritics or an emoji is several bytes per char, so a byte offset would
/// panic or split a character in half. The cut is a char boundary by
/// construction, and is pulled back to the previous space when that keeps most
/// of the budget, so a word is not left half-written.
fn truncate_description(description: &str) -> String {
    if description.chars().count() <= MAX_DESCRIPTION_CHARS {
        return description.to_string();
    }
    // One char of the budget belongs to the ellipsis.
    let budget = MAX_DESCRIPTION_CHARS - 1;
    let cut = description
        .char_indices()
        .nth(budget)
        .map(|(index, _)| index)
        .unwrap_or(description.len());
    let head = description[..cut].trim_end();
    let head = match head.rfind(char::is_whitespace) {
        Some(at) if at + 1 >= budget / 2 => head[..at].trim_end(),
        _ => head,
    };
    let mut out = String::with_capacity(head.len() + ELLIPSIS.len_utf8());
    out.push_str(head);
    out.push(ELLIPSIS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aivora-skills-unit-{}-{}-{}",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_skill(dir: &Path, name: &str, description: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("SKILL.md");
        std::fs::write(
            &path,
            format!("---\nname: {name}\ndescription: \"{description}\"\n---\nbody\n"),
        )
        .unwrap();
        path
    }

    fn skill(name: &str, description: &str, path: PathBuf) -> Skill {
        Skill {
            name: name.to_string(),
            description: description.to_string(),
            path,
            disable_model_invocation: false,
        }
    }

    /// A backup of a skill sits beside the real one with the same frontmatter
    /// name, so discovery would hand the model whichever copy it read last —
    /// here the stale one, because `.` sorts before the path separator.
    #[test]
    fn a_backup_directory_is_not_discovered_as_a_skill() {
        let dir = temp_dir("bak");
        let root = dir.join(".aivora").join("skills");
        let name = format!("kept-once-{}", std::process::id());
        let live = write_skill(&root.join(&name), &name, "the live copy");
        write_skill(
            &root.join(format!("{name}.bak-6.8.0-20261209")),
            &name,
            "the stale copy",
        );

        let skills = discover_skills(&dir);
        let ours: Vec<&Skill> = skills.iter().filter(|s| s.path.starts_with(&dir)).collect();
        assert_eq!(ours.len(), 1, "only the live copy is a skill: {ours:?}");
        assert_eq!(ours[0].path, live, "the backup tree is skipped");
        assert_eq!(ours[0].description, "the live copy");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One header per root, and the skill lines below it carry no absolute
    /// path: that repetition was most of the listing's cost.
    #[test]
    fn the_listing_groups_skills_under_one_header_per_root() {
        let root = PathBuf::from("C:/home/reader/.agents/skills");
        let other = PathBuf::from("C:/home/reader/.aivora/skills");
        let skills = vec![
            skill("pdf", "work with PDFs", root.join("pdf").join("SKILL.md")),
            skill(
                "archify",
                "draw diagrams",
                root.join("archify").join("SKILL.md"),
            ),
            skill(
                "ui-forge",
                "forge a ui",
                root.join("ui-forge").join("skill").join("SKILL.md"),
            ),
            skill(
                "commit",
                "write a commit message",
                other.join("commit").join("SKILL.md"),
            ),
        ];

        let listing = format_skills_for_prompt(&skills);
        assert!(
            listing.contains("<root>/<slug>/SKILL.md"),
            "the listing names the layout: {listing}"
        );

        let root_header = format!("[{}]", root.display());
        let other_header = format!("[{}]", other.display());
        assert_eq!(listing.matches(&root_header).count(), 1, "{listing}");
        assert_eq!(listing.matches(&other_header).count(), 1, "{listing}");

        let root_text = root.display().to_string();
        for line in listing.lines().filter(|line| line.starts_with("- ")) {
            assert!(
                !line.contains(&root_text) && !line.contains(&other.display().to_string()),
                "a skill line repeats its root: {line}"
            );
        }

        assert!(listing.contains("- archify: draw diagrams"), "{listing}");
        // Roots in first-appearance order, names sorted inside a root.
        let archify = listing.find("- archify: ").unwrap();
        let pdf = listing.find("- pdf: ").unwrap();
        assert!(archify < pdf, "sorted by name: {listing}");
        assert!(listing.find(&root_header).unwrap() < listing.find(&other_header).unwrap());

        // A file that is not at `<root>/<name>/SKILL.md` says where it is.
        let nested = Path::new("ui-forge")
            .join("skill")
            .join("SKILL.md")
            .display()
            .to_string();
        assert!(
            listing.contains(&format!("- ui-forge: forge a ui ({nested})")),
            "{listing}"
        );
        assert!(
            !listing.contains("- pdf: work with PDFs ("),
            "a skill at <root>/<slug>/SKILL.md needs no path of its own: {listing}"
        );

        assert_eq!(format_skills_for_prompt(&[]), "");
    }

    /// 160 chars, counted in chars: a Vietnamese description must not be cut
    /// mid-character, and one that already fits is left alone.
    #[test]
    fn a_long_description_is_cut_to_the_budget_without_breaking_a_char() {
        let unit = "Xử lý tiếng Việt có dấu và emoji 🦀 trong mô tả. ";
        let long: String = unit.repeat(7).chars().take(300).collect();
        assert_eq!(long.chars().count(), 300);

        let cut = truncate_description(&long);
        assert!(cut.chars().count() <= MAX_DESCRIPTION_CHARS, "{cut}");
        assert!(
            cut.ends_with(ELLIPSIS),
            "cut descriptions are marked: {cut}"
        );
        // Valid UTF-8, and a prefix of the original: the cut split no char.
        let bytes = cut.as_bytes();
        assert!(String::from_utf8(bytes.to_vec()).is_ok());
        let head = cut.trim_end_matches(ELLIPSIS);
        assert!(long.starts_with(head), "{head} is not a prefix of {long}");
        assert!(cut.chars().count() > MAX_DESCRIPTION_CHARS / 2, "{cut}");

        let short = "Ngắn gọn: ghép PDF 🦀";
        assert_eq!(truncate_description(short), short);
        let exact: String = unit.repeat(4).chars().take(MAX_DESCRIPTION_CHARS).collect();
        assert_eq!(truncate_description(&exact), exact, "160 chars still fits");
    }

    /// A folded block is how a real skill writes a description too long for one
    /// line, and read line by line it yielded the two characters `>-`: the
    /// prompt listing printed `- autoglm-browser-agent: >-`, which tells the
    /// model nothing. The lines under the key are the description.
    #[test]
    fn a_folded_block_description_is_one_line_of_prose() {
        let text = concat!(
            "---\n",
            "name: autoglm-browser-agent\n",
            "description: >-\n",
            "  Drive a browser through the extension.\n",
            "  Open a page, then read it.\n",
            "  Use it when the user names a site.\n",
            "---\n",
            "body\n",
        );
        let (name, description, disabled) = parse_frontmatter(text);
        assert_eq!(name.as_deref(), Some("autoglm-browser-agent"));
        let description = description.unwrap();
        assert_eq!(
            description,
            concat!(
                "Drive a browser through the extension. ",
                "Open a page, then read it. ",
                "Use it when the user names a site.",
            )
        );
        assert!(!description.contains(">-"), "{description}");
        assert!(!description.contains('\n'), "{description:?}");
        assert!(!disabled);

        // A blank line is a paragraph break, and it folds to one space — not
        // two. `>` with no indicator clips, so the value ends in one newline,
        // which the listing trims; `>-` strips it.
        let paragraphs = "---\ndescription: >\n  first paragraph\n\n  second paragraph\n---\n";
        assert_eq!(
            parse_frontmatter(paragraphs).1.unwrap(),
            "first paragraph second paragraph\n"
        );
    }

    /// A literal block keeps its breaks, and the chomping indicator decides how
    /// many newlines end it.
    #[test]
    fn a_literal_block_keeps_its_line_breaks() {
        let clipped = "---\ndescription: |\n  Line one.\n  Line two.\n---\n";
        assert_eq!(
            parse_frontmatter(clipped).1.unwrap(),
            "Line one.\nLine two.\n"
        );

        let stripped = "---\ndescription: |-\n  a\n  b\n---\n";
        assert_eq!(parse_frontmatter(stripped).1.unwrap(), "a\nb");

        // `+` keeps the blank line that ends the block as well.
        let kept = "---\ndescription: |+\n  a\n  b\n\n---\n";
        assert_eq!(parse_frontmatter(kept).1.unwrap(), "a\nb\n\n");
    }

    /// The block ends at the first line indented no deeper than its key, so a
    /// following key still parses and the closing fence still closes.
    #[test]
    fn a_block_ends_at_the_next_key_and_at_the_fence() {
        let text = concat!(
            "---\n",
            "description: >-\n",
            "  Only this line is the description.\n",
            "name: after-the-block\n",
            "disable-model-invocation: true\n",
            "---\n",
        );
        let (name, description, disabled) = parse_frontmatter(text);
        assert_eq!(
            description.as_deref(),
            Some("Only this line is the description.")
        );
        assert_eq!(name.as_deref(), Some("after-the-block"));
        assert!(disabled);

        // Closed by the fence, with no key after it: the body is not frontmatter
        // and must not be read as if it were.
        let fenced = "---\ndescription: |\n  kept\n---\nname: not-frontmatter\n";
        let (name, description, _) = parse_frontmatter(fenced);
        assert_eq!(description.as_deref(), Some("kept\n"));
        assert_eq!(name, None);
    }

    /// The single-line form is what most skills use, so it must parse exactly as
    /// it did before blocks existed.
    #[test]
    fn a_single_line_value_parses_as_before() {
        let quoted = concat!(
            "---\n",
            "name: pdf\n",
            "description: \"work with PDFs\"\n",
            "disable-model-invocation: false\n",
            "---\n",
        );
        let (name, description, disabled) = parse_frontmatter(quoted);
        assert_eq!(name.as_deref(), Some("pdf"));
        assert_eq!(description.as_deref(), Some("work with PDFs"));
        assert!(!disabled);

        let single = "---\nname: pdf\ndescription: 'it''s fine'\n---\n";
        assert_eq!(parse_frontmatter(single).1.as_deref(), Some("it''s fine"));

        // A quoted `>-` is a value, not a header.
        let literal_marker = "---\ndescription: \">-\"\n---\n";
        assert_eq!(parse_frontmatter(literal_marker).1.as_deref(), Some(">-"));
    }

    /// Frontmatter that is missing, empty, tab-indented or never closed is a
    /// skill file someone wrote by hand; it must not panic the startup scan.
    #[test]
    fn degenerate_frontmatter_does_not_panic() {
        assert_eq!(parse_frontmatter("").1, None);
        assert_eq!(parse_frontmatter("# no frontmatter here\n").1, None);
        assert_eq!(parse_frontmatter("---\nname: only-a-name\n---\n").1, None);
        // A fence that is never closed has always been read to the end of the
        // file rather than discarded; that stays true.
        assert_eq!(
            parse_frontmatter("---\ndescription: x\n").1.as_deref(),
            Some("x")
        );

        // A block with no lines under it is an empty description.
        assert_eq!(
            parse_frontmatter("---\ndescription: >-\n---\n")
                .1
                .as_deref(),
            Some("")
        );
        assert_eq!(
            parse_frontmatter("---\ndescription: |\nname: after\n---\n")
                .1
                .as_deref(),
            Some("")
        );

        // A tab counts one column, so a tab-indented block is a block.
        let tabbed = "---\ndescription: >-\n\tTabbed line.\n\tSecond line.\n---\n";
        assert_eq!(
            parse_frontmatter(tabbed).1.as_deref(),
            Some("Tabbed line. Second line.")
        );

        // A block that runs to the end of the file still yields its lines.
        let unterminated = "---\ndescription: >-\n  Runs to the end.";
        assert_eq!(
            parse_frontmatter(unterminated).1.as_deref(),
            Some("Runs to the end.")
        );
    }
}
