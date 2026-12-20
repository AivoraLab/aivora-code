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

pub struct WalkEntry {
    /// Path relative to the walk root, `/`-separated on every OS.
    pub rel: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Walk `root` (a directory) depth-first, entries sorted by name so
/// results are deterministic. Hidden entries (name starting with
/// `.`) and gitignored entries are skipped unless `hidden` is set,
/// in which case both are included — except `.git/`, which is
/// never walked (its object store is not project content and can
/// be huge). Symlinked directories are listed but never descended
/// into, so link cycles cannot hang us.
pub fn walk(root: &Path, hidden: bool) -> Vec<WalkEntry> {
    let mut out = Vec::new();
    let mut rules: Vec<IgnoreRule> = Vec::new();
    visit(root, "", hidden, &mut rules, &mut out);
    out
}

fn visit(
    dir: &Path,
    rel_prefix: &str,
    hidden: bool,
    rules: &mut Vec<IgnoreRule>,
    out: &mut Vec<WalkEntry>,
) {
    let pushed = load_gitignore(dir, rel_prefix, rules);
    if let Ok(read) = std::fs::read_dir(dir) {
        let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" {
                continue;
            }
            if !hidden && name.starts_with('.') {
                continue;
            }
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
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
            if is_dir {
                visit(&path, &rel, hidden, rules, out);
            }
        }
    }
    for _ in 0..pushed {
        rules.pop();
    }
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
