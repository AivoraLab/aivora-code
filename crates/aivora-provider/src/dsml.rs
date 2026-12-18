//! Fallback parser for DeepSeek's DSML tool-call markup.
//!
//! Some OpenAI-compatible endpoints do not return a `tool_calls` array. They
//! leak the call into `content` as markup instead: an open tag containing
//! `invoke` elements, each carrying `parameter` children. DeepSeek spells the
//! separator with either ASCII bars (`|DSML|`) or the full-width bar
//! (`U+FF5C`), so both are accepted here.
//!
//! The surrounding spelling varies between leaks and is never trusted. One
//! session emits `<|DSML|function_calls>`, the next `<|DSML|tool_calls>` or
//! `<|DSML| calls>` (note the space), and a third drops the separator
//! entirely for plain XML: `<tool_call><function=read><parameter=path>…`. Any
//! tag carrying a separator starts a block, whatever it calls itself, and so
//! does a bare tag named for call markup, because none of that is prose —
//! leaking it to a surface is always worse than dropping it. Attributes,
//! names and closers are read with the same tolerance.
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

/// Bar characters used around the marker: ASCII and full-width.
const BARS: [char; 2] = ['|', '\u{FF5C}'];

/// The marker itself, which every spelling carries unchanged.
const MARKER: &str = "DSML";

/// Tag names that are markup even without a separator around them, as plain
/// XML leaks spell them. Compared on the name before any `=`.
const PLAIN_NAMES: [&str; 7] = [
    "tool_call",
    "tool_calls",
    "function_calls",
    "calls",
    "invoke",
    "function",
    "parameter",
];

/// Names that open a block. `invoke` and `function` do too, so a leak that
/// starts at the call itself is still swallowed.
const BLOCK_OPENERS: [&str; 6] = [
    "tool_call",
    "tool_calls",
    "function_calls",
    "calls",
    "invoke",
    "function",
];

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
                Some((at, tag)) => {
                    if at > 0 {
                        visible.push(self.pending[..at].to_string());
                        self.pending.drain(..at);
                    }
                    self.in_block = Some(tag.base);
                    self.pending.drain(..tag.end);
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

fn is_bar(c: char) -> bool {
    BARS.contains(&c)
}

/// Byte length of a separator at the start of `s`.
///
/// The endpoint is not consistent about its own marker: one stream carries
/// `<|DSML|`, another `<｜｜DSML｜｜` with every bar doubled. Rather than
/// enumerate spellings, anything shaped like bars + the marker + bars counts,
/// so a new rendering cannot slip past the filter.
fn sigil_at(s: &str) -> Option<usize> {
    let mut at = 0usize;
    let mut leading = 0usize;
    for c in s.chars() {
        if !is_bar(c) {
            break;
        }
        leading += 1;
        at += c.len_utf8();
    }
    if leading == 0 || !s[at..].starts_with(MARKER) {
        return None;
    }
    at += MARKER.len();
    let mut trailing = 0usize;
    for c in s[at..].chars() {
        if !is_bar(c) {
            break;
        }
        trailing += 1;
        at += c.len_utf8();
    }
    (trailing > 0).then_some(at)
}

/// One markup tag, as it appears in the leaked content: either carrying a
/// separator (`<|DSML|invoke …>`) or spelled as plain XML (`<function=read>`).
#[derive(Debug, PartialEq, Eq)]
struct Tag {
    closing: bool,
    /// The name as written, including any `=value`. Empty for a bare closer.
    name: String,
    /// The name before `=`; what closers and comparisons use.
    base: String,
    /// The name after `=`, when the tag carries its argument that way.
    value: Option<String>,
    /// Attribute text after the name, without the surrounding spaces.
    attrs: String,
    /// Whether the tag carried the separator, which makes any name markup.
    sigil: bool,
    /// Byte offset just past the tag's `>`.
    end: usize,
}

/// Split a tag body into its name (before `=`), its value (after `=`), and the
/// attributes that follow.
fn split_name(body: &str) -> (String, Option<String>, String) {
    let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
    let word = &body[..name_end];
    let attrs = body[name_end..].trim().to_string();
    match word.split_once('=') {
        Some((base, value)) => (base.to_string(), Some(value.trim().to_string()), attrs),
        None => (word.to_string(), None, attrs),
    }
}

/// Parse a tag at the very start of `s`, if one is complete there.
///
/// Two families are recognised, because the endpoints emit both: a tag holding
/// the `DSML` separator, in either bar spelling and with any name, and a plain
/// tag whose name is call markup (`<tool_call>`, `<function=read>`,
/// `<parameter=path>`). Anything else is text.
fn tag_at(s: &str) -> Option<Tag> {
    let rest = s.strip_prefix('<')?;
    let (closing, rest) = match rest.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let (sigil, after) = match sigil_at(rest) {
        Some(len) => (Some(len), &rest[len..]),
        None => (None, rest),
    };
    let gt = after.find('>')?;
    let body = after[..gt].trim();
    let (base, value, attrs) = split_name(body);
    if sigil.is_none() && !PLAIN_NAMES.contains(&base.as_str()) {
        return None;
    }
    Some(Tag {
        closing,
        name: if value.is_some() {
            format!("{base}={}", value.clone().unwrap_or_default())
        } else {
            base.clone()
        },
        base,
        value,
        attrs,
        sigil: sigil.is_some(),
        end: 1 + usize::from(closing) + sigil.unwrap_or(0) + gt + 1,
    })
}

/// Whether an opening tag starts a block: a separator is never prose, and a
/// bare tag has to be named for call markup to count.
fn opens_block(tag: &Tag) -> bool {
    !tag.closing && (tag.sigil || BLOCK_OPENERS.contains(&tag.base.as_str()))
}

/// Byte offset and tag of the next block-opening tag.
fn find_open(s: &str) -> Option<(usize, Tag)> {
    let mut from = 0usize;
    while let Some(rel) = s[from..].find('<') {
        let at = from + rel;
        if let Some(tag) = tag_at(&s[at..]) {
            if opens_block(&tag) {
                return Some((at, tag));
            }
        }
        from = at + 1;
    }
    None
}

/// Base offset and tag of the next opening tag whose base name is `base`.
fn next_tag(s: &str, from: usize, base: &str) -> Option<(usize, Tag)> {
    let mut at = from;
    while let Some(rel) = s[at..].find('<') {
        let start = at + rel;
        if let Some(tag) = tag_at(&s[start..]) {
            if !tag.closing && tag.base == base {
                return Some((start, tag));
            }
        }
        at = start + 1;
    }
    None
}

/// Locate the closing tag for `base`: `(start, end)` byte offsets.
///
/// A closer naming the same base ends it, and so does a bare `</|DSML|>`, which
/// carries no name at all. A closer naming something else is a nested child
/// and does not end the block.
fn find_close(s: &str, base: &str) -> Option<(usize, usize)> {
    let mut at = 0usize;
    while let Some(rel) = s[at..].find('<') {
        let start = at + rel;
        if let Some(tag) = tag_at(&s[start..]) {
            if tag.closing && (tag.base == base || tag.base.is_empty()) {
                return Some((start, start + tag.end));
            }
        }
        at = start + 1;
    }
    None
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

/// Whether `tail` (starting with `<`) may still grow into a separator tag.
///
/// Only that shape is held. `Vec<` or `a <b` stops being a candidate as soon
/// as the text after `<` cannot become bars around the marker, so ordinary
/// text is released immediately instead of waiting for a tag that will never
/// arrive.
fn could_be_tag(tail: &str) -> bool {
    let Some(rest) = tail.strip_prefix('<') else {
        return false;
    };
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    if rest.contains('>') {
        return false;
    }
    let after_bars = rest.trim_start_matches(is_bar);
    if after_bars.len() == rest.len() {
        // No bar: worth holding only for a bare `<` or for the start of a
        // plain tag name such as `<tool_call` or `<function=read`.
        return rest.is_empty() || plain_name_prefix(after_bars);
    }
    match after_bars.strip_prefix(MARKER) {
        Some(name) => {
            let name = name.trim_start_matches(is_bar);
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c.is_whitespace())
        }
        // The marker itself may still be arriving: `D`, `DS`, `DSM`.
        None => MARKER.starts_with(after_bars),
    }
}

/// Whether `text` could still grow into one of the plain tag names.
fn plain_name_prefix(text: &str) -> bool {
    let head: String = text
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    !head.is_empty() && PLAIN_NAMES.iter().any(|name| name.starts_with(&head))
}

/// The name a call or parameter tag carries: `name="x"` in its attributes, or
/// the value after `=` when it is spelled `<function=x>`.
fn tag_name(tag: &Tag) -> Option<String> {
    attr(&tag.attrs, "name")
        .or_else(|| tag.value.clone())
        .filter(|name| !name.is_empty())
}

/// Parse the calls inside one block into calls.
fn parse_calls(inner: &str) -> Vec<DsmlCall> {
    let mut calls = Vec::new();
    let mut cursor = 0usize;
    // A call is opened either by `invoke` (separator spelling) or by
    // `function` (plain XML spelling); the body is read to its own closer.
    while let Some((open_at, tag)) = next_call_tag(inner, cursor) {
        let body_start = open_at + tag.end;
        let (body, next) = match find_close(&inner[body_start..], &tag.base) {
            Some((at, end)) => (&inner[body_start..body_start + at], body_start + end),
            None => (&inner[body_start..], inner.len()),
        };
        if let Some(name) = tag_name(&tag) {
            calls.push(DsmlCall {
                name,
                arguments: parameters_json(body),
            });
        }
        cursor = next;
    }
    calls
}

/// The next tag that opens one call, whichever spelling it uses.
fn next_call_tag(s: &str, from: usize) -> Option<(usize, Tag)> {
    let mut at = from;
    while let Some(rel) = s[at..].find('<') {
        let start = at + rel;
        if let Some(tag) = tag_at(&s[start..]) {
            if !tag.closing && (tag.base == "invoke" || tag.base == "function") {
                return Some((start, tag));
            }
        }
        at = start + 1;
    }
    None
}

/// Collect parameter children into a JSON object.
fn parameters_json(body: &str) -> String {
    let mut map = serde_json::Map::new();
    let mut cursor = 0usize;
    while let Some((open_at, tag)) = next_tag(body, cursor, "parameter") {
        let value_start = open_at + tag.end;
        let (value, next) = match find_close(&body[value_start..], "parameter") {
            Some((at, end)) => (&body[value_start..value_start + at], value_start + end),
            None => (&body[value_start..], body.len()),
        };
        if let Some(name) = tag_name(&tag) {
            // Values arrive either inline or on their own lines, so the outer
            // whitespace is not part of the value.
            let value = value.trim();
            // A declared string stays a string; anything else is JSON when it
            // parses as JSON (numbers, booleans, arrays, objects).
            let as_string = attr(&tag.attrs, "string").as_deref() != Some("false");
            let json = if as_string {
                serde_json::Value::String(value.to_string())
            } else {
                serde_json::from_str(value)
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

    const ASCII: &str = "|DSML|";
    const WIDE: &str = "\u{FF5C}DSML\u{FF5C}";
    /// The doubled full-width bars one live session actually emitted.
    const DOUBLED: &str = "\u{FF5C}\u{FF5C}DSML\u{FF5C}\u{FF5C}";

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

    /// A real session leaked `<|DSML| calls>`: a space after the separator and
    /// `calls` instead of `function_calls`, with the same spacing on every
    /// child tag. It reached the transcript as text before this was handled.
    #[test]
    fn spaced_calls_spelling_is_recovered() {
        for sigil in [ASCII, WIDE] {
            let text = format!(
                "<{sigil} calls>\n\
                 <{sigil} invoke name=\"bash\">\n\
                 <{sigil} parameter name=\"command\" string=\"true\">dir /b</{sigil} parameter>\n\
                 </{sigil} invoke>\n\
                 </{sigil} calls>"
            );
            let mut filter = DsmlFilter::default();
            let visible = drain(&mut filter, &text);
            let (tail, calls) = filter.finish();
            let shown = format!("{visible}{}", tail.join(""));
            assert_eq!(shown, "", "markup only: nothing is visible");
            assert_eq!(calls.len(), 1, "{sigil}");
            assert_eq!(calls[0].name, "bash");
            assert_eq!(calls[0].arguments, r#"{"command":"dir /b"}"#);
        }
    }

    /// The doubled-bar separator, as the session that leaked it spelled it:
    /// `<｜｜DSML｜｜ calls>` rather than `<｜DSML｜DSML|function_calls>`.
    #[test]
    fn doubled_bar_separator_is_recognised() {
        let text = format!(
            "<{DOUBLED} calls><{DOUBLED} invoke name=\"ls\">\
             <{DOUBLED} parameter name=\"path\" string=\"true\">.</{DOUBLED} parameter>\
             </{DOUBLED} invoke></{DOUBLED} calls>"
        );
        let mut filter = DsmlFilter::default();
        let visible = drain(&mut filter, &text);
        let (tail, calls) = filter.finish();
        let shown = format!("{visible}{}", tail.join(""));
        assert_eq!(shown, "");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "ls");
        assert_eq!(calls[0].arguments, r#"{"path":"."}"#);
    }

    /// The fragments exactly as one live session delivered them, including the
    /// closer split mid-name. Nothing may leak and the call must survive.
    #[test]
    fn live_fragmentation_is_recovered() {
        let sigil = WIDE;
        let fragments = vec![
            format!("<{sigil} calls>\n"),
            format!("<{sigil} invoke name=\"bash\">\n"),
            format!("<{sigil} parameter name=\"command\" string=\"true\">cd"),
            " /d D:\\K".to_string(),
            "aiyo\\Project\\a".to_string(),
            "ivora-code &".to_string(),
            " dir".to_string(),
            " /b".to_string(),
            format!("</{sigil} parameter>\n</"),
            sigil.to_string(),
            " invoke".to_string(),
            ">\n".to_string(),
            "</".to_string(),
            sigil.to_string(),
            " calls".to_string(),
            ">".to_string(),
        ];
        let mut filter = DsmlFilter::default();
        let mut visible = String::new();
        for fragment in &fragments {
            visible.push_str(&filter.push(fragment).join(""));
        }
        let (tail, calls) = filter.finish();
        visible.push_str(&tail.join(""));
        assert_eq!(visible, "", "no fragment reached the surface");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(
            args["command"],
            "cd /d D:\\Kaiyo\\Project\\aivora-code & dir /b"
        );
    }

    /// Another endpoint drops the separator entirely and leaks plain XML,
    /// with each value on its own line. Verbatim from a session that showed it
    /// in the transcript. The path comes from its code point so the test needs
    /// no escapes of its own.
    #[test]
    fn plain_xml_calls_are_recovered() {
        let sep = char::from(92u8);
        let path = format!("D:{sep}Kaiyo{sep}Project{sep}aivora-code{sep}README.md");
        let text = format!(
            "Tôi sẽ xem các file chính.

<tool_call>
<function=read>
<parameter=path>
{path}
</parameter>
</function>
</tool_call>
<tool_call>
<function=bash>
<parameter=command>
ls -la
</parameter>
<parameter=timeoutMs>
1000
</parameter>
</function>
</tool_call>"
        );
        let mut filter = DsmlFilter::default();
        let visible = drain(&mut filter, &text);
        let (tail, calls) = filter.finish();
        let shown = format!("{visible}{}", tail.join(""));
        assert!(!shown.contains('<'), "markup leaked: {shown:?}");
        assert!(shown.starts_with("Tôi sẽ xem các file chính."), "{shown:?}");
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0].name, "read");
        let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(args["path"], path);
        assert_eq!(calls[1].name, "bash");
        let args: serde_json::Value = serde_json::from_str(&calls[1].arguments).unwrap();
        assert_eq!(args["command"], "ls -la");
        assert_eq!(args["timeoutMs"], "1000", "no string=false means text");
    }

    /// The plain spelling can also be cut off mid-tag; nothing may leak then
    /// either, and the calls that did complete are kept.
    #[test]
    fn plain_xml_truncated_still_never_leaks() {
        let text = "<tool_call>
<function=read>
<parameter=path>
a.txt
</parameter>
</function>
</tool_call>
<tool_call>
<function=read>
<parameter=pa";
        let mut filter = DsmlFilter::default();
        let visible = filter.push(text).join("");
        let (tail, calls) = filter.finish();
        let shown = format!("{visible}{}", tail.join(""));
        assert!(!shown.contains('<'), "markup leaked: {shown:?}");
        // The complete call is salvaged; the cut-off one may still yield a
        // call with no arguments, which the tool layer rejects on its own.
        assert!(!calls.is_empty(), "{calls:?}");
        assert_eq!(calls[0].name, "read");
        let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(args["path"], "a.txt");
    }

    /// A block whose name nobody has seen before is still markup: swallow it
    /// and keep the calls, and accept a bare closer with no name.
    #[test]
    fn unknown_block_name_is_swallowed_and_a_bare_closer_ends_it() {
        let text = format!(
            "before <{WIDE} whatever><{WIDE}invoke name=\"ls\">\
             <{WIDE}parameter name=\"path\" string=\"true\">.</{WIDE}parameter>\
             </{WIDE}invoke></{WIDE}> after"
        );
        let mut filter = DsmlFilter::default();
        let visible = drain(&mut filter, &text);
        let (tail, calls) = filter.finish();
        let shown = format!("{visible}{}", tail.join(""));
        assert_eq!(shown, "before  after");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "ls");
        assert_eq!(calls[0].arguments, r#"{"path":"."}"#);
    }

    /// The fragments of one live leak, verbatim from the session store, so
    /// the byte-level splits the endpoint really produced stay covered: tags
    /// arrive whole while one closer is split down the middle of its name.
    #[test]
    fn stored_session_fragments_are_recovered() {
        let fragments = vec![
            r#"<｜｜DSML｜｜ calls>
"#,
            r#"<｜｜DSML｜｜ invoke name="bash">
"#,
            r#"<｜｜DSML｜｜ parameter name="command" string="true">cd"#,
            r#" /d D:\K"#,
            r#"aiyo\Project\a"#,
            r#"ivora-code &"#,
            r#" for"#,
            r#" %"#,
            r#"d"#,
            r#" in ("#,
            r#"crates\"#,
            r#"*)"#,
            r#" do @"#,
            r#"("#,
            r#"echo."#,
            r#" &"#,
            r#" echo ==="#,
            r#" %"#,
            r#"d"#,
            r#" === &"#,
            r#" dir"#,
            r#" /s"#,
            r#" /b %"#,
            r#"d\src"#,
            r#"\*.rs "#,
            r#"2>nul)</｜｜DSML｜｜ parameter>
</"#,
            r#"｜｜DSML｜｜"#,
            r#" invoke"#,
            r#">
"#,
            r#"</"#,
            r#"｜｜DSML｜｜"#,
            r#" calls"#,
            r#">"#,
        ];
        let mut filter = DsmlFilter::default();
        let mut visible = String::new();
        for fragment in &fragments {
            visible.push_str(&filter.push(fragment).join(""));
        }
        let (tail, calls) = filter.finish();
        visible.push_str(&tail.join(""));
        assert_eq!(visible, "", "no fragment reached the surface");
        assert_eq!(calls.len(), 1, "the leaked call is recovered");
        assert_eq!(calls[0].name, "bash");
        let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(
            args["command"],
            r"cd /d D:\Kaiyo\Project\aivora-code & for %d in (crates\*) do @(echo. & echo === %d === & dir /s /b %d\src\*.rs 2>nul)"
        );
    }
}
