use super::*;

// -----------------------------------------------------------------
// The Sessions page: the rows and the preview the binary hands it.
// -----------------------------------------------------------------

/// The store keeps an epoch second, and the page shows a date; the leap day
/// is where a hand-rolled calendar goes wrong.
#[test]
fn a_stored_timestamp_reads_as_a_date() {
    assert_eq!(stamp(0), "1970-01-01 00:00 UTC");
    assert_eq!(stamp(1_709_210_096), "2024-02-29 12:34 UTC");
    assert_eq!(stamp(1_766_217_600), "2025-12-20 08:00 UTC");
}

/// A long message loses its tail, not a Vietnamese character: the cut is by
/// character count and the line ends with the ellipsis the page expects.
#[test]
fn a_long_message_is_clipped_between_characters() {
    let text = "đang quét dự án ".repeat(40);
    let line = clip(&text);
    assert_eq!(line.chars().count(), PREVIEW_WIDTH);
    assert!(line.ends_with('…'));
    assert_eq!(clip("  ngắn   gọn "), "ngắn gọn");
}

/// Every stored message reaches the page with what wrote it, and no line
/// repeats its speaker in the text: the kind is what the page turns into the
/// marker, so `you: ` or `tool bash: ` there would say it twice.
#[test]
fn every_preview_line_carries_what_wrote_it() {
    let stored = stored_conversation();
    let (hidden, lines) = preview_lines(&stored);

    assert_eq!(hidden, 0);
    let drawn: Vec<(aivora_tui::sessions::Kind, &str)> = lines
        .iter()
        .map(|line| (line.kind, line.text.as_str()))
        .collect();
    assert_eq!(
        drawn,
        vec![
            (aivora_tui::sessions::Kind::User, "quét dự án"),
            (aivora_tui::sessions::Kind::Tool, "bash"),
            (aivora_tui::sessions::Kind::ToolResult, "42 files"),
            (aivora_tui::sessions::Kind::Agent, "xong"),
        ],
        "the prompt, the call, its result, then the answer"
    );
    for line in &lines {
        for prefix in ["you: ", "agent: ", "tool "] {
            assert!(
                !line.text.starts_with(prefix),
                "{} repeats its speaker: {:?}",
                line.text,
                line.kind
            );
        }
    }
}

/// A message that only called tools leaves the calls themselves as its
/// lines, so the name of each tool is still on screen without a prefix.
#[test]
fn an_assistant_message_of_tool_calls_only_draws_its_calls() {
    let stored: Vec<String> = [Message::assistant_tool_calls(
        None,
        serde_json::json!([
            {"id": "call_1", "type": "function",
             "function": {"name": "read_file", "arguments": "{}"}},
            {"id": "call_2", "type": "function",
             "function": {"name": "shell", "arguments": "{}"}}
        ]),
    )]
    .iter()
    .map(|message| serde_json::to_string(message).expect("a message serialises"))
    .collect();

    let (hidden, lines) = preview_lines(&stored);

    assert_eq!(hidden, 0, "nothing was dropped");
    let drawn: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(drawn, vec!["read_file", "shell"], "one line per call");
    assert!(
        lines
            .iter()
            .all(|line| line.kind == aivora_tui::sessions::Kind::Tool),
        "a call is a step the agent took"
    );
}

/// A long conversation keeps its newest lines, says how many it left behind
/// in a note of its own, and the note is drawn as a note rather than as
/// something the reader or the agent said.
#[test]
fn a_long_conversation_keeps_its_tail_and_counts_the_rest() {
    let stored: Vec<String> = (0..PREVIEW_MESSAGES + 10)
        .map(|i| serde_json::to_string(&Message::user(&format!("câu {i}"))).expect("serialises"))
        .collect();

    let (hidden, lines) = preview_lines(&stored);

    assert_eq!(hidden, 10);
    assert_eq!(lines.len(), PREVIEW_MESSAGES);
    assert_eq!(lines[0].text, "câu 10");
    assert_eq!(lines[0].kind, aivora_tui::sessions::Kind::User);
}

/// The note that says the conversation goes further back is the first line
/// the page is handed, and it is nobody's words.
#[test]
fn the_preview_says_the_conversation_goes_further_back_in_a_note() {
    let dir = TempDir::new("note");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let cwd = dir.0.to_string_lossy().to_string();
    store.create_session("long", &cwd).expect("a session");
    let stored: Vec<String> = (0..PREVIEW_MESSAGES + 3)
        .map(|i| serde_json::to_string(&Message::user(&format!("câu {i}"))).expect("serialises"))
        .collect();
    store
        .replace_messages("long", &stored)
        .expect("stored messages");

    let body = session_preview(&store, "long", Lang::En)
        .expect("a preview")
        .expect("a stored session")
        .lines;

    assert_eq!(body[0].kind, aivora_tui::sessions::Kind::Note);
    assert_eq!(body[0].text, "… 3 older messages are not shown here");
    assert_eq!(body.len(), PREVIEW_MESSAGES + 1, "the note, then the tail");
    assert!(
        body[1..]
            .iter()
            .all(|line| line.kind == aivora_tui::sessions::Kind::User),
        "and the tail is the reader's own prompts"
    );
}

/// The conversation the preview tests draw: a prompt, a tool call, its
/// result, and the answer.
/// A prompt that arrived after the turn had already done something is a
/// steer, not a second question: the store keeps both as `user`, so the only
/// thing that tells them apart is what came before.
#[test]
fn a_user_message_inside_a_running_turn_reads_as_a_steer() {
    let stored: Vec<String> = [
        Message::user("quét dự án"),
        Message {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(serde_json::json!([
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ])),
            tool_call_id: None,
            reasoning_content: None,
        },
        Message::user("thôi bỏ qua"),
        Message::user("giờ làm cái khác"),
    ]
    .iter()
    .map(|message| serde_json::to_string(message).expect("a message serialises"))
    .collect();
    let (_, lines) = preview_lines(&stored);
    let drawn: Vec<(aivora_tui::sessions::Kind, &str)> = lines
        .iter()
        .map(|line| (line.kind, line.text.as_str()))
        .collect();
    assert_eq!(
        drawn,
        vec![
            (aivora_tui::sessions::Kind::User, "quét dự án"),
            (aivora_tui::sessions::Kind::Tool, "bash"),
            // The turn had run, so this one turned it.
            (aivora_tui::sessions::Kind::Steer, "thôi bỏ qua"),
            // And it opened a turn of its own, because the tool message
            // before it was not the start of the one it belongs to.
            (aivora_tui::sessions::Kind::User, "giờ làm cái khác"),
        ]
    );
}

/// A token count keeps three significant digits and a unit suffix, so a narrow
/// column stays readable and no digit run overflows.
#[test]
fn a_token_count_keeps_three_significant_digits_and_a_unit() {
    assert_eq!(compact_count(0), "0");
    assert_eq!(compact_count(980), "980");
    assert_eq!(compact_count(1_234), "1.23k");
    assert_eq!(compact_count(12_345), "12.3k");
    assert_eq!(compact_count(123_456), "123k");
    assert_eq!(
        compact_count(999_949),
        "1M",
        "the rounding carries the unit"
    );
    assert_eq!(compact_count(1_234_567), "1.23M");
    assert_eq!(compact_count(1_234_567_890), "1.23B");
    assert_eq!(compact_count(1_234_567_890_123), "1.23T");
}

/// The preview prints `Branch` and `Tokens` from what the store keeps, in the
/// order the page prints its facts and in the compact shape, and leaves `Tokens`
/// out for a session whose turns never reported any.
#[test]
fn the_preview_prints_the_stored_branch_and_token_pair() {
    let dir = TempDir::new("facts-branch");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let cwd = dir.0.to_string_lossy().to_string();
    store.create_session("branchy", &cwd).expect("a session");
    store
        .set_branch("branchy", Some("aivora-tui"))
        .expect("a recorded branch");
    store
        .add_tokens("branchy", 12_345, 456)
        .expect("reported tokens");

    let facts = |id: &str| {
        session_preview(&store, id, Lang::En)
            .expect("a preview")
            .expect("a stored session")
            .facts
    };
    let value = |id: &str, label: &str| {
        facts(id)
            .into_iter()
            .find(|(name, _)| name == label)
            .map(|(_, value)| value)
    };

    assert_eq!(value("branchy", "Branch").as_deref(), Some("aivora-tui"));
    assert_eq!(
        value("branchy", "Tokens").as_deref(),
        Some("12.3k in · 456 out"),
        "three significant digits and a unit, both directions"
    );
    assert_eq!(
        facts("branchy")
            .into_iter()
            .map(|(label, _)| label)
            .filter(|label| label != "Folder")
            .collect::<Vec<String>>(),
        vec!["First", "Branch", "Tokens", "Id"],
        "and in the order the page prints them"
    );

    // A session that reported nothing prints no count at all: a reader seeing
    // `0 in · 0 out` would believe the session ran for free.
    assert_eq!(value("branchy", "Folder"), Some(cwd));
    store
        .create_session("silent", &dir.0.to_string_lossy())
        .expect("a session");
    assert_eq!(
        value("silent", "Tokens"),
        None,
        "no stored count is no line"
    );
}
