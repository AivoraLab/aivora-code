//! Directory walking shared by search_text and find_files: hidden-file rules,
//! `.gitignore` handling, and the glob matcher itself.
//!
//! The ignore support is a deliberate subset of git's rules, enough
//! for real projects: comments, `!` negation, directory-only
//! patterns (`build/`), anchored patterns (`/dist`, `src/gen`),
//! unanchored names (`*.log`, `node_modules`), and `*` / `?` / `**`
//! / `[...]` wildcards. Rules are read from `.gitignore` files in
//! the search root and below (not from ancestors, so pointing a
//! tool straight at an ignored directory still works, and not from
//! global git config). Known gap: a negation cannot resurrect a
//! file under a directory that was pruned as ignored.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct WalkEntry {
    /// Path relative to the walk root, `/`-separated on every OS.
    pub rel: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Directories whose contents are dependency or build output, skipped in every
/// walk whatever `.gitignore` says.
///
/// A `.gitignore` is a promise about a repository that has one and keeps it. The
/// walker met the other case: no `.gitignore` at all, or one that never listed the
/// build directory, and a `search_text` over the project spent its five hundred
/// results inside generated files, stopped at the ceiling, and reported nothing
/// from the source. The names below are the ones the common ecosystems write, so
/// a directory with one of these names holds files that a build regenerates and
/// that no answer was going to come from.
///
/// `hidden` still overrides the rule, in both directions and for the same reason
/// it overrides the dotfile rule: a caller asking for what the defaults hide is
/// asking to see it.
const SKIPPED_DIRS: [&str; 13] = [
    "DerivedData",
    "Pods",
    "__pycache__",
    "bin",
    "bower_components",
    "build",
    "coverage",
    "dist",
    "node_modules",
    "obj",
    "out",
    "target",
    "vendor",
];

/// Whether `name` is one of the dependency or build directories above.
pub fn is_skipped_dir(name: &str) -> bool {
    SKIPPED_DIRS.contains(&name)
}

/// Why a walk stopped before it had seen the whole tree.
///
/// The caller reports this to the model, because a list that stops early looks
/// exactly like a list of everything unless it says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// The entry ceiling was reached: there was more tree to walk.
    Entries,
    /// The turn's cancel flag was set while the walk was running.
    Cancelled,
}

/// Walk `root` (a directory) depth-first, entries sorted by name so
/// results are deterministic. Hidden entries (name starting with
/// `.`), gitignored entries and the dependency/build directories in
/// `SKIPPED_DIRS` are skipped unless `hidden` is set,
/// in which case both are included — except `.git/`, which is
/// never walked (its object store is not project content and can
/// be huge), and except Aivora's own directory, which is never
/// walked whether `hidden` is set or not (see `state`). Symlinked
/// directories are listed but never descended into, so link cycles cannot hang
/// us.
///
/// This is the one walker, and it always takes a ceiling and a cancel flag: both
/// tools that list paths (`find_files` and `search_text`) pass the same ones, and
/// a caller that genuinely wants everything passes `usize::MAX`. There is
/// deliberately no un-bounded convenience form, because the tree a model points
/// a search at is not under this crate's control.
pub fn walk_limited(
    root: &Path,
    hidden: bool,
    max_entries: usize,
    cancel: Option<&AtomicBool>,
) -> (Vec<WalkEntry>, Option<Cut>) {
    walk_depth(root, hidden, max_entries, None, cancel)
}

/// The same walk, stopped at a depth as well as at a ceiling.
///
/// `max_depth` counts levels below the root: `Some(1)` returns the root's own
/// entries and descends into none of them, `Some(2)` also returns what those
/// directories hold, and `None` walks the whole tree. It exists because a caller
/// asking "what is in this project" wants the shape of the tree, not every leaf
/// of it: without a depth the only way to ask a smaller question is a narrower
/// root, and the answer to that is a different question.
///
/// A directory cut off by the depth is still *listed* — the depth stops the
/// descent, never the entry — so a shallow walk shows that a directory exists
/// even when it does not show what is inside it.
pub fn walk_depth(
    root: &Path,
    hidden: bool,
    max_entries: usize,
    max_depth: Option<usize>,
    cancel: Option<&AtomicBool>,
) -> (Vec<WalkEntry>, Option<Cut>) {
    let mut out = Vec::new();
    let mut rules: Vec<IgnoreRule> = Vec::new();
    let mut cut = None;
    visit(
        root,
        "",
        0,
        hidden,
        &mut rules,
        &mut out,
        max_entries,
        max_depth,
        cancel,
        &mut cut,
    );
    (out, cut)
}

#[allow(clippy::too_many_arguments)]
fn visit(
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    hidden: bool,
    rules: &mut Vec<IgnoreRule>,
    out: &mut Vec<WalkEntry>,
    max_entries: usize,
    max_depth: Option<usize>,
    cancel: Option<&AtomicBool>,
    cut: &mut Option<Cut>,
) -> bool {
    let pushed = load_gitignore(dir, rel_prefix, rules);
    // `dir` is at `depth`, so its entries are at `depth + 1`. A directory at the
    // depth ceiling is listed and not entered: the ceiling bounds the descent,
    // never the entry.
    let descend = max_depth.is_none_or(|max| depth + 1 < max);
    let mut stop = false;
    if let Ok(read) = std::fs::read_dir(dir) {
        let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            // The ceiling and the flag are checked once per entry, which is the
            // coarsest step there is and the cheapest place to check either: a
            // load per entry costs nothing next to the directory read that
            // produced it.
            if out.len() >= max_entries {
                *cut = Some(Cut::Entries);
                stop = true;
                break;
            }
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                *cut = Some(Cut::Cancelled);
                stop = true;
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" {
                continue;
            }
            // Aivora's own directory is skipped before the `hidden` test, so
            // `hidden=true` does not offer it either: it is state, not project
            // content (see `state::WORKSPACE_STATE_DIR`). Checked before the
            // ceiling, so a skipped entry costs no ceiling either.
            if crate::state::is_workspace_state_dir(&name) {
                continue;
            }
            if !hidden && name.starts_with('.') {
                continue;
            }
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            // Dependency and build output, before the ceiling is spent on it: a
            // `target/` of six figures is how a search of a small project reaches
            // its result cap without reading a line of the project.
            if !hidden && is_dir && is_skipped_dir(&name) {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            // hidden=true means "show me everything the defaults
            // hide": dotfiles and gitignored paths alike.
            if !hidden && is_ignored(rules, &rel, is_dir) {
                continue;
            }
            let path = entry.path();
            out.push(WalkEntry {
                rel: rel.clone(),
                path: path.clone(),
                is_dir,
            });
            if is_dir
                && descend
                && visit(
                    &path,
                    &rel,
                    depth + 1,
                    hidden,
                    rules,
                    out,
                    max_entries,
                    max_depth,
                    cancel,
                    cut,
                )
            {
                stop = true;
                break;
            }
        }
    }
    for _ in 0..pushed {
        rules.pop();
    }
    stop
}

// ---------------------------------------------------------------------
// .gitignore subset

struct IgnoreRule {
    /// Directory the `.gitignore` lives in, relative to walk root.
    base: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
    pattern: String,
}

fn load_gitignore(dir: &Path, base: &str, rules: &mut Vec<IgnoreRule>) -> usize {
    let text = match std::fs::read_to_string(dir.join(".gitignore")) {
        Ok(t) => t,
        Err(_) => return 0,
    };
    let mut count = 0;
    for raw in text.lines() {
        let mut line = raw.trim_end().to_string();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let negated = line.starts_with('!');
        if negated {
            line.remove(0);
        }
        let dir_only = line.ends_with('/');
        if dir_only {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        // A slash anywhere but the end anchors the pattern to `base`.
        let anchored = line.contains('/');
        let pattern = line.trim_start_matches('/').to_string();
        if pattern.is_empty() {
            continue;
        }
        rules.push(IgnoreRule {
            base: base.to_string(),
            negated,
            dir_only,
            anchored,
            pattern,
        });
        count += 1;
    }
    count
}

fn is_ignored(rules: &[IgnoreRule], rel: &str, is_dir: bool) -> bool {
    let mut ignored = false;
    for rule in rules {
        if rule_matches(rule, rel, is_dir) {
            ignored = !rule.negated;
        }
    }
    ignored
}

fn rule_matches(rule: &IgnoreRule, rel: &str, is_dir: bool) -> bool {
    let sub = if rule.base.is_empty() {
        rel
    } else {
        match rel.strip_prefix(&format!("{}/", rule.base)) {
            Some(s) => s,
            None => return false,
        }
    };
    // A pattern matching a parent directory ignores everything under
    // it, so test the path and each ancestor prefix.
    let segments: Vec<&str> = sub.split('/').collect();
    for end in 1..=segments.len() {
        let candidate = segments[..end].join("/");
        let candidate_is_dir = end < segments.len() || is_dir;
        if rule.dir_only && !candidate_is_dir {
            continue;
        }
        let hit = if rule.anchored {
            glob_match(&rule.pattern, &candidate)
        } else {
            // Unanchored: the pattern is one segment, match any level.
            segments[..end]
                .iter()
                .any(|seg| segment_match(&rule.pattern, seg))
        };
        if hit {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------
// Glob matching

/// Match a `/`-separated glob pattern against a `/`-separated path.
/// `**` spans zero or more whole segments; `*`, `?` and `[...]`
/// work inside one segment and never cross `/`.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pat, &segs)
}

fn match_segments(pat: &[&str], segs: &[&str]) -> bool {
    if pat.is_empty() {
        return segs.is_empty();
    }
    if pat[0] == "**" {
        // `**` eats zero segments, or one segment and stays.
        return match_segments(&pat[1..], segs)
            || (!segs.is_empty() && match_segments(pat, &segs[1..]));
    }
    if segs.is_empty() {
        return false;
    }
    segment_match(pat[0], segs[0]) && match_segments(&pat[1..], &segs[1..])
}

/// Filter-style match used for `search_text`'s `glob` argument and bare
/// glob patterns: a pattern with no `/` matches the file name at any
/// depth (`*.rs`), a pattern with `/` matches the whole relative
/// path (`src/**/*.rs`).
pub fn glob_filter_match(pattern: &str, rel_path: &str) -> bool {
    let pattern = pattern.replace('\\', "/");
    if pattern.contains('/') {
        glob_match(&pattern, rel_path)
    } else {
        let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
        segment_match(&pattern, base)
    }
}

enum Tok {
    Lit(char),
    Star,
    Quest,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

fn tokenize(pattern: &str) -> Vec<Tok> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            '?' => {
                toks.push(Tok::Quest);
                i += 1;
            }
            '\\' if i + 1 < chars.len() => {
                toks.push(Tok::Lit(chars[i + 1]));
                i += 2;
            }
            '[' => match parse_class(&chars, i) {
                Some((tok, next)) => {
                    toks.push(tok);
                    i = next;
                }
                None => {
                    toks.push(Tok::Lit('['));
                    i += 1;
                }
            },
            c => {
                toks.push(Tok::Lit(c));
                i += 1;
            }
        }
    }
    toks
}

/// Parse `[...]` starting at `start`; returns the token and the
/// index just past the closing `]`, or None if malformed.
fn parse_class(chars: &[char], start: usize) -> Option<(Tok, usize)> {
    let mut i = start + 1;
    let negated = i < chars.len() && (chars[i] == '!' || chars[i] == '^');
    if negated {
        i += 1;
    }
    let mut ranges = Vec::new();
    // A `]` right after the opener is a literal member.
    if i < chars.len() && chars[i] == ']' {
        ranges.push((']', ']'));
        i += 1;
    }
    while i < chars.len() && chars[i] != ']' {
        if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] != ']' {
            ranges.push((chars[i], chars[i + 2]));
            i += 3;
        } else {
            ranges.push((chars[i], chars[i]));
            i += 1;
        }
    }
    if i >= chars.len() || ranges.is_empty() {
        return None;
    }
    Some((Tok::Class { negated, ranges }, i + 1))
}

fn segment_match(pattern: &str, text: &str) -> bool {
    let toks = tokenize(pattern);
    let chars: Vec<char> = text.chars().collect();
    // Classic wildcard DP: dp[t][c] = first t tokens match first c chars.
    let mut dp = vec![vec![false; chars.len() + 1]; toks.len() + 1];
    dp[0][0] = true;
    for t in 0..toks.len() {
        for c in 0..=chars.len() {
            if !dp[t][c] {
                continue;
            }
            match &toks[t] {
                Tok::Star => {
                    dp[t + 1][c] = true;
                    if c < chars.len() {
                        dp[t][c + 1] = true;
                    }
                }
                Tok::Quest => {
                    if c < chars.len() {
                        dp[t + 1][c + 1] = true;
                    }
                }
                Tok::Lit(lit) => {
                    if c < chars.len() && chars[c] == *lit {
                        dp[t + 1][c + 1] = true;
                    }
                }
                Tok::Class { negated, ranges } => {
                    if c < chars.len() {
                        let inside = ranges
                            .iter()
                            .any(|(lo, hi)| *lo <= chars[c] && chars[c] <= *hi);
                        if inside != *negated {
                            dp[t + 1][c + 1] = true;
                        }
                    }
                }
            }
        }
    }
    dp[toks.len()][chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// A directory of `files` empty files, under a directory of the test's own.
    fn tree(tag: &str, files: usize) -> PathBuf {
        let root = std::env::temp_dir().join(format!("aivora-walk-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for n in 0..files {
            std::fs::write(root.join(format!("note-{n:04}.txt")), "").unwrap();
        }
        root
    }

    /// A tree smaller than the ceilings is walked whole, and nothing is reported as
    /// cut.
    #[test]
    fn a_walk_under_its_ceiling_sees_the_whole_tree() {
        // Given a tree of four files and ceilings far above it.
        let root = tree("whole", 4);

        // When it is walked.
        let (entries, cut) = walk_limited(&root, false, 100, None);

        // Then every entry is in the answer and nothing stopped the walk.
        assert_eq!(entries.len(), 4);
        assert_eq!(cut, None);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// The walker stops at the entry ceiling and says which ceiling stopped it, so
    /// its caller can tell a list that is short from a tree that is small.
    #[test]
    fn a_walk_stops_at_the_entry_ceiling() {
        // Given a tree of six files and a ceiling of three entries.
        let root = tree("entries", 6);

        // When it is walked.
        let (entries, cut) = walk_limited(&root, false, 3, None);

        // Then exactly the ceiling was walked, and the cut is named.
        assert_eq!(entries.len(), 3);
        assert_eq!(cut, Some(Cut::Entries));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Aivora's own directory inside the workspace is skipped even when the
    /// caller asked for hidden entries: it is state, not project content, and a
    /// leftover one from a build that kept its events in the workspace must not
    /// turn up in a search.
    #[test]
    fn the_leftover_state_directory_is_skipped_even_when_hidden_paths_are_wanted() {
        // Given a tree whose own files sit beside Aivora's leftover directory.
        let root = tree("state", 2);
        let state = root.join(".aivora");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("events.sqlite"), "rows").unwrap();

        // When it is walked for hidden entries too.
        let (entries, _) = walk_limited(&root, true, usize::MAX, None);
        let rels: Vec<&str> = entries.iter().map(|entry| entry.rel.as_str()).collect();

        // Then the project's files are there and Aivora's directory is not.
        assert!(rels.contains(&"note-0000.txt"), "{rels:?}");
        assert!(
            !rels.iter().any(|rel| rel.starts_with(".aivora")),
            "Aivora's own state must not be offered as project content: {rels:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A cancelled walk reads almost none of the tree: the flag is checked once per
    /// entry, so a walk that is already cancelled stops at the first one.
    #[test]
    fn a_cancelled_walk_stops_before_it_reads_the_whole_tree() {
        // Given a tree of six files and a flag already set.
        let root = tree("cancel", 6);
        let cancel = AtomicBool::new(true);

        // When it is walked.
        let (entries, cut) = walk_limited(&root, false, usize::MAX, Some(&cancel));

        // Then the walk is reported cancelled and did not read the tree out.
        assert_eq!(cut, Some(Cut::Cancelled));
        assert!(
            entries.len() < 6,
            "a cancelled walk stops early, but {} of 6 entries were walked",
            entries.len()
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
