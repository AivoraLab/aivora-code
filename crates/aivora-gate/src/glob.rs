//! Minimal glob matching for permission-rule patterns.
//!
//! Supported syntax (deliberately small and predictable):
//! - `*` matches any run of characters, including `/` and the empty run.
//! - `?` matches exactly one character.
//! - `[...]` matches one character from a set; `[!...]` negates it and
//!   `a-z` inside a set is a range. A `]` immediately after `[` or `[!`
//!   is a literal member of the set.
//! - Everything else matches literally. There is no escape character:
//!   rule patterns are written by the user in config, and on Windows a
//!   backslash in a path pattern is a separator, not an escape (the gate
//!   normalises `\` to `/` in file-tool patterns before matching).
//!
//! Matching is case-sensitive; callers that want Windows-style
//! case-insensitive path matching lower-case both sides first.

#[derive(Debug, Clone)]
enum Token {
    Lit(char),
    Star,
    Any,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

fn tokenize(pattern: &str) -> Vec<Token> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                // Collapse runs of `*` (`**` behaves like `*` here).
                if !matches!(tokens.last(), Some(Token::Star)) {
                    tokens.push(Token::Star);
                }
                i += 1;
            }
            '?' => {
                tokens.push(Token::Any);
                i += 1;
            }
            '[' => match parse_class(&chars, i) {
                Some((token, next)) => {
                    tokens.push(token);
                    i = next;
                }
                // Unterminated `[` is a literal bracket.
                None => {
                    tokens.push(Token::Lit('['));
                    i += 1;
                }
            },
            c => {
                tokens.push(Token::Lit(c));
                i += 1;
            }
        }
    }
    tokens
}

/// Parse `[...]` starting at `start` (which indexes the `[`).
/// Returns the token and the index just past the closing `]`.
fn parse_class(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let mut i = start + 1;
    let mut negated = false;
    if i < chars.len() && (chars[i] == '!' || chars[i] == '^') {
        negated = true;
        i += 1;
    }
    let mut ranges: Vec<(char, char)> = Vec::new();
    // A `]` as the first member is a literal.
    if i < chars.len() && chars[i] == ']' {
        ranges.push((']', ']'));
        i += 1;
    }
    while i < chars.len() && chars[i] != ']' {
        let lo = chars[i];
        if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] != ']' {
            ranges.push((lo, chars[i + 2]));
            i += 3;
        } else {
            ranges.push((lo, lo));
            i += 1;
        }
    }
    if i >= chars.len() || ranges.is_empty() {
        return None;
    }
    Some((Token::Class { negated, ranges }, i + 1))
}

fn token_matches(token: &Token, c: char) -> bool {
    match token {
        Token::Lit(l) => *l == c,
        Token::Any => true,
        Token::Star => false, // handled by the DP, never a single char
        Token::Class { negated, ranges } => {
            let inside = ranges.iter().any(|(lo, hi)| *lo <= c && c <= *hi);
            inside != *negated
        }
    }
}

/// True if `text` matches glob `pattern`. Dynamic programming over
/// pattern tokens x text chars, so pathological patterns cannot cause
/// exponential backtracking.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let tokens = tokenize(pattern);
    let chars: Vec<char> = text.chars().collect();
    // dp[t][c] = tokens[..t] matches chars[..c]
    let mut dp = vec![vec![false; chars.len() + 1]; tokens.len() + 1];
    dp[0][0] = true;
    for t in 1..=tokens.len() {
        if matches!(tokens[t - 1], Token::Star) {
            dp[t][0] = dp[t - 1][0];
        }
    }
    for t in 1..=tokens.len() {
        for c in 1..=chars.len() {
            dp[t][c] = match &tokens[t - 1] {
                Token::Star => dp[t - 1][c] || dp[t][c - 1],
                token => dp[t - 1][c - 1] && token_matches(token, chars[c - 1]),
            };
        }
    }
    dp[tokens.len()][chars.len()]
}
