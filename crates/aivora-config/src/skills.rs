//! Skills: reusable instruction packs discovered as `SKILL.md` files
//! under the skill roots (see [`crate::skill_dirs`]). Only the
//! frontmatter (`name`, `description`, `disable-model-invocation`)
//! is read up front; enabled skills are listed in the system prompt
//! with their path so the model can read the full file when a task
//! matches. The parser is deliberately tiny: `key: value` lines and the
//! `key: >` / `key: |` block scalars a real `SKILL.md` writes a long
//! description as, between `---` fences, no YAML dependency.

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
pub fn format_skills_for_prompt(skills: &[Skill]) -> String {
    let enabled: Vec<&Skill> = skills.iter().filter(|s| s.enabled()).collect();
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
            out.push_str("- ");
            out.push_str(&skill.name);
            out.push_str(": ");
            out.push_str(&truncate_description(&skill.description));
            if let Some(relative) = unusual_location(&root, skill) {
                out.push_str(" (");
                out.push_str(&relative);
                out.push(')');
            }
            out.push('\n');
        }
    }
    out.trim_end().to_string()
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
