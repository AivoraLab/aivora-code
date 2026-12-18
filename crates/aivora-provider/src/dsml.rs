//! Fallback parser for DeepSeek's DSML tool-call markup.
//!
//! Some OpenAI-compatible endpoints do not return a `tool_calls` array. They
//! leak the call into `content` as markup instead: an open tag named
//! `function_calls`, containing `invoke` elements, each carrying `parameter`
//! children. DeepSeek spells the separator with either ASCII bars (`|DSML|`)
//! or the full-width bar (`U+FF5C`), so both are accepted here.
//!
//! [`DsmlFilter`] removes that markup from the visible text and turns complete
//! blocks into calls. It is incremental: a block split across stream
//! fragments is still parsed, and a trailing `<` is held only while it could
//! still become a tag, so ordinary text containing `Vec<String>` or `x < y`
//! streams through untouched.
//!
//! Nothing here knows about HTTP or events; the provider accumulator calls
//! [`DsmlFilter::push`] per content fragment and [`DsmlFilter::finish`] at the
//! end of the response.

/// Separator spellings: ASCII, then the full-width bar DeepSeek uses.
const SIGILS: [&str; 2] = ["|DSML|", "\u{FF5C}DSML\u{FF5C}"];

/// One call recovered from markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DsmlCall {
    pub name: String,
    /// JSON text for the arguments object.
    pub arguments: String,
}

/// Incremental filter: text in, visible text out, calls collected.
#[derive(Debug, Default)]
pub struct DsmlFilter {
    /// Text that has not been classified yet.
    pending: String,
    /// Name of the block currently open, when inside one.
    in_block: Option<String>,
    calls: Vec<DsmlCall>,
}

impl DsmlFilter {
    /// Feed a content fragment; returns the text that should be visible.
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.pending.push_str(text);
        let mut visible = Vec::new();
        loop {
            if let Some(name) = self.in_block.clone() {
                match find_close(&self.pending, &name) {
                    Some((at, end)) => {
                        let inner = self.pending[..at].to_string();
                        self.calls.extend(parse_calls(&inner));
                        self.pending.drain(..end);
                        self.in_block = None;
                        continue;
                    }
                    // Still inside: wait for the closing tag.
                    None => break,
                }
            }
            match find_open(&self.pending) {
                Some(at) => {
                    if at > 0 {
                        visible.push(self.pending[..at].to_string());
                        self.pending.drain(..at);
                    }
                    let Some((name, len)) = open_tag(&self.pending) else {
                        break;
                    };
                    self.in_block = Some(name);
                    self.pending.drain(..len);
                    continue;
                }
                None => {
                    let keep = partial_tail_len(&self.pending);
                    let emit = self.pending.len() - keep;
                    if emit > 0 {
                        visible.push(self.pending[..emit].to_string());
                        self.pending.drain(..emit);
                    }
                    break;
                }
            }
        }
        visible
    }

    /// Flush at the end of a response: remaining visible text, and the calls
    /// recovered from complete or salvaged blocks.
    pub fn finish(&mut self) -> (Vec<String>, Vec<DsmlCall>) {
        let mut visible = Vec::new();
        if self.in_block.is_some() {
            // The block never closed. Salvage whatever invokes are complete
            // and drop the markup: showing raw XML is worse than losing it.
            self.calls.extend(parse_calls(&self.pending));
            self.pending.clear();
            self.in_block = None;
        } else if !self.pending.is_empty() {
            // A held `<` that never became a tag is ordinary text.
            visible.push(std::mem::take(&mut self.pending));
        }
        let calls = std::mem::take(&mut self.calls);
        (visible, calls)
    }
}

/// Byte length of the separator at the start of `s`.
fn sigil_at(s: &str) -> Option<usize> {
    SIGILS
        .iter()
        .find(|sigil| s.starts_with(**sigil))
        .map(|sigil| sigil.len())
}

/// If `s` starts with a complete block-opening tag, its name and length.
fn open_tag(s: &str) -> Option<(String, usize)> {
    let rest = s.strip_prefix('<')?;
    let sigil = sigil_at(rest)?;
    let after = &rest[sigil..];
    let end = after.find('>')?;
    let name = after[..end].trim();
    if name == "function_calls" || name == "tool_calls" {
        Some((name.to_string(), 1 + sigil + end + 1))
    } else {
        None
    }
}

/// Byte offset of the next complete block-opening tag.
fn find_open(s: &str) -> Option<usize> {
    let mut from = 0usize;
    while let Some(rel) = s[from..].find('<') {
        let at = from + rel;
        if open_tag(&s[at..]).is_some() {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// Locate the closing tag of `name`: `(start, end)` byte offsets.
fn find_close(s: &str, name: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for sigil in SIGILS {
        let tag = format!("</{sigil}{name}>");
        if let Some(at) = s.find(&tag) {
            let end = at + tag.len();
            if best.is_none_or(|(current, _)| at < current) {
                best = Some((at, end));
            }
        }
    }
    best
}

/// How many trailing bytes could still become a tag, so they must be held.
fn partial_tail_len(s: &str) -> usize {
    let Some(at) = s.rfind('<') else {
        return 0;
    };
    let tail = &s[at..];
    // A pathological run of tag-like text should not buffer the stream.
    if tail.len() > 64 {
        return 0;
    }
    if could_be_tag(tail) {
        tail.len()
    } else {
        0
    }
}

/// Whether `tail` (starting with `<`) may still grow into an opening tag.
fn could_be_tag(tail: &str) -> bool {
    let Some(rest) = tail.strip_prefix('<') else {
        return false;
    };
    if rest.contains('>') {
        return false;
    }
    for sigil in SIGILS {
        if let Some(name) = rest.strip_prefix(sigil) {
            return name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        }
        if sigil.starts_with(rest) {
            return true;
        }
    }
    false
}

/// Parse the invokes inside one block into calls.
fn parse_calls(inner: &str) -> Vec<DsmlCall> {
    let mut calls = Vec::new();
    let mut cursor = 0usize;
    while let Some(open_at) = next_tag(inner, cursor, "invoke") {
        let after = &inner[open_at..];
        let Some(gt) = after.find('>') else { break };
        let attrs = &after[..gt];
        let body_start = open_at + gt + 1;
        let (body, next) = match find_close(&inner[body_start..], "invoke") {
            Some((at, end)) => (&inner[body_start..body_start + at], body_start + end),
            None => (&inner[body_start..], inner.len()),
        };
        let name = attr(attrs, "name").unwrap_or_default();
        if !name.is_empty() {
            calls.push(DsmlCall {
                name,
                arguments: parameters_json(body),
            });
        }
        cursor = next;
    }
    calls
}

/// Byte offset of the next `<sigil name` occurrence from `from`.
fn next_tag(s: &str, from: usize, name: &str) -> Option<usize> {
    let mut best: Option<usize> = None;
    for sigil in SIGILS {
        let tag = format!("<{sigil}{name}");
        if let Some(rel) = s[from..].find(&tag) {
            let at = from + rel;
            if best.is_none_or(|current| at < current) {
                best = Some(at);
            }
        }
    }
    best
}

/// Collect parameter children into a JSON object.
fn parameters_json(body: &str) -> String {
    let mut map = serde_json::Map::new();
    let mut cursor = 0usize;
    while let Some(open_at) = next_tag(body, cursor, "parameter") {
        let after = &body[open_at..];
        let Some(gt) = after.find('>') else { break };
        let attrs = &after[..gt];
        let value_start = open_at + gt + 1;
        let (value, next) = match find_close(&body[value_start..], "parameter") {
            Some((at, end)) => (&body[value_start..value_start + at], value_start + end),
            None => (&body[value_start..], body.len()),
        };
        if let Some(name) = attr(attrs, "name") {
            // A declared string stays a string; anything else is JSON when it
            // parses as JSON (numbers, booleans, arrays, objects).
            let as_string = attr(attrs, "string").as_deref() != Some("false");
            let json = if as_string {
                serde_json::Value::String(value.to_string())
            } else {
                serde_json::from_str(value.trim())
                    .unwrap_or_else(|_| serde_json::Value::String(value.to_string()))
            };
            map.insert(name, json);
        }
        cursor = next;
    }
    serde_json::Value::Object(map).to_string()
}

/// Read `key="value"` (or an unquoted value) out of a tag's attributes.
fn attr(attrs: &str, key: &str) -> Option<String> {
    let at = attrs.find(&format!("{key}="))?;
    let rest = attrs[at + key.len() + 1..].trim_start();
    match rest.strip_prefix('"') {
        Some(rest) => {
            let end = rest.find('"')?;
            Some(rest[..end].to_string())
        }
        None => {
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            Some(rest[..end].to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASCII: &str = SIGILS[0];
    const WIDE: &str = SIGILS[1];

    /// The tag that opens a block, as it appears in the content.
    fn open_tag_at(sigil: &str, name: &str) -> String {
        format!("<{sigil}{name}>")
    }

    fn block(sigil: &str, body: &str) -> String {
        let open = open_tag_at(sigil, "function_calls");
        let close = format!("</{sigil}function_calls>");
        format!("{open}{body}{close}")
    }

    fn invoke(sigil: &str, name: &str, params: &str) -> String {
        format!(
            "{}{}{}",
            format!("<{sigil}invoke name=\"{name}\">"),
            params,
            format!("</{sigil}invoke>")
        )
    }

    fn param(sigil: &str, name: &str, as_string: bool, value: &str) -> String {
        format!(
            "{}{}{}",
            format!("<{sigil}parameter name=\"{name}\" string=\"{as_string}\">"),
            value,
            format!("</{sigil}parameter>")
        )
    }

    fn drain(filter: &mut DsmlFilter, text: &str) -> String {
        filter.push(text).join("")
    }

    #[test]
    fn ascii_markup_becomes_one_call() {
        let mut filter = DsmlFilter::default();
        let body = invoke(ASCII, "bash", &param(ASCII, "command", true, "ls -la"));
        let text = format!("before {}", block(ASCII, &body));
        let visible = drain(&mut filter, &text);
        let (tail, calls) = filter.finish();
        assert_eq!(format!("{visible}{}", tail.join("")), "before ");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(calls[0].arguments, r#"{"command":"ls -la"}"#);
    }

    #[test]
    fn full_width_markup_becomes_several_calls() {
        let mut filter = DsmlFilter::default();
        let body = format!(
            "{}{}",
            invoke(WIDE, "ls", &param(WIDE, "path", true, ".")),
            invoke(WIDE, "grep", &param(WIDE, "pattern", true, "fn main"))
        );
        let text = block(WIDE, &body);
        drain(&mut filter, &text);
        let (_, calls) = filter.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "ls");
        assert_eq!(calls[1].arguments, r#"{"pattern":"fn main"}"#);
    }

    /// The stream delivers a couple of characters at a time, splitting tags.
    #[test]
    fn streaming_split_mid_tag_is_reassembled() {
        let mut filter = DsmlFilter::default();
        let body = invoke(ASCII, "read", &param(ASCII, "path", true, "a.txt"));
        let text = format!("hello {}", block(ASCII, &body));
        let chars: Vec<char> = text.chars().collect();
        let mut visible = String::new();
        for piece in chars.chunks(2) {
            let piece: String = piece.iter().collect();
            visible.push_str(&filter.push(&piece).join(""));
        }
        let (tail, calls) = filter.finish();
        visible.push_str(&tail.join(""));
        assert_eq!(visible, "hello ");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read");
    }

    /// Ordinary angle brackets are text, and stream through without delay.
    #[test]
    fn plain_angle_brackets_survive() {
        let mut filter = DsmlFilter::default();
        let text = "Vec<String> and x < y, a <b> tag, 3 < 4";
        let mut visible = String::new();
        for piece in [
            "Vec<", "String", "> and x ", "<", " y, a <b", "> tag", ", 3 <", " 4",
        ] {
            let out = filter.push(piece).join("");
            visible.push_str(&out);
        }
        let (tail, calls) = filter.finish();
        visible.push_str(&tail.join(""));
        assert!(calls.is_empty());
        assert_eq!(visible, text);
    }

    #[test]
    fn parameter_types_follow_the_string_flag() {
        let mut filter = DsmlFilter::default();
        let body = invoke(
            ASCII,
            "cfg",
            &format!(
                "{}{}{}{}",
                param(ASCII, "text", true, "042"),
                param(ASCII, "count", false, "42"),
                param(ASCII, "flag", false, "true"),
                param(ASCII, "list", false, "[1,2]")
            ),
        );
        drain(&mut filter, &block(ASCII, &body));
        let (_, calls) = filter.finish();
        assert_eq!(calls.len(), 1);
        let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(args["text"], serde_json::json!("042"));
        assert_eq!(args["count"], serde_json::json!(42));
        assert_eq!(args["flag"], serde_json::json!(true));
        assert_eq!(args["list"], serde_json::json!([1, 2]));
    }

    /// A block cut off mid-way must not leak markup, and must not panic.
    #[test]
    fn truncated_block_never_leaks_markup() {
        let mut filter = DsmlFilter::default();
        let body = invoke(ASCII, "bash", &param(ASCII, "command", true, "ls"));
        let text = format!("ok {}", block(ASCII, &body));
        let cut = text.len() - 12;
        let visible = filter.push(&text[..cut]).join("");
        let (tail, calls) = filter.finish();
        let shown = format!("{visible}{}", tail.join(""));
        assert!(!shown.contains("DSML"), "{shown}");
        assert!(!shown.contains("function_calls"), "{shown}");
        assert_eq!(shown, "ok ");
        assert_eq!(calls.len(), 1, "the complete invoke is salvaged");
    }
}
