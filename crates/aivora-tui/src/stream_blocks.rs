use super::*;
use ratatui::crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};

pub(crate) fn app() -> App {
    App {
        header: HeaderInfo::default(),
        options: Options::default(),
        entries: Vec::new(),
        input: String::new(),
        busy: false,
        tokens_in: 0,
        tokens_out: 0,
        turn_in: 0,
        turn_out: 0,
        turn_reported: false,
        status: "ready".into(),
        approval: None,
        shark_error_until: None,
        open_block: None,
        top: 0,
        viewport: 10,
        total: 0,
        follow: true,
        folded: std::collections::BTreeSet::new(),
        folded_items: std::collections::BTreeSet::new(),
        durations: std::collections::BTreeMap::new(),
        busy_since: None,
        regions: Regions::default(),
        selection: None,
        headers: Vec::new(),
        chat_area: Rect::default(),
        chat_rows: Vec::new(),
        pressed: None,
        commands: Vec::new(),
        palette: None,
        palette_link: None,
        last_usage: None,
        turn_opened: false,
        notice: None,
        sticky: None,
        prompt_rows: Vec::new(),
        sessions_link: None,
        ctx_link: None,
        model_link: None,
        thinking_link: None,
        mode_link: None,
        cancel_link: None,
        jump_link: None,
        queue: queue::Queue::default(),
        queue_hits: Vec::new(),
        cancel_requested: false,
        steer_queued: false,
        leave_requested: false,
        models: None,
        model_rows: Vec::new(),
        model_hits: Vec::new(),
        context_hits: Vec::new(),
        skills: None,
        skill_rows: Vec::new(),
        skills_hits: Vec::new(),
        skills_mark: None,
        skill_pending: std::collections::BTreeMap::new(),
        mcp: None,
        mcp_rows: Vec::new(),
        mcp_hits: Vec::new(),
        mcp_mark: None,
        settings: None,
        settings_rows: Vec::new(),
        settings_hits: Vec::new(),
        context: None,
        activity: Activity::default(),
        plan: todo_bar::Plan::default(),
        todo_link: None,
        plan_offer: None,
        plan_hits: Vec::new(),
        hovered: None,
        pending_line: None,
        page: None,
        page_rows: Vec::new(),
        page_folders: Vec::new(),
        page_folders_area: Rect::default(),
        page_list: Rect::default(),
        page_preview: Rect::default(),
        page_preview_text: Rect::default(),
        requests: None,
        answers: None,
        preview_asked: None,
    }
}

/// A test terminal and the screen it last drew, so assertions read the
/// frame back instead of the model that produced it.
pub(crate) fn drawn(a: &mut App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("test terminal");
    terminal
        .draw(|frame| draw_app(frame, a, 1.0))
        .expect("draw");
    screen(&terminal)
}

/// The same surface, speaking Vietnamese: what the binary hands the screen when
/// the config file says `language = "vi"`.
fn app_in(lang: Lang) -> App {
    let mut a = app();
    a.options.language = lang;
    a
}

/// Nothing about the translation is proven by the English frames alone: a table
/// that lost its Vietnamese half would draw English to a reader who chose
/// Vietnamese and fail nothing. This is the frame that would notice — the banner,
/// the plan bar's last word, the gate's three answers, the footer's two words and
/// the summary of a finished turn, all in the language `/lang vi` sets.
#[test]
fn the_vietnamese_frame_is_drawn_in_vietnamese() {
    let mut a = app_in(Lang::Vi);
    assert_eq!(a.lang(), Lang::Vi);
    a.header.model = String::new();
    let rows = drawn(&mut a, 100, 30).join(
        "
",
    );
    assert!(
        rows.contains("Chào cậu · Kaiyo Shark trông chừng"),
        "the greeting: {rows}"
    );
    assert!(
        rows.contains("Gõ /help để xem danh sách lệnh"),
        "the one hint: {rows}"
    );

    // A finished plan says so in Vietnamese.
    a.plan.set(vec![
        step("đọc layout", TodoStatus::Completed),
        step("vẽ thanh", TodoStatus::Completed),
    ]);
    let rows = drawn(&mut a, 100, 30).join(
        "
",
    );
    assert!(rows.contains("≡ 2/2 · xong"), "a finished plan: {rows}");

    // The gate's question, and the three answers, are the Vietnamese ones.
    let (reply, _pending) = std::sync::mpsc::channel();
    a.approval = Some(("bash".into(), r#"{"command":"ls"}"#.into(), reply, 0));
    let rows = drawn(&mut a, 100, 30).join(
        "
",
    );
    assert!(rows.contains("Agent hỏi cậu"), "the title: {rows}");
    assert!(
        rows.contains("[1] Cho phép một lần"),
        "the first answer: {rows}"
    );
    assert!(rows.contains("Esc từ chối"), "the keys: {rows}");
    a.approval = None;

    // And a finished turn's summary line.
    a.push_entry(Entry::user("quét dự án"));
    a.push_entry(Entry::Thought("cần ls".into()));
    let lines = text(&a, 80);
    assert!(
        lines.iter().any(|line| line.contains("Suy nghĩ")),
        "the reasoning label: {lines:?}"
    );
}

/// The composer's two rules.
///
/// It used to announce itself with rounded corners; it is two thin rules
/// now. The bottom one closes the slot, and the text rows climb from it by
/// their marker or their hanging indent — which also finds a composer
/// scrolled so far that its marker row is off screen.
fn composer_rules(rows: &[String]) -> (usize, usize) {
    let bottom = rows
        .iter()
        .rposition(|row| !row.is_empty() && row.chars().all(|cell| cell == '─'))
        .expect("the composer's bottom rule is on screen");
    let mut top = bottom;
    while top > 0 {
        let above = &rows[top - 1];
        // A text row is the marker, the hanging indent, or nothing at all:
        // the caret row of an empty prompt trims to nothing.
        let text = above.is_empty()
            || above.starts_with("  ")
            || above.starts_with("❯")
            || above.starts_with('/');
        if !text {
            break;
        }
        top -= 1;
    }
    (top - 1, bottom)
}

/// The banner is the transcript's first item, so it scrolls away with it
/// instead of holding rows of the frame for the whole session.
#[test]
fn the_banner_scrolls_with_the_transcript() {
    let mut a = app();
    a.header.version = "0.2.2".into();
    let rows = drawn(&mut a, 80, 24);
    // One row of air in front of the art, so the shark does not start on the
    // frame's own top edge.
    assert_eq!(rows[0], "", "the banner opens with a blank row");
    assert!(
        rows[1].contains("AIVORA CODE v0.2.2"),
        "the page opens with the banner: {rows:?}"
    );

    // A long page pushes it off the top, and the tail is what is on screen.
    for line in 0..40 {
        a.push_streamed(OpenBlock::Assistant, &format!("dòng {line}\n"));
    }
    let rows = drawn(&mut a, 80, 24);
    assert!(
        rows.iter().all(|row| !row.contains("AIVORA CODE")),
        "the banner scrolled away: {rows:?}"
    );
    assert!(rows.iter().any(|row| row.contains("dòng 39")), "{rows:?}");

    // Home brings it back, because it is page content, not chrome: the row of
    // air first, then the title.
    a.scroll_to_top();
    let rows = drawn(&mut a, 80, 24);
    assert_eq!(
        rows[0].trim_matches([' ', '▐']),
        "",
        "the banner opens with a blank row: {:?}",
        rows[0]
    );
    assert!(rows[1].contains("AIVORA CODE"), "{rows:?}");
}

/// The loading row: what runs, for how long, and how to stop it — then
/// nothing at all once the turn is over.
#[test]
fn the_loading_row_speaks_only_while_a_turn_runs() {
    let mut a = app();
    a.header.model = "agnes-3.0-flash".into();
    a.status = "working".into();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    let rows = drawn(&mut a, 80, 24);
    let (composer_top, _) = composer_rules(&rows);
    // The status sits directly above the box, and the row of air is above the
    // status: the gap separates the page from the line, not the line from the
    // box it belongs to.
    let loading = &rows[composer_top - 1];
    assert!(loading.contains("working"), "{loading:?}");
    assert_eq!(rows[composer_top - 2], "", "the row of air above it");
    assert!(loading.contains("Ctrl+C cancel"), "{loading:?}");
    assert!(loading.contains('s'), "the clock is running: {loading:?}");

    // Idle: the row is still there, but nothing is painted on it.
    a.busy = false;
    a.busy_since = None;
    a.status = "ready".into();
    let rows = drawn(&mut a, 80, 24);
    let (composer_top, _) = composer_rules(&rows);
    assert_eq!(
        rows[composer_top - 1].trim(),
        "",
        "an idle app says nothing above the box"
    );
}

/// The composer's border is clean: the working directory and the branch
/// moved to the footer, and the box holds the prompt and nothing else.
#[test]
fn the_composer_border_carries_no_title() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    a.header.worktree = "wt-1".into();
    a.header.branch = "main".into();
    let rows = drawn(&mut a, 80, 24);
    let (top, _) = composer_rules(&rows);
    for noise in ["aivora-code", "branch", "worktree", "chưa có PR"] {
        assert!(
            !rows[top].contains(noise),
            "{noise} is back on the border: {:?}",
            rows[top]
        );
    }
    // The same information is one line below it, in the footer.
    let footer = rows.last().expect("a footer");
    assert!(footer.contains("Project/aivora-code"), "{footer:?}");
    assert!(footer.contains("branch main"), "{footer:?}");
}

/// The composer grows with the prompt, stops at its share of the frame,
/// and always leaves the transcript a row.
#[test]
fn the_composer_grows_and_stops_at_its_cap() {
    let mut a = app();
    a.input = "một\nhai\nba".into();
    let rows = drawn(&mut a, 80, 24);
    let (top, bottom) = composer_rules(&rows);
    assert_eq!(bottom - top + 1, 5, "three lines of text and two rules");

    a.input = "dòng\n".repeat(40);
    let rows = drawn(&mut a, 80, 24);
    let (top, bottom) = composer_rules(&rows);
    // 40% of 24 rows is 9 text rows, plus the two rule rows.
    assert_eq!(bottom - top + 1, 9 + 2, "clamped to its share");
    assert!(top >= 1, "the transcript still has the rows above it");
}

/// The state that used to crowd the footer now sits on the top edge of the
/// box the reader types into, which leaves the footer for where you are and
/// how full the model's window is.
#[test]
fn the_footer_carries_places_and_the_composer_carries_state() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    a.header.branch = "main".into();
    a.header.model = "agnes-3.0-flash".into();
    a.header.mode = "ask".into();
    a.tokens_in = 900;
    a.tokens_out = 300;

    let rows = drawn(&mut a, 100, 24);
    let footer = rows.last().expect("a footer").clone();
    assert!(footer.starts_with("← sessions"), "{footer:?}");
    assert!(footer.contains("Project/aivora-code"), "{footer:?}");
    assert!(footer.contains("branch main"), "{footer:?}");
    for moved in [
        "agnes-3.0-flash",
        "mode ask",
        "tokens",
        "s1797581500622-21292",
    ] {
        assert!(
            !footer.contains(moved),
            "{moved} is still in the footer: {footer:?}"
        );
    }
    // Keys belong in /help; a footer that lists them is a manual.
    for gone in ["PgUp", "Ctrl+E", "kéo chuột", "q/Esc"] {
        assert!(!footer.contains(gone), "{gone} still in {footer:?}");
    }

    // The model and the mode are on the border of the composer.
    let (top, _) = composer_rules(&rows);
    assert!(rows[top].contains("agnes-3.0-flash"), "{:?}", rows[top]);
    assert!(rows[top].contains("ask"), "{:?}", rows[top]);
}

/// The frame side of the mouse work: an active drag is painted over the
/// finished page, and a plain click paints nothing.
#[test]
fn an_active_selection_is_painted_over_the_page() {
    let mut a = app();
    a.push_streamed(OpenBlock::Assistant, "chọn dòng này");
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();

    let mut selection = Selection::new(0, 1);
    selection.extend(20, 1);
    a.selection = Some(selection);
    terminal
        .draw(|frame| draw_app(frame, &mut a, 1.0))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    for x in 0..=20u16 {
        assert_eq!(
            buffer[(x, 1)].bg,
            SELECT_BG.color(),
            "column {x} carries the highlight"
        );
    }
    assert_ne!(buffer[(30, 1)].bg, SELECT_BG.color(), "the row ends");

    // A click is not a selection, so it paints nothing at all.
    a.selection = Some(Selection::new(4, 1));
    terminal
        .draw(|frame| draw_app(frame, &mut a, 1.0))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    assert_ne!(
        buffer[(4, 1)].bg,
        SELECT_BG.color(),
        "a click is not a drag"
    );
}

/// A frame smaller than the chrome still draws: the tiers squeeze rather
/// than panic, which is what a resized terminal does on the way down.
#[test]
fn a_tiny_frame_still_draws() {
    let mut a = app();
    a.input = "một hai ba".into();
    for (width, height) in [(1u16, 1u16), (4, 3), (10, 6), (30, 8)] {
        let rows = drawn(&mut a, width, height);
        assert_eq!(rows.len(), height as usize, "{width}x{height}");
    }
}

/// The approval question takes the composer's slot at the composer's
/// width, instead of covering the page it is asking about.
#[test]
fn the_approval_panel_sits_in_the_composer_slot() {
    let mut a = app();
    a.push_streamed(OpenBlock::Assistant, "đang chờ duyệt");
    let (reply, _pending) = std::sync::mpsc::channel();
    a.approval = Some((
        "bash".into(),
        r#"{"command":"rm -rf build"}"#.into(),
        reply,
        1,
    ));

    let rows = drawn(&mut a, 80, 24);
    let title = rows
        .iter()
        .position(|row| row.contains("Agent asks"))
        .expect("the question is on screen");
    assert!(
        rows[title].contains('╭'),
        "in a bordered slot: {:?}",
        rows[title]
    );
    assert!(rows[title + 1].contains("bash"), "{rows:?}");
    // The choices are the ones the keys answer, with the current one
    // highlighted.
    let options: Vec<&String> = rows
        .iter()
        .filter(|row| row.contains("[1]") || row.contains("[2]") || row.contains("[3]"))
        .collect();
    assert_eq!(options.len(), 3, "{rows:?}");
    assert!(rows.iter().any(|row| row.contains("[2] Always allow")));
    // The key hint is on the panel too: it is the last line, so the slot
    // has to be tall enough not to clip it.
    assert!(rows.iter().any(|row| row.contains("Esc deny")), "{rows:?}");
    // The transcript above it is untouched: the page is not covered.
    assert!(
        rows.iter().any(|row| row.contains("đang chờ duyệt")),
        "{rows:?}"
    );
    // And the slot is as wide as the composer would have been.
    assert_eq!(rows[title].chars().count(), 80);
}

fn screen(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> Vec<String> {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            let row: String = (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            row.trim_end().to_string()
        })
        .collect()
}

fn flat(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn text(app: &App, width: usize) -> Vec<String> {
    // The solid half of the pulse: a settled page never shows it, but a
    // test that sets busi
    app.transcript(width, transcript::PULSE_SOLID)
        .lines
        .iter()
        .map(flat)
        .collect()
}

/// A streamed reply arrives one fragment at a time; it is one message.
#[test]
fn streamed_deltas_stay_in_one_block() {
    let mut app = app();
    for delta in ["Hel", "lo", " there"] {
        app.push_streamed(OpenBlock::Assistant, delta);
    }
    assert_eq!(app.entries.len(), 1, "one entry, not one per delta");
    assert_eq!(text(&app, 80)[0], "Hello there", "the reply has no marker");
}

/// Reasoning streams the same way, and switching to the reply starts a
/// new block with a blank line between them.
#[test]
fn streamed_thought_stays_in_one_block() {
    let mut app = app();
    for delta in ["Let me ", "not run ", "tools"] {
        app.push_streamed(OpenBlock::Thought, delta);
    }
    app.push_streamed(OpenBlock::Assistant, "done");
    // A turn arrives folded; a reader opens it, and so does the test.
    app.toggle_all_groups();
    let lines = text(&app, 80);
    // One item is the block: no summary line repeating "Thought".
    assert_eq!(lines[0], "▾ Thought");
    assert_eq!(lines[1], "└ Let me not run tools");
    assert_eq!(lines[2], "", "a reply gets a gap before it");
    assert_eq!(lines[3], "done");
}

/// The complaint this exists for: a turn with one item must open when it is
/// clicked. The row is the block, so one click has to be enough.
#[test]
fn a_click_opens_a_single_item_turn() {
    let mut app = app();
    app.push_entry(Entry::user("hi bạn"));
    app.push_entry(Entry::Thought("The user said hi.".into()));

    let rows = drawn(&mut app, 80, 24);
    let row = rows
        .iter()
        .position(|line| line.contains("Thought"))
        .expect("the row is on screen") as u16;
    assert!(
        rows.iter().all(|line| !line.contains("The user said hi.")),
        "it arrives closed: {rows:?}"
    );

    app.press(4, row);
    app.release(4, row);
    let rows = drawn(&mut app, 80, 24);
    assert!(
        rows.iter().any(|line| line.contains("The user said hi.")),
        "one click opens it: {rows:?}"
    );
}

/// A block's rows are the rows it is drawn on, even after blank lines are
/// dropped, so a click lands on the block the reader pointed at.
#[test]
fn block_rows_point_at_the_rows_they_are_drawn_on() {
    let mut app = app();
    app.push_entry(Entry::user("quét"));
    app.push_streamed(OpenBlock::Assistant, "để xem\n\n");
    app.push_entry(Entry::Thought("cần ls".into()));
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls".into(),
        result: Some(ToolResult {
            ok: true,
            text: "src".into(),
        }),
    });

    let rendered = app.transcript(80, transcript::PULSE_SOLID);
    let rows: Vec<String> = rendered.lines.iter().map(flat).collect();
    assert!(!rendered.headers.is_empty());
    for block in &rendered.headers {
        assert!(block.last < rows.len(), "{block:?} past the page");
        assert!(block.first <= block.last, "{block:?} is inverted");
        let head = &rows[block.first];
        assert!(
            head.contains("Thought") || head.contains("bash") || head.contains("Ran"),
            "block {block:?} starts on {head:?}"
        );
    }
}

/// While a turn runs the composer's text is steering: handing it over must
/// not open a second prompt block, and must not restart the turn's clock.
#[test]
fn submitting_during_a_turn_steers_without_restarting_it() {
    let mut app = app();
    app.busy = true;
    app.busy_since = Some(Instant::now());
    let started = app.busy_since;
    app.input = "  thêm điều này  ".into();

    assert_eq!(app.submit().as_deref(), Some("thêm điều này"));
    assert!(app.input.is_empty(), "the composer is cleared");
    assert_eq!(
        app.busy_since, started,
        "the running turn keeps its own clock"
    );
    assert!(app.entries.is_empty(), "no prompt block is opened here");

    // Idle: the same call starts the turn.
    app.busy = false;
    app.busy_since = None;
    app.input = "một lượt mới".into();
    assert_eq!(app.submit().as_deref(), Some("một lượt mới"));
    assert!(app.busy, "a new turn marks the app busy");
    assert!(app.busy_since.is_some());
}

/// The rendered rows with their styles, for the tests that care about how a
/// run of text is drawn and not only about its characters.
fn styled_rows(app: &App, width: usize) -> Vec<Vec<(String, ratatui::style::Style)>> {
    app.transcript(width, transcript::PULSE_SOLID)
        .lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| (span.content.to_string(), span.style))
                .collect()
        })
        .collect()
}

/// A list item is markdown like any paragraph: its bullets carry bold and
/// inline code, and neither delimiter may reach the screen.
#[test]
fn a_bullet_list_renders_the_markdown_inside_it() {
    let mut app = app();
    app.push_entry(Entry::Assistant(
        "- **Chạy `bash`** để xem\n* dùng `read` cho file\n1. bước **một**".into(),
    ));

    let lines = text(&app, 80);

    assert_eq!(lines[0], "• Chạy bash để xem");
    assert_eq!(lines[1], "• dùng read cho file");
    assert_eq!(lines[2], "1. bước một");
    for line in &lines {
        assert!(!line.contains("**"), "no raw bold marker: {line:?}");
        assert!(!line.contains('`'), "no raw backtick: {line:?}");
    }
}

/// Inline code is a colour on the text, never a box: the page sits on a
/// wallpaper often enough that a highlight block reads as a hole in it.
#[test]
fn inline_code_colours_the_text_and_leaves_the_background_alone() {
    let mut app = app();
    app.push_entry(Entry::Assistant("gọi `bash` là chạy".into()));

    let rows = styled_rows(&app, 80);
    let code = rows[0]
        .iter()
        .find(|(text, _)| text == "bash")
        .expect("the code run is on the page");

    assert_eq!(code.1.fg, Some(crate::CYAN.color()));
    assert_eq!(code.1.bg, None, "inline code must not paint a background");
}

/// A bold run that crosses the wrap stays bold on both lines: the styles are
/// parsed first and each character carries its own through the wrap.
#[test]
fn a_long_bold_run_stays_bold_across_the_wrap() {
    let mut app = app();
    let bold = format!("**{}**", "đậm ".repeat(12));
    app.push_entry(Entry::Assistant(bold));

    let rows = styled_rows(&app, 40);

    assert!(rows.len() > 1, "the run wrapped: {rows:?}");
    for row in &rows {
        let joined: String = row.iter().map(|(text, _)| text.as_str()).collect();
        assert!(!joined.contains("**"), "no raw marker: {joined:?}");
        for (text, style) in row {
            if text.trim().is_empty() {
                continue;
            }
            assert!(
                style.add_modifier.contains(Modifier::BOLD),
                "{text:?} lost its weight in {joined:?}"
            );
        }
    }
}

/// Opening a reasoning block shows all of it — no tail truncation, and no
/// closing corner left dangling on an empty row.
#[test]
fn an_opened_thought_shows_every_line() {
    let mut app = app();
    let body = (0..25)
        .map(|index| format!("dòng {index}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n\n";
    app.push_entry(Entry::Thought(body));
    // The reader opened it.
    app.folded_items.clear();

    let lines = text(&app, 80);

    assert_eq!(lines[0], "▾ Thought");
    for index in 0..25 {
        assert!(
            lines
                .iter()
                .any(|line| line.contains(&format!("dòng {index}"))),
            "line {index} is missing: {lines:?}"
        );
    }
    assert!(
        !lines.iter().any(|line| line.contains("… (+")),
        "nothing is cut: {lines:?}"
    );
    assert_eq!(
        lines.last().unwrap(),
        "└ dòng 24",
        "the corner sits on the last line of text: {lines:?}"
    );
}

/// An open turn hangs its items from one bar, and its summary carries how
/// long the turn took.
#[test]
fn an_open_group_draws_a_bar_and_its_duration() {
    let mut app = app();
    app.push_entry(Entry::user("quét"));
    app.push_entry(Entry::Thought("nghĩ".into()));
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls".into(),
        result: Some(ToolResult {
            ok: true,
            text: "src\n\n".into(),
        }),
    });
    app.durations.insert(1, std::time::Duration::from_secs(72));
    // A turn arrives folded; this test is about the opened one.
    open_turn(&mut app);

    let lines = text(&app, 80);

    assert!(
        lines
            .iter()
            .any(|line| line == "▾ Ran 1 command and thought it over · 1m 12s"),
        "{lines:?}"
    );
    assert!(lines.iter().any(|line| line == "│ ▸ Thought"), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "└ ▸ bash ls"),
        "the last item closes the bar: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.trim_end() == "│ └"),
        "no corner on an empty row: {lines:?}"
    );
}

/// A turn that did one thing is one block, and folding it leaves one line.
#[test]
fn a_single_item_folds_to_its_own_line() {
    let mut app = app();
    app.push_entry(Entry::Thought("The user said hi.".into()));
    app.push_streamed(OpenBlock::Assistant, "chào bạn");

    // One item is the whole block, and it arrives folded: one line, and
    // the answer under it.
    let lines = text(&app, 80);
    assert_eq!(lines[0], "▸ Thought", "{lines:?}");
    assert!(lines.iter().any(|line| line == "chào bạn"), "{lines:?}");

    // Opening it brings the reasoning back, one column deep.
    app.folded_items.clear();
    let lines = text(&app, 80);
    assert_eq!(lines[0], "▾ Thought", "{lines:?}");
    assert_eq!(lines[1], "└ The user said hi.", "{lines:?}");
}

/// A tool call in the middle ends the run of text.
#[test]
fn a_tool_call_opens_a_new_block() {
    let mut app = app();
    app.push_streamed(OpenBlock::Assistant, "first");
    app.push_entry(Entry::Tool {
        name: "read".into(),
        detail: "a.txt".into(),
        result: None,
    });
    app.push_streamed(OpenBlock::Assistant, "second");
    assert_eq!(app.entries.len(), 3);
    // The turn arrives folded; open it the way a reader would.
    app.toggle_all_groups();
    let lines = text(&app, 80);
    assert!(
        lines.iter().any(|line| line == "▾ read a.txt"),
        "one call is the block itself: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("Ran")),
        "no summary wrapper for a single call: {lines:?}"
    );
    assert_eq!(lines.last().unwrap(), "second");
}

/// Tool arguments are summarized: the command, not a JSON dump.
#[test]
fn tool_arguments_are_summarized() {
    assert_eq!(
        transcript::compact_args("bash", r#"{"command":"ls -la","timeoutMs":1000}"#),
        "ls -la"
    );
    assert_eq!(transcript::compact_args("ls", r#"{"path":"."}"#), ".");
    assert_eq!(
        transcript::compact_args("glob", r#"{"pattern":"**/Cargo.toml"}"#),
        "**/Cargo.toml"
    );
    assert_eq!(
        transcript::compact_args("grep", r#"{"pattern":"fn main","path":"src"}"#),
        "fn main"
    );
    // A multi-line command stays on one line.
    assert_eq!(
        transcript::compact_args("bash", r#"{"command":"echo a\n echo b"}"#),
        "echo a echo b"
    );
}

/// The tools were renamed, and a session stored before the rename still
/// holds the old names: both spellings have to show the argument a reader
/// cares about, not the raw JSON for one and the command for the other.
#[test]
fn a_renamed_tool_shows_the_same_argument_under_either_name() {
    // shell / bash: the command.
    assert_eq!(
        transcript::compact_args("shell", r#"{"command":"git status"}"#),
        "git status"
    );
    assert_eq!(
        transcript::compact_args("bash", r#"{"command":"git status"}"#),
        "git status"
    );
    // search_text / grep and find_files / glob: the pattern.
    assert_eq!(
        transcript::compact_args("search_text", r#"{"pattern":"fn main","path":"src"}"#),
        "fn main"
    );
    assert_eq!(
        transcript::compact_args("grep", r#"{"pattern":"fn main","path":"src"}"#),
        "fn main"
    );
    assert_eq!(
        transcript::compact_args("find_files", r#"{"pattern":"**/Cargo.toml"}"#),
        "**/Cargo.toml"
    );
    assert_eq!(
        transcript::compact_args("glob", r#"{"pattern":"**/Cargo.toml"}"#),
        "**/Cargo.toml"
    );
}

/// Every tool that names a file first — the new reads and the old names —
/// shows its path.
#[test]
fn the_read_tools_show_the_path_they_were_given() {
    for name in [
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
        "read",
        "write",
        "edit",
        "ls",
        "file_info",
        "query_json",
        "process_fields",
        "convert_encoding",
        "sort_lines",
        "unique_lines",
        "select_columns",
        "translate_chars",
        "hash_file",
        "dir_size",
        "make_dir",
        "delete_path",
        "stamp_path",
        "path_file_name",
        "path_dir_name",
        "resolve_path",
    ] {
        assert_eq!(
            transcript::compact_args(name, r#"{"path":"src/main.rs"}"#),
            "src/main.rs",
            "{name} must show its path"
        );
    }
}

/// The tools the harness gained after the page was written: a job tool
/// names a job, a program lookup names a program, and the tools that take
/// two paths name the side the reader is asking about.
#[test]
fn the_job_and_program_tools_show_the_name_they_were_given() {
    assert_eq!(
        transcript::compact_args("job_output", r#"{"id":"job-1","sinceByte":0}"#),
        "job-1"
    );
    assert_eq!(
        transcript::compact_args("job_stop", r#"{"id":"job-2"}"#),
        "job-2"
    );
    assert_eq!(
        transcript::compact_args("find_program", r#"{"name":"cargo"}"#),
        "cargo"
    );
    assert_eq!(
        transcript::compact_args("compare_files", r#"{"left":"a.txt","right":"b.txt"}"#),
        "a.txt"
    );
    assert_eq!(
        transcript::compact_args("copy_path", r#"{"from":"src","to":"dst","recursive":true}"#),
        "src"
    );
    assert_eq!(
        transcript::compact_args("move_path", r#"{"from":"src","to":"dst"}"#),
        "src"
    );
    // A list of paths shows the first one, not the whole array.
    assert_eq!(
        transcript::compact_args("write_many_files", r#"{"paths":["one.rs","two.rs"]}"#),
        "one.rs"
    );
    // A call with nothing to show stays empty rather than showing braces.
    assert_eq!(transcript::compact_args("job_list", "{}"), "");
}

/// Opening an output shows all of it: no line cap, no hidden count, and the
/// corner on the last line that has text.
#[test]
fn an_opened_output_is_shown_whole() {
    let mut app = app();
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "seq 1 5".into(),
        result: Some(ToolResult {
            ok: true,
            text: "one\ntwo\nthree\nfour\nfive".into(),
        }),
    });
    app.folded_items.clear();
    let lines = text(&app, 60);
    assert_eq!(
        lines,
        vec![
            "▾ bash seq 1 5",
            "│ one",
            "│ two",
            "│ three",
            "│ four",
            "└ five",
        ],
        "every line of the output is on the page"
    );
    assert!(
        !lines.iter().any(|line| line.contains("… (+")),
        "nothing is summarised away: {lines:?}"
    );
    for line in &lines {
        assert!(line.chars().count() <= 60, "{line:?}");
    }
}

/// A failure gets one line of its own: a folded group must not hide why
/// something did not work.
#[test]
fn a_failed_call_keeps_its_reason() {
    let mut app = app();
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls /nope".into(),
        result: Some(ToolResult {
            ok: false,
            text: "No such file or directory
second line"
                .into(),
        }),
    });
    app.toggle_all_groups();
    let lines = text(&app, 60);
    assert_eq!(
        lines,
        vec![
            "▾ bash ls /nope",
            "│ ✗ No such file or directory",
            "└ second line",
        ],
        "the reason sits under the call that failed"
    );
}

/// Folding is the reader's choice, and a closed group still says what ran.
#[test]
fn a_group_folds_to_one_line() {
    let mut app = app();
    app.push_entry(Entry::Thought("thinking".into()));
    app.push_entry(Entry::Tool {
        name: "read".into(),
        detail: "a.txt".into(),
        result: Some(ToolResult {
            ok: true,
            text: "contents".into(),
        }),
    });

    // A finished turn arrives as one line: the turn is closed, and so is
    // everything in it.
    assert_eq!(
        text(&app, 80),
        vec!["▸ Ran 1 command and thought it over"],
        "closed: what it did is one line"
    );

    // Opened, one line per item, each still folded.
    open_turn(&mut app);
    assert_eq!(
        text(&app, 80),
        vec![
            "▾ Ran 1 command and thought it over",
            "│ ▸ Thought",
            "└ ▸ read a.txt",
        ]
    );

    // Folding one item hides its rows and leaves the turn open.
    app.headers = vec![(
        1,
        1,
        transcript::Header {
            key: 0,
            group: false,
        },
    )];
    app.toggle_header_at(1);
    assert!(!app.folded_items.contains(&0), "the clicked item opened");
    assert!(app.folded_items.contains(&1), "the other stayed closed");
    assert!(app.folded.is_empty(), "the turn is still open");

    // Closing the turn leaves the one summary line.
    app.fold_all_groups();
    assert_eq!(
        text(&app, 80),
        vec!["▸ Ran 1 command and thought it over"],
        "folded: one summary line"
    );

    // Ctrl+E opens everything again.
    app.toggle_all_groups();
    assert!(app.folded.is_empty());
    assert_eq!(text(&app, 80).len(), 5, "both items opened");
}

/// While a turn runs, its block carries a solid square, so a glance down the
/// transcript finds the row that is still moving, and it stays one line. Once
/// it settles, the square turns into the handle a click acts on.
#[test]
fn a_running_turn_pulses_its_block() {
    let mut app = app();
    app.push_entry(Entry::user("quét dự án"));
    app.push_entry(Entry::Thought("đang nghĩ".into()));
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls".into(),
        result: None,
    });
    app.busy = true;

    // While the turn runs its own line wears the pulse, and nothing hangs
    // off it: the reading stays one line until asked.
    let lines = text(&app, 80);
    assert!(
        lines
            .iter()
            .any(|line| line == "■ Ran 1 command and thought it over"),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("│ ") || line.starts_with("└ ")),
        "a closed turn draws no child row: {lines:?}"
    );

    // The turn settles: the pulse becomes a fold handle, and the turn is
    // still that one line.
    app.busy = false;
    let lines = text(&app, 80);
    assert!(
        lines
            .iter()
            .any(|line| line == "▸ Ran 1 command and thought it over"),
        "{lines:?}"
    );

    // Opened, each item wears the marker its own state earns.
    open_turn(&mut app);
    let lines = text(&app, 80);
    assert!(
        lines
            .iter()
            .any(|line| line == "▾ Ran 1 command and thought it over"),
        "{lines:?}"
    );
    assert!(lines.iter().any(|line| line == "│ ▸ Thought"), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "└ ▪ bash ls"),
        "a call with nothing to open says so, and closes the run: {lines:?}"
    );
}

/// The whole path the event loop takes: entries arrive, a frame is drawn,
/// a click folds a block, the wheel scrolls, Ctrl+E opens everything. The
/// frame is read back from the buffer, not asserted on the model.
#[test]
fn a_turn_draws_and_answers_the_mouse_and_the_keys() {
    let mut app = app();
    app.header.model = "agnes-3.0-flash".into();
    app.header.mode = "ask".into();

    app.push_entry(Entry::user("quét dự án"));
    app.push_streamed(OpenBlock::Thought, "Cần xem cấu trúc trước.");
    app.push_entry(Entry::Tool {
        name: "ls".into(),
        detail: ".".into(),
        result: Some(ToolResult {
            ok: true,
            text: "crates\nsrc".into(),
        }),
    });
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls /nope".into(),
        result: Some(ToolResult {
            ok: false,
            text: "No such file or directory".into(),
        }),
    });
    app.push_streamed(OpenBlock::Assistant, "Xong.");

    // Tall enough that the whole turn is on screen: the transcript gets
    // the height minus the header, the input box and the footer.
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
    let mut draw = |app: &mut App| {
        terminal
            .draw(|frame| draw_app(frame, app, 1.0))
            .expect("draw");
        screen(&terminal)
    };

    // 1. A settled turn is one line: what it did, then the answer. Nothing
    //    is dumped on screen unasked.
    let rows = draw(&mut app);
    let joined = rows.join("\n");
    assert!(joined.contains("> quét dự án"), "{joined}");
    assert!(
        joined.contains("▸ Ran 2 commands and thought it over"),
        "{joined}"
    );
    assert!(!joined.contains("│ ▸ ls ."), "folded: {joined}");
    assert!(joined.contains("Xong."), "{joined}");

    // 2. A click on the summary opens the turn: one line per item, each
    //    still folded.
    let row = rows
        .iter()
        .position(|line| line.contains("▸ Ran 2 commands"))
        .expect("the summary is on screen") as u16;
    app.press(4, row);
    app.release(4, row);
    let rows = draw(&mut app);
    let joined = rows.join("\n");
    assert!(
        joined.contains("▾ Ran 2 commands and thought it over"),
        "{joined}"
    );
    assert!(joined.contains("│ ▸ Thought"), "{joined}");
    assert!(joined.contains("│ ▸ ls ."), "{joined}");
    assert!(joined.contains("└ ▸ bash ls /nope"), "{joined}");
    assert!(!joined.contains("│ crates"), "items stay folded: {joined}");

    // 3. A click on an item opens only that item's body.
    let row = rows
        .iter()
        .position(|line| line.contains("▸ ls ."))
        .expect("the item is on screen") as u16;
    app.press(4, row);
    app.release(4, row);
    let rows = draw(&mut app);
    let joined = rows.join("\n");
    assert!(joined.contains("│ ▾ ls ."), "{joined}");
    assert!(joined.contains("│ │ crates"), "{joined}");
    assert!(joined.contains("│ └ src"), "{joined}");
    assert!(
        joined.contains("└ ▸ bash ls /nope"),
        "the sibling stayed closed"
    );

    // 4. A click on the summary closes the turn again: one line, the items
    //    gone, the answer kept.
    let row = rows
        .iter()
        .position(|line| line.contains("▾ Ran 2 commands"))
        .expect("the turn header is on screen") as u16;
    app.press(4, row);
    app.release(4, row);
    let joined = draw(&mut app).join("\n");
    assert!(joined.contains("▸ Ran 2 commands"), "{joined}");
    assert!(!joined.contains("│ ▸ ls ."), "the items are gone: {joined}");
    assert!(joined.contains("Xong."), "the answer stays: {joined}");

    // 5. Ctrl+E opens everything, and again closes it all.
    app.toggle_all_groups();
    let joined = draw(&mut app).join("\n");
    assert!(joined.contains("│ ▾ ls ."), "{joined}");
    app.toggle_all_groups();
    let joined = draw(&mut app).join("\n");
    assert!(!joined.contains("│ ▾ ls ."), "closed: {joined}");

    // 6. The wheel scrolls: the page has to overflow first.
    for line in 0..40 {
        app.push_streamed(OpenBlock::Assistant, &format!("dòng {line}\n"));
    }
    draw(&mut app);
    let bottom = app.top;
    assert!(bottom > 0, "the transcript overflows");
    app.scroll_by(3);
    assert_eq!(app.top, bottom - 3, "one notch up is three lines");
    assert!(!app.follow, "scrolling away from the tail holds the view");
    app.scroll_to_end();
    assert_eq!(app.top, bottom, "End returns to the tail");
    assert!(app.follow);
}

/// A drag inside the transcript is a selection clamped to it; a press
/// outside is not a selection at all.
#[test]
fn a_drag_over_the_chat_becomes_a_selection_inside_it() {
    let mut a = app();
    a.chat_area = Rect::new(0, 5, 40, 10);
    a.regions.clear();
    a.regions.register(a.chat_area, Target::Chat);

    a.press(4, 7);
    assert!(a.selection.is_some(), "the press starts a selection");
    a.drag_to(30, 90);
    let selection = a.selection.expect("still selecting");
    assert_eq!(selection.bounds().1, (30, 14), "clamped to the last row");
    assert!(!selection.collapsed());

    // Nothing was drawn on those rows, so the release has nothing to copy.
    a.chat_rows = Vec::new();
    a.release(30, 14);
    assert!(a.selection.is_none(), "the selection is spent");
    assert_eq!(a.status, "ready", "no copy message");

    // Outside the transcript, a press is not a selection.
    a.press(4, 2);
    assert!(a.selection.is_none());
}

/// A click on a block header folds it, and a drag past it does not: the
/// wheel and the click belong to the app, text selection to Shift+drag.
#[test]
fn a_click_on_a_header_folds_that_block() {
    let mut app = app();
    app.push_entry(Entry::Thought("thinking".into()));
    // This test is about where a click lands, so start from open.
    app.folded.clear();
    app.headers = vec![
        (
            6,
            10,
            transcript::Header {
                key: 0,
                group: true,
            },
        ),
        (
            9,
            9,
            transcript::Header {
                key: 1,
                group: false,
            },
        ),
    ];
    app.press(4, 7);
    app.release(4, 7);
    assert!(
        app.folded.contains(&0),
        "a click inside the turn folds the turn"
    );
    app.press(4, 9);
    app.release(4, 9);
    assert!(
        app.folded_items.contains(&1),
        "an item folds on its own set"
    );
    app.press(4, 9);
    app.release(4, 9);
    assert!(!app.folded_items.contains(&1), "clicking again opened it");
    // A release on another row is a drag, not a click.
    app.press(4, 7);
    app.release(4, 9);
    assert!(app.folded.contains(&0), "the drag left the block alone");
}

/// The sketch the tree was asked for, line for line.
#[test]
fn the_turn_tree_matches_the_sketch() {
    let mut app = app();
    app.push_entry(Entry::Thought(
        "File hello.txt đang chứa hello old, cần sửa thành hello new rồi kiểm tra lại.".into(),
    ));
    app.push_entry(Entry::Tool {
        name: "edit".into(),
        detail: "/tmp/aivora-face-test/hello.txt".into(),
        result: Some(ToolResult {
            ok: true,
            text: "- hello old\n+ hello new".into(),
        }),
    });
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls /nope".into(),
        result: Some(ToolResult {
            ok: false,
            text: "No such file or directory".into(),
        }),
    });

    // A settled turn is one line. Opened, it is one line per item, each hanging
    // off the bar the turn draws down its left edge, and only the last of them
    // turns the corner with `└`.
    assert_eq!(
        text(&app, 100),
        vec!["▸ Ran 2 commands and thought it over"],
        "closed: one line"
    );
    open_turn(&mut app);
    assert_eq!(
        text(&app, 100),
        vec![
            "▾ Ran 2 commands and thought it over",
            "│ ▸ Thought",
            "│ ▸ edit /tmp/aivora-face-test/hello.txt",
            "└ ▸ bash ls /nope",
        ]
    );

    // Opening an item shows its body two cells in from the bar, and only
    // the turn's very last row closes.
    app.folded_items.clear();
    assert_eq!(
        text(&app, 100),
        vec![
            "▾ Ran 2 commands and thought it over",
            "│ ▾ Thought",
            "│ └ File hello.txt đang chứa hello old, cần sửa thành hello new rồi kiểm tra lại.",
            "│ ▾ edit /tmp/aivora-face-test/hello.txt",
            "│ │ - hello old",
            "│ └ + hello new",
            "│ ▾ bash ls /nope",
            "└ └ ✗ No such file or directory",
        ]
    );

    // Closing the turn leaves its one line and nothing else.
    app.folded_items.clear();
    app.folded.insert(0);
    assert_eq!(
        text(&app, 100),
        vec!["▸ Ran 2 commands and thought it over"]
    );
}

/// A note that lands after the answer — the round-cap warning — is part of
/// the turn but outside its tree, so folding the turn must not eat it.
#[test]
fn a_note_after_the_answer_survives_the_fold() {
    let mut app = app();
    app.push_entry(Entry::Thought("cần xem thư mục dự án".into()));
    app.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls".into(),
        result: Some(ToolResult {
            ok: true,
            text: "Cargo.toml".into(),
        }),
    });
    app.push_streamed(OpenBlock::Assistant, "Tôi đang trong thư mục target/debug");
    app.push_entry(Entry::Note(
        "Lượt bị dừng vì hết số vòng tool (max_rounds). Gửi tiếp nếu cần làm nốt.".into(),
    ));

    let lines = text(&app, 100);
    let answer = lines
        .iter()
        .position(|line| line.contains("target/debug"))
        .expect("the answer is on the page");
    let note = lines
        .iter()
        .position(|line| line.contains("max_rounds"))
        .expect("the note is on the page");
    assert!(note > answer, "the note follows the answer: {lines:?}");

    // Closing the turn keeps the answer and the note.
    app.fold_all_groups();
    let lines = text(&app, 100);
    assert!(
        lines[0].starts_with("▸ Ran 1 command"),
        "the turn still folds to one line: {lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("target/debug")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("max_rounds")),
        "a folded turn must not swallow the note: {lines:?}"
    );
}

/// The prompt is marked and ruled off; the reply is not.
#[test]
fn the_prompt_is_marked_and_ruled() {
    let mut app = app();
    app.push_entry(Entry::user("sửa hello.txt"));
    let lines = text(&app, 40);
    assert_eq!(lines[0], "> sửa hello.txt");
    assert_eq!(lines[1], "─".repeat(40));
    assert_eq!(lines.len(), 2, "prompt then rule, nothing else");
}

/// Everything one turn did is one group, even when the model narrates
/// between rounds: a single request must not read as several runs.
#[test]
fn one_turn_is_one_group_even_with_narration() {
    let mut app = app();
    app.push_entry(Entry::user("quét dự án"));
    app.push_entry(Entry::Tool {
        name: "ls".into(),
        detail: ".".into(),
        result: None,
    });
    app.push_entry(Entry::Tool {
        name: "grep".into(),
        detail: "fn main".into(),
        result: None,
    });
    app.push_entry(Entry::Assistant("Để tôi xem thêm.".into()));
    app.push_entry(Entry::Tool {
        name: "read".into(),
        detail: "src/main.rs".into(),
        result: None,
    });
    app.push_entry(Entry::Assistant("Xong.".into()));
    // The turn arrives folded; open it to see the group it is.
    open_turn(&mut app);
    let lines = text(&app, 80);
    assert_eq!(
        lines.iter().filter(|line| line.starts_with("▾ ")).count(),
        1,
        "one summary line: {lines:?}"
    );
    assert_eq!(lines[0], "> quét dự án");
    for want in [
        "▾ Ran 3 commands",
        "│ ▪ ls .",
        "│ ▪ grep fn main",
        "└ ▪ read src/main.rs",
        "Để tôi xem thêm.",
        "Xong.",
    ] {
        assert!(lines.iter().any(|line| line == want), "{want:?}: {lines:?}");
    }
}

/// Streamed replies carry their own blank lines; the page keeps one, not
/// four, so the transcript does not open holes between blocks.
#[test]
fn runs_of_blank_lines_collapse_to_one() {
    let mut app = app();
    app.push_streamed(
        OpenBlock::Assistant,
        "một



hai",
    );
    let lines = text(&app, 40);
    assert_eq!(lines, vec!["một", "", "hai"], "{lines:?}");
}

/// Markdown markers are rendered, not printed.
#[test]
fn markdown_loses_its_markers() {
    let mut app = app();
    app.push_streamed(
        OpenBlock::Assistant,
        "**bold** and `code`\n# heading\n- item\n1. first",
    );
    let joined = text(&app, 80).join("\n");
    assert!(joined.contains("bold and code"), "{joined}");
    assert!(!joined.contains("**"), "{joined}");
    assert!(!joined.contains('`'), "{joined}");
    assert!(
        joined.contains("heading") && !joined.contains('#'),
        "{joined}"
    );
    assert!(joined.contains("• item"), "{joined}");
    assert!(joined.contains("1. first"), "{joined}");
}

/// A fenced block is one thin frame across the width, and nothing is
/// painted behind the code.
#[test]
fn fenced_code_draws_a_thin_frame() {
    let mut app = app();
    app.push_streamed(
        OpenBlock::Assistant,
        "```rust\nfn main() {}\nlet x = 1;\n```",
    );
    let lines = text(&app, 80);
    assert_eq!(lines.len(), 4, "top, two rows, bottom: {lines:?}");
    assert!(lines[0].starts_with('┌'), "{lines:?}");
    assert!(
        lines[0].contains("─ rust "),
        "the language tags the top rule: {lines:?}"
    );
    assert!(lines[0].ends_with('┐'), "{lines:?}");
    assert!(lines[1].starts_with("│ fn main() {}"), "{lines:?}");
    assert!(
        lines[1].ends_with('│'),
        "the right border closes: {lines:?}"
    );
    assert!(lines[2].starts_with("│ let x = 1;"), "{lines:?}");
    assert!(lines[3].starts_with('└'), "{lines:?}");
    assert!(lines[3].ends_with('┘'), "{lines:?}");
    assert_eq!(lines[0].chars().count(), 80, "the frame spans the width");
    assert_eq!(lines[1].chars().count(), 80, "and so does its body");
}

/// A tab is not one column: expanding it keeps the measured width honest.
#[test]
fn tabs_are_expanded_before_measuring() {
    assert_eq!(transcript::wrap("a\tb", 20), vec!["a    b"]);
    assert_eq!(transcript::wrap("a\r\nb", 20), vec!["a", "b"]);
}

/// Wrapping keeps words whole and breaks only over-long ones.
#[test]
fn wrap_keeps_words_and_breaks_long_ones() {
    assert_eq!(transcript::wrap("Chào bạn nhé", 8), vec!["Chào bạn", "nhé"]);
    assert_eq!(
        transcript::wrap("abcdefghij", 4),
        vec!["abcd", "efgh", "ij"]
    );
}

/// Nothing in the transcript is wider than the frame.
#[test]
fn lines_fit_the_width() {
    let mut app = app();
    app.push_entry(Entry::user("hãy đọc file này và tóm tắt nội dung"));
    app.push_streamed(
        OpenBlock::Assistant,
        "Đây là một câu trả lời dài để kiểm tra việc xuống dòng theo chiều rộng.",
    );
    for width in [20usize, 40] {
        for line in text(&app, width) {
            assert!(
                line.chars().count() <= width,
                "{:?} is wider than {width}",
                line
            );
        }
    }
}

/// Scrolling leaves follow mode, clamps, and returns at the tail.
#[test]
fn scroll_clamps_and_follows_the_tail() {
    let mut app = app();
    app.viewport = 10;
    app.total = 30;
    assert!(app.follow);

    app.scroll_by(5);
    assert!(!app.follow, "scrolling up stops following");
    assert_eq!(app.top, 15, "five lines back from the tail");

    app.scroll_by(-100);
    assert_eq!(app.top, 20);
    assert!(app.follow, "back at the tail");

    app.scroll_by(1000);
    assert_eq!(app.top, 0, "clamped to the top");
    assert!(!app.follow);

    app.scroll_to_end();
    assert!(app.follow);
    assert_eq!(app.top, 20);
}

/// One cell of a drawn frame: its glyph plus the three style channels a
/// text snapshot cannot show.
fn cell_at(
    terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
    x: u16,
    y: u16,
) -> (String, Color, Color, Modifier) {
    let cell = &terminal.backend().buffer()[(x, y)];
    (cell.symbol().to_string(), cell.fg, cell.bg, cell.modifier)
}

/// A drawn frame kept around, so styles are read from the same frame the
/// snapshot shows.
fn frame(a: &mut App, width: u16, height: u16) -> ratatui::Terminal<ratatui::backend::TestBackend> {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("test terminal");
    terminal.draw(|f| draw_app(f, a, 1.0)).expect("draw");
    terminal
}

/// Where a needle's first glyph lands: the column in cells, not in bytes,
/// because every call to account for here is box drawing or Vietnamese.
fn find(rows: &[String], needle: &str) -> (u16, u16) {
    for (y, row) in rows.iter().enumerate() {
        if let Some(byte) = row.find(needle) {
            return (row[..byte].chars().count() as u16, y as u16);
        }
    }
    panic!("{needle:?} is on screen: {rows:#?}");
}

/// A turn arrives folded to its summary line. Open the turn but leave its
/// items folded: this is the tree a reader sees after one click.
fn open_turn(a: &mut App) {
    a.folded.clear();
}

/// A turn that ran one tool and thought once, with a recorded duration, so
/// the summary line has both things it reports.
fn turn(a: &mut App) {
    a.push_entry(Entry::user("dọn build đi"));
    a.push_entry(Entry::Thought("xem thư mục trước đã".into()));
    a.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls build".into(),
        result: Some(ToolResult {
            ok: true,
            text: "target".into(),
        }),
    });
    a.durations.insert(1, std::time::Duration::from_secs(7));
}

/// The activity group, closed and then open: a summary that carries what
/// ran and how long it took, then the children under one vertical bar.
#[test]
fn an_activity_group_reads_as_one_line_then_opens_under_a_bar() {
    let mut a = app();
    turn(&mut a);

    // Closed: the summary is the whole turn, so nothing hangs off it.
    a.fold_all_groups();
    let closed = drawn(&mut a, 80, 24);
    let summary = closed
        .iter()
        .position(|row| row.contains("Ran 1 command and thought it over"))
        .unwrap_or_else(|| panic!("the summary is on screen: {closed:#?}"));
    assert!(
        closed[summary].contains('▸'),
        "a folded turn says it can be opened: {:?}",
        closed[summary]
    );
    assert!(
        closed[summary].contains("· 7s"),
        "the duration rides on the summary: {:?}",
        closed[summary]
    );
    assert!(
        !closed.iter().any(|row| row.contains("xem thư mục trước")),
        "closed means the children are not drawn: {closed:#?}"
    );
    insta::assert_snapshot!("activity_group_closed", closed.join("\n"));

    // Open: the bar down the outside, the children under it.
    a.toggle_all_groups();
    let open = drawn(&mut a, 80, 24);
    assert!(
        open.iter().any(|row| row.contains("xem thư mục trước")),
        "the opened thought is on the page: {open:#?}"
    );
    assert!(
        open.iter().any(|row| row.contains("│ ")),
        "the children hang from the bar: {open:#?}"
    );
    // The closing `└` sits on the last row that has text on it, never on a
    // blank row of its own.
    assert!(
        !open.iter().any(|row| row.trim_end().ends_with('└')),
        "a `└` row with nothing after it: {open:#?}"
    );
    insta::assert_snapshot!("activity_group_open", open.join("\n"));
}

/// A thinking block nobody truncated: the page opens on its tail, its top
/// is still reachable, and no line was dropped to fit the frame.
#[test]
fn a_long_thought_is_never_cut() {
    let mut a = app();
    a.push_entry(Entry::user("nghĩ kỹ rồi làm"));
    let thought: Vec<String> = (1..=30).map(|n| format!("dòng suy nghĩ số {n}")).collect();
    a.push_entry(Entry::Thought(thought.join("\n")));
    a.toggle_all_groups();

    let tail = drawn(&mut a, 80, 24);
    assert!(
        tail.iter().any(|row| row.contains("số 30 ")),
        "the last line is on the page: {tail:#?}"
    );
    a.scroll_to_top();
    let top = drawn(&mut a, 80, 24);
    assert!(
        top.iter().any(|row| row.contains("số 1 ")),
        "the first line is still reachable: {top:#?}"
    );
    assert!(
        !top.iter().chain(tail.iter()).any(|row| row.contains('…')),
        "nothing is elided: {top:#?}"
    );
    insta::assert_snapshot!("long_thought_uncut", top.join("\n"));
}

/// Markdown is drawn, not printed: on a real frame, a paragraph and the
/// three list forms lose their markers, including across a wrap.
#[test]
fn markdown_markers_never_reach_the_page() {
    let mut a = app();
    a.push_entry(Entry::user("giải thích giúp"));
    a.push_entry(Entry::Assistant(
        "Đây là **chữ đậm** cùng `cargo test` trong một câu đủ dài để phải xuống dòng, và **đậm có `code` bên trong** cũng vậy.\n- gạch đầu dòng có **đậm**\n* sao cũng là bullet với `code`\n1. mục số một có **đậm**\n"
            .into(),
    ));

    let page = drawn(&mut a, 80, 24).join("\n");
    assert!(!page.contains("**"), "bold markers leaked: {page}");
    assert!(!page.contains('`'), "code markers leaked: {page}");
    for kept in [
        "chữ đậm",
        "cargo test",
        "có code bên trong",
        "• gạch đầu dòng có đậm",
        "• sao cũng là bullet với code",
        "1. mục số một có đậm",
    ] {
        assert!(page.contains(kept), "{kept} survived the markup: {page}");
    }
    insta::assert_snapshot!("markdown_paragraph_and_list", page);
}

/// Inline code is a colour, not a highlight, and bold around it keeps the
/// weight. Read cell by cell, because a text snapshot sees neither.
#[test]
fn inline_code_is_cyan_and_never_highlighted() {
    let mut a = app();
    a.push_entry(Entry::user("chạy test đi"));
    a.push_entry(Entry::Assistant(
        "gõ `cargo test` rồi **đậm `--all` luôn**".into(),
    ));
    let terminal = frame(&mut a, 80, 24);
    let rows = screen(&terminal);

    let (x, y) = find(&rows, "cargo test");
    let run: String = (0..10).map(|d| cell_at(&terminal, x + d, y).0).collect();
    assert_eq!(run, "cargo test", "the run is contiguous: {rows:#?}");
    for offset in 0..10u16 {
        let (_, fg, bg, _) = cell_at(&terminal, x + offset, y);
        assert_eq!(fg, CYAN.color(), "inline code is cyan at {offset}");
        assert_eq!(bg, Color::Reset, "and never highlighted at {offset}");
    }

    // Code inside bold keeps the weight as well as the colour.
    let (x, y) = find(&rows, "--all");
    let (_, fg, bg, modifier) = cell_at(&terminal, x, y);
    assert_eq!(fg, CYAN.color(), "still the code colour");
    assert_eq!(bg, Color::Reset, "still no highlight");
    assert!(
        modifier.contains(Modifier::BOLD),
        "the bold run carries through the code: {modifier:?}"
    );
}

/// A finished turn is one line until the reader asks for the tree. The
/// summary is the only handle, so a click on it has to be enough.
#[test]
fn a_finished_turn_stays_closed_until_it_is_clicked() {
    let mut a = app();
    turn(&mut a);

    let rows = drawn(&mut a, 80, 24);
    let header = rows
        .iter()
        .position(|row| row.contains("Ran 1 command and thought it over"))
        .expect("the summary is on screen");
    assert!(
        rows[header].contains('▸'),
        "it arrives closed: {:?}",
        rows[header]
    );
    assert!(
        !rows.iter().any(|row| row.contains("xem thư mục trước")),
        "and draws nothing inside itself: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("bash ls build")),
        "not even the name of what it ran: {rows:#?}"
    );
    insta::assert_snapshot!("finished_turn_closed", rows.join("\n"));

    a.press(4, header as u16);
    a.release(4, header as u16);
    let rows = drawn(&mut a, 80, 24);
    let header = rows
        .iter()
        .position(|row| row.contains("Ran 1 command and thought it over"))
        .expect("the summary is still on screen");
    assert!(
        rows[header].contains('▾'),
        "one click opens it: {:?}",
        rows[header]
    );
    // Opened, the turn is a tree of folded items: a reader sees what ran,
    // and still has to open the one whose body they want.
    assert!(
        rows.iter().any(|row| row.contains("Thought")),
        "the thinking row is on the page: {rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("bash ls build")),
        "and the call it made: {rows:#?}"
    );
}

/// A fenced block is a thin frame and nothing else: not one cell behind the
/// code carries a background, so the page shows through it.
#[test]
fn a_fenced_block_is_a_frame_with_nothing_painted_behind_it() {
    let mut a = app();
    a.push_entry(Entry::user("xem đi"));
    a.push_entry(Entry::Assistant(
        "```\nfn main() {}\nlet x = 1;\n```".into(),
    ));
    let terminal = frame(&mut a, 60, 24);
    let rows = screen(&terminal);

    let top = rows
        .iter()
        .position(|row| row.contains('┌'))
        .expect("the frame opens");
    let bottom = rows
        .iter()
        .position(|row| row.contains('└'))
        .expect("the frame closes");
    assert!(rows[top].contains('┐'), "{rows:#?}");
    assert!(rows[bottom].contains('┘'), "{rows:#?}");
    assert!(rows[top + 1].contains("│ fn main() {}"), "{rows:#?}");
    assert!(rows[top + 2].contains("│ let x = 1;"), "{rows:#?}");

    for y in top..=bottom {
        for x in 0..60u16 {
            let (_, _, bg, _) = cell_at(&terminal, x, y as u16);
            assert_eq!(bg, Color::Reset, "no highlight at ({x}, {y}): {rows:#?}");
        }
    }
    insta::assert_snapshot!("fence_frame", rows.join("\n"));
}

/// A heading is weight and colour, never an underline, and it keeps a row of
/// air above and below so it is not glued to its paragraph.
#[test]
fn a_heading_is_bold_and_never_underlined() {
    let mut a = app();
    a.push_entry(Entry::user("giải thích đi"));
    a.push_entry(Entry::Assistant("Mở đầu.\n## Phần hai\nNội dung.".into()));
    let terminal = frame(&mut a, 60, 24);
    let rows = screen(&terminal);

    let (x, y) = find(&rows, "Phần hai");
    let (_, fg, _, modifier) = cell_at(&terminal, x, y);
    assert_eq!(fg, CYAN.color(), "the heading takes the accent colour");
    assert!(
        modifier.contains(Modifier::BOLD),
        "and the weight: {modifier:?}"
    );
    assert!(
        !modifier.contains(Modifier::UNDERLINED),
        "with no rule under it: {modifier:?}"
    );

    assert_eq!(
        rows[y as usize - 1].trim(),
        "",
        "a row of air above: {rows:#?}"
    );
    assert_eq!(rows[y as usize + 1].trim(), "", "and below: {rows:#?}");
    insta::assert_snapshot!("heading_air", rows.join("\n"));
}

/// A heading's inline code is parsed, not printed: the page must never show
/// a backtick in a title.
#[test]
fn a_heading_parses_its_inline_markdown() {
    let mut a = app();
    a.push_entry(Entry::user("tra cứu đi"));
    a.push_entry(Entry::Assistant(
        "### Chi tiết trong `.aivora/events.sqlite`".into(),
    ));
    let terminal = frame(&mut a, 80, 24);
    let rows = screen(&terminal);
    let page = rows.join("\n");

    assert!(!page.contains('`'), "no backtick reaches the page: {page}");
    assert!(
        page.contains("Chi tiết trong .aivora/events.sqlite"),
        "the title reads whole: {page}"
    );

    let (x, y) = find(&rows, "events.sqlite");
    let (_, fg, _, modifier) = cell_at(&terminal, x, y);
    assert_eq!(fg, CYAN.color(), "the code keeps the accent colour");
    assert!(
        modifier.contains(Modifier::BOLD),
        "and the heading's weight: {modifier:?}"
    );
}

/// A GFM table: one frame, columns measured from the rendered text, cells
/// wrapping inside their own column, nothing painted behind them.
#[test]
fn a_gfm_table_keeps_its_frame_and_its_columns() {
    let mut a = app();
    a.push_entry(Entry::user("bảng đi"));
    a.push_entry(Entry::Assistant(
        "| Mục | Chi tiết |\n|---|---|\n| Sự kiện | `events.sqlite` giữ mọi envelope, truy vấn được bằng SQL thường |\n| Phiên | `sessions.db` nằm trong thư mục agent, có lease chống hai tiến trình |\n| Cấu hình | `aivora.toml` hoặc `config.toml` trong thư mục agent |".into(),
    ));
    let terminal = frame(&mut a, 60, 24);
    let rows = screen(&terminal);
    let page = rows.join("\n");

    // The frame, and no raw pipes anywhere.
    assert!(page.contains('┌'), "the frame opens: {page}");
    assert!(page.contains('┬'), "with its first joint: {page}");
    assert!(page.contains('┼'), "and the header rule: {page}");
    assert!(page.contains('└'), "and closes: {page}");
    assert!(page.contains('┴'), "{page}");
    assert!(page.contains('┘'), "{page}");
    assert!(!page.contains('|'), "no raw pipe: {page}");
    assert!(!page.contains('`'), "no raw backtick: {page}");
    assert!(!page.contains("**"), "no raw bold marker: {page}");

    // Every drawn row of the table agrees on where its verticals are, which
    // is what "aligned" means: a wrapped cell must not push its column.
    // The table is the run between its top and bottom rule; the composer
    // below draws rails of its own and must not be counted.
    let top = rows
        .iter()
        .position(|row| row.contains('┌'))
        .expect("the frame opens");
    let bottom = rows
        .iter()
        .rposition(|row| row.contains('└'))
        .expect("the frame closes");
    let table: Vec<(usize, &String)> = rows
        .iter()
        .enumerate()
        .skip(top)
        .take(bottom - top + 1)
        .collect();
    assert!(table.len() >= 7, "three cells wrapped: {page}");
    let rails: Vec<Vec<usize>> = table
        .iter()
        .map(|(_, row)| {
            row.char_indices()
                .filter(|(_, ch)| {
                    matches!(
                        ch,
                        '│' | '┌' | '┬' | '┐' | '├' | '┼' | '┤' | '└' | '┴' | '┘'
                    )
                })
                .map(|(index, _)| row[..index].chars().count())
                .collect()
        })
        .collect();
    assert!(
        rails.iter().all(|rail| *rail == rails[0]),
        "every row has its borders in the same columns: {rails:?}"
    );

    // Nothing is painted behind the table.
    for (y, _) in &table {
        let y = *y as u16;
        for x in 0..60u16 {
            let (_, _, bg, _) = cell_at(&terminal, x, y);
            assert_eq!(bg, Color::Reset, "no highlight at ({x}, {y}): {page}");
        }
    }

    // The header is bold, and the code inside a cell keeps its colour.
    let (x, y) = find(&rows, "Mục");
    let (_, _, _, modifier) = cell_at(&terminal, x, y);
    assert!(
        modifier.contains(Modifier::BOLD),
        "the header row is bold: {modifier:?}"
    );
    let (x, y) = find(&rows, "events.sqlite");
    let (_, fg, _, _) = cell_at(&terminal, x, y);
    assert_eq!(fg, CYAN.color(), "inline code keeps its colour in a cell");

    insta::assert_snapshot!("gfm_table", page);
}

/// The prompt marker carries the slash in command mode, so the drawn line
/// holds one slash and then the query — never the input's own slash again.
#[test]
fn the_command_prompt_does_not_repeat_its_slash() {
    let mut a = app();
    a.commands = vec![palette::Item::command(&commands::COMMANDS[0], Lang::En)];
    a.input = "/sk".into();
    a.refresh_palette();

    let rows = drawn(&mut a, 60, 12);
    // The composer's first text row, below its top border: the banner also
    // mentions "/skills", so the row cannot be found by its text.
    let (top, _) = composer_rules(&rows);
    let line = &rows[top + 1];
    assert!(line.contains("/ sk"), "one slash, then the query: {line:?}");
    assert!(
        !line.contains("/ /"),
        "the input's slash is not drawn a second time: {line:?}"
    );

    // Back to a prompt: the marker returns with the text gone.
    a.input.clear();
    a.refresh_palette();
    let page = drawn(&mut a, 60, 12).join("\n");
    assert!(
        page.contains('\u{276f}'),
        "the prompt marker comes back: {page}"
    );
}

/// A query nothing matches draws no popup, so Enter has to reach the
/// composer instead of being swallowed by a state nobody can see.
#[test]
fn enter_submits_a_command_that_matched_nothing() {
    let mut a = app();
    a.commands = vec![palette::Item::command(&commands::COMMANDS[0], Lang::En)];
    a.input = "/zzz".into();
    a.refresh_palette();
    assert!(a.palette.is_some(), "the state keeps filtering");

    assert!(a.palette_enter(), "Enter falls through to the composer");
    assert!(a.palette.is_none(), "and the popup is closed");
    assert_eq!(a.input, "/zzz", "the line goes out as it was typed");
}

// ---------------------------------------------------------------------
// The `/` popup under the pointer: a row is a row, whatever typed it.
// ---------------------------------------------------------------------

/// A surface with the whole registry in its popup, and the composer holding
/// `typed`, so the box on the last frame is the one a press is measured against.
fn with_palette(typed: &str) -> App {
    let mut a = app();
    a.commands = commands::COMMANDS
        .iter()
        .map(|command| palette::Item::command(command, Lang::En))
        .collect();
    a.input = typed.to_string();
    a.refresh_palette();
    a
}

/// The window the popup is showing, as `(entry, offset, rows)`: which entry of
/// the filtered list is highlighted, how many rows the window has scrolled past,
/// and how many rows it draws.
fn showing(a: &App) -> (usize, usize, usize) {
    let view = a.palette.as_ref().expect("the popup is still open").view();
    // The view counts within the window it draws; the entry is what the list is
    // holding, and what `Tab` would type.
    (view.offset + view.selected, view.offset, view.rows.len())
}

/// The entry a row's label names, as an index into the filtered list: the
/// highlight holds entries, while the box holds rows of a window that may be
/// scrolled past some of them.
fn entry_of(a: &App, label: &str) -> usize {
    a.palette
        .as_ref()
        .expect("the popup is still open")
        .matches()
        .iter()
        .position(|item| item.usage() == label)
        .expect("the row names an entry the list still holds")
}

/// A hand moving over the `/` popup chooses a row the way `Up`, `Down` and the
/// wheel do: the row under the pointer takes the highlight, so `Enter` answers
/// the row the reader is resting on.
///
/// The move is built as the terminal reports it and routed the way the loop
/// routes it, because a row of the box is over no hover target at all — the
/// highlight is the whole of what a move can change there.
#[test]
fn a_move_over_a_palette_row_highlights_that_row() {
    let mut a = with_palette("/");
    let rows = drawn(&mut a, 90, 24);
    let box_ = a
        .palette_link
        .expect("the popup was drawn on the last frame");

    // `/context` is the fifth entry of the registry, so a move that only ever
    // answered the first row would leave a different entry highlighted.
    let (column, row) = find(&rows, "/context");
    assert!(row > box_.y + 1, "not the row at the top of the list");
    let wanted = entry_of(&a, "/context");
    let (was, offset, visible) = showing(&a);
    assert_ne!(wanted, was, "not the row that was already highlighted");

    let ev = MouseEvent {
        kind: MouseEventKind::Moved,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    assert!(a.hover(ev.column, ev.row), "a new row is a frame to paint");
    assert_eq!(
        showing(&a),
        (wanted, offset, visible),
        "the entry the row draws, with the window left where it stood"
    );

    // The rule that opens the box is not a row, and the page above it is not
    // one either: a move onto either leaves the highlight where it was.
    assert!(!a.hover(box_.x + 2, box_.y), "the top rule is not a row");
    assert!(
        !a.hover(box_.x + 2, box_.y - 1),
        "the page above the box answers nothing"
    );
    assert_eq!(
        showing(&a).0,
        wanted,
        "the highlight stays where the pointer left it"
    );
}

/// A window scrolled by the wheel draws entries the list counts from further
/// down, so a move has to add the window's offset back: reading the row's place
/// in the box as its entry would highlight the first entry instead of the one
/// under the pointer.
#[test]
fn a_move_over_a_scrolled_palette_adds_the_window_offset_back() {
    let mut a = with_palette("/");
    let listed = a
        .palette
        .as_ref()
        .expect("the popup is open")
        .matches()
        .len();
    for _ in 0..listed {
        a.palette_wheel(false);
    }
    let (_, offset, visible) = showing(&a);
    assert!(offset > 0, "the wheel scrolled the window: {offset}");

    let rows = drawn(&mut a, 90, 24);
    let box_ = a
        .palette_link
        .expect("the popup was drawn on the last frame");
    // The top row of the box, whatever the wheel left there.
    let label = a
        .palette
        .as_ref()
        .expect("the popup is open")
        .view()
        .rows
        .first()
        .expect("the box draws at least one row")
        .name
        .to_string();
    let (column, row) = find(&rows, &label);
    assert_eq!(row, box_.y + 1, "the first row the box draws: {label:?}");
    let wanted = entry_of(&a, &label);
    assert_eq!(
        wanted, offset,
        "the top row is the entry the window starts at"
    );
    assert_ne!(wanted, showing(&a).0, "not the entry the wheel left");

    assert!(a.hover(column, row), "a new row is a frame to paint");
    assert_eq!(
        showing(&a),
        (wanted, offset, visible),
        "entry {wanted}, scrolled {offset}, rather than row zero of the list"
    );
    assert!(
        !a.hover(column, row),
        "the row the pointer rests on is the highlighted one now"
    );
}

/// A click on a row of the `/` popup takes that row and leaves the way `Enter`
/// does: the row the reader pointed at is the row that answers, and the command
/// it names is the one that runs.
///
/// The box lists the registry from the top, so the row clicked here is not the
/// first one: a press that answered `/help` because it was highlighted would be
/// a press on the wrong row.
#[test]
fn a_click_on_a_palette_row_runs_that_row_the_way_enter_does() {
    let mut a = with_palette("/");
    let rows = drawn(&mut a, 90, 24);
    let box_ = a
        .palette_link
        .expect("the popup was drawn on the last frame");
    assert!(box_.height >= 3, "a frame and a row: {box_:?}");
    assert_eq!(
        a.regions.hit(box_.x + 1, box_.y + 1),
        Some(Target::Completion),
        "the box is its own area, over the transcript it covers"
    );

    // The popup asks for a view; the answer comes back as an event, so the ask
    // itself is what says which command ran. `/help` would have left a line for
    // the binary instead, and the first row is the one already highlighted.
    let rx = watched(&mut a);
    let (column, row) = find(&rows, "/context");
    assert!(row > box_.y + 1, "not the row at the top of the list");
    a.press(column, row);
    a.release(column, row);

    assert!(
        matches!(rx.try_recv(), Ok(UiRequest::Context)),
        "the row's own command ran, not the row that was highlighted"
    );
    assert!(a.palette.is_none(), "the popup is spent");
    assert!(
        a.input.is_empty(),
        "the command left the composer for its dock"
    );
    assert!(
        a.pending_line.is_none(),
        "a view is the surface's own: nothing was sent for it"
    );
}

/// A row that takes an argument is a name to finish, and a click on it types the
/// name `Enter` would type: the composer keeps the row for the reader to add to.
#[test]
fn a_click_on_a_palette_row_types_what_enter_would_type() {
    let mut a = with_palette("/mo");
    let rows = drawn(&mut a, 90, 24);
    let (column, row) = find(&rows, "/model [id]");

    a.press(column, row);
    a.release(column, row);

    // `Enter` types the name and then trims the line, so the space `Tab` leaves
    // for an argument is not on it: this is the same line the key leaves.
    assert_eq!(a.input, "/model", "the name, ready for an argument");
    assert!(a.palette.is_none(), "the popup is spent");
    assert!(a.pending_line.is_none(), "nothing left the surface yet");
}

/// A press anywhere but a row of the list is nothing at all: not a selection over
/// the text the box covers, not a block folded behind it, not a link.
///
/// The box paints no tint of its own, so no cell of it is a hover target: a move
/// over a row is spent on the highlight instead, and the only row that leaves the
/// frame alone is the one already highlighted.
#[test]
fn a_click_outside_the_palette_changes_nothing() {
    let mut a = with_palette("/");
    a.push_entry(Entry::user("một câu hỏi"));
    let rows = drawn(&mut a, 90, 24);
    let box_ = a
        .palette_link
        .expect("the popup was drawn on the last frame");

    // The prompt above the box, and the rule that opens it: neither is a row.
    let (column, row) = find(&rows, "một câu hỏi");
    assert!(row < box_.y, "the prompt is above the popup");
    a.press(column, row);
    a.release(column, row);
    assert!(
        a.selection.is_none(),
        "a press on the page started no selection"
    );
    assert!(a.palette.is_some(), "the popup is still open");
    assert_eq!(a.input, "/", "and the composer is untouched");
    assert!(a.context.is_none() && a.models.is_none(), "no view opened");

    a.press(box_.x, box_.y);
    a.release(box_.x, box_.y);
    assert!(
        a.palette.is_some(),
        "the rule that opens the box is not a row"
    );
    assert_eq!(a.input, "/");

    assert_eq!(
        a.hover_target(box_.x + 2, box_.y + 1),
        None,
        "a row of the box answers a press, and a move, but no tint"
    );
    assert!(
        !a.hover(box_.x + 2, box_.y + 1),
        "the first row is the one already highlighted, so nothing repaints"
    );
    assert_eq!(showing(&a).0, 0, "and the highlight did not move");
}

/// The wheel over an open popup walks the list, scrolls the window once the list
/// is longer than the box, and stops at both ends.
///
/// The transcript behind the box does not move: while a command is being typed,
/// the list is what the reader is choosing between.
#[test]
fn the_wheel_walks_the_palette_and_stops_at_both_ends() {
    let mut a = with_palette("/");
    drawn(&mut a, 90, 24);
    let box_ = a
        .palette_link
        .expect("the popup was drawn on the last frame");
    let visible = box_.height as usize - 2;
    let listed = a.palette.as_ref().expect("open").matches().len();
    assert!(
        listed > visible,
        "the list is longer than the box: {listed} in {visible}"
    );

    // Down a notch, twice: the highlight walks and the window stays put while
    // the highlighted row is one the box draws.
    a.palette_wheel(false);
    a.palette_wheel(false);
    assert_eq!(showing(&a), (2, 0, visible));

    // Held down, it stops on the last entry, with the window scrolled as little
    // as it can be and still show it.
    for _ in 0..listed {
        a.palette_wheel(false);
    }
    assert_eq!(
        showing(&a),
        (listed - 1, listed - visible, visible),
        "the last entry, at the bottom of the window"
    );

    // And back up to the top, where it stops again.
    for _ in 0..listed {
        a.palette_wheel(true);
    }
    assert_eq!(
        showing(&a),
        (0, 0, visible),
        "the first entry, the window at the top"
    );
    assert_eq!(a.top, 0, "the transcript behind the box never moved");
}

// ---------------------------------------------------------------------
// The pin over the top of the page, and the line at the bottom of it.
// ---------------------------------------------------------------------

/// Two turns with long answers: a page with something to scroll, and two
/// sections to name.
fn scrolled_app() -> App {
    let mut a = app();
    a.push_entry(Entry::user("câu hỏi đầu tiên"));
    for line in 0..20 {
        a.push_entry(Entry::Assistant(format!("dòng {line}")));
    }
    a.push_entry(Entry::user("câu hỏi thứ hai"));
    for line in 0..20 {
        a.push_entry(Entry::Assistant(format!("dòng {line}")));
    }
    a.follow = false;
    a
}

/// Scrolled up, the prompt that opens the section stays on the first row of
/// the page; at the tail there is no pin, because nothing has scrolled away
/// and the prompt is the message being answered.
#[test]
fn the_prompt_pins_only_while_the_reader_is_scrolled_up() {
    let mut a = scrolled_app();
    // At the tail of a page that does overflow: the first prompt is far
    // above the top edge and its section is still what the reader is
    // reading, so the only thing that keeps the pin away is being at the
    // tail.
    a.scroll_to_end();
    assert!(a.follow, "this is the tail");
    let rows = drawn(&mut a, 80, 30);
    assert!(a.sticky.is_none(), "the tail pins nothing: {rows:?}");

    let (index, row) = a.prompt_rows[1];
    a.follow = false;
    a.top = row + 8;
    let rows = drawn(&mut a, 80, 30);
    assert!(
        rows[0].starts_with("> câu hỏi thứ hai"),
        "the pin names the section under the top edge: {rows:?}"
    );
    assert_eq!(a.sticky.map(|(at, _)| at), Some(index));
}

/// Crossing into the next section swaps the pin: the reader is reading a
/// different question now.
#[test]
fn the_pin_follows_the_section_under_the_top_edge() {
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    let first = a.prompt_rows[0].1;
    let second = a.prompt_rows[1].1;

    a.follow = false;
    a.top = first + 6;
    let rows = drawn(&mut a, 80, 30);
    assert!(rows[0].contains("câu hỏi đầu tiên"), "{rows:?}");

    a.top = second + 6;
    let rows = drawn(&mut a, 80, 30);
    assert!(rows[0].contains("câu hỏi thứ hai"), "{rows:?}");
    assert!(!rows[0].contains("câu hỏi đầu tiên"), "{rows:?}");
}

/// The next section's prompt pushes the pin up and out row by row, and the
/// last row to go is its rule.
#[test]
fn the_next_prompt_pushes_the_pin_out_of_the_way() {
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    let first = a.prompt_rows[0].0;
    let row = a.prompt_rows[1].1;

    // One row above the next prompt, the pin of the section being read has
    // one row left — its rule — and the next prompt is already speaking on
    // the row below it.
    a.follow = false;
    a.top = row - 1;
    let rows = drawn(&mut a, 80, 30);
    assert_eq!(
        a.sticky.map(|(at, rect)| (at, rect.height)),
        Some((first, 1)),
        "{rows:?}"
    );
    assert!(rows[0].starts_with('─'), "{rows:?}");
    assert!(rows[1].starts_with("> câu hỏi thứ hai"), "{rows:?}");

    // On its own row the prompt says what it says: the pin has nothing left
    // to stand in for and is gone.
    a.top = row;
    let rows = drawn(&mut a, 80, 30);
    assert!(a.sticky.is_none(), "{rows:?}");
    assert!(rows[0].starts_with("> câu hỏi thứ hai"), "{rows:?}");
}

/// A page too short to spare the rows keeps all of them for the transcript:
/// thirteen rows of answer beat two rows of context over them.
#[test]
fn a_short_page_never_pins() {
    let mut a = scrolled_app();
    drawn(&mut a, 80, 24);
    let second = a.prompt_rows[1].1;
    a.follow = false;
    a.top = second + 4;

    let rows = drawn(&mut a, 80, 18);
    assert!(a.viewport < usize::from(sticky::MIN_HEIGHT), "{rows:?}");
    assert!(a.sticky.is_none(), "{rows:?}");
}

/// `enable_sticky_prompt = false` leaves the page alone.
#[test]
fn the_config_flag_turns_the_pin_off() {
    let mut a = scrolled_app();
    a.options.sticky_prompt = false;
    drawn(&mut a, 80, 30);
    let second = a.prompt_rows[1].1;
    a.follow = false;
    a.top = second + 8;

    let rows = drawn(&mut a, 80, 30);
    assert!(a.sticky.is_none(), "{rows:?}");
    assert!(!rows[0].contains("câu hỏi thứ hai"), "{rows:?}");
}

/// A long prompt is one row that says it was cut, and the rule under it
/// closes the pin off from the answer the reader came back for.
#[test]
fn a_long_prompt_is_one_row_and_says_it_was_cut() {
    let mut a = app();
    a.push_entry(Entry::user(
        "đọc dự án và đảm nhận phần TUI của bạn, giữ nguyên tông màu xanh biển của Kaiyo Shark",
    ));
    for line in 0..40 {
        a.push_entry(Entry::Assistant(format!("dòng {line}")));
    }
    a.follow = false;
    drawn(&mut a, 60, 30);
    a.top = 30;

    let rows = drawn(&mut a, 60, 30);
    assert!(rows[0].starts_with("> đọc dự án"), "{rows:?}");
    // The page gave a column to the scrollbar, so the pin stops short of it
    // and the cut is marked inside that width.
    assert!(rows[0].contains('…'), "the cut is announced: {rows:?}");
    assert!(
        !rows[0].contains("Kaiyo Shark"),
        "the pin is one row, not the whole message: {rows:?}"
    );
    assert!(
        rows[0].ends_with('│'),
        "the scrollbar keeps its column: {rows:?}"
    );
    assert!(
        !rows[0].contains('\u{fffd}'),
        "no character was torn in half: {rows:?}"
    );
    assert!(
        rows[1].starts_with('─'),
        "the pin closes on its own rule: {:?}",
        rows[1]
    );
}

/// A click on the pin scrolls back to the question it names, and lands the
/// question under the pin rather than behind it.
#[test]
fn a_click_on_the_pin_scrolls_back_to_its_prompt() {
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    let (index, row) = a.prompt_rows[1];
    a.follow = false;
    a.top = row + 8;
    drawn(&mut a, 80, 30);
    let (at, rect) = a.sticky.expect("the pin is on screen");
    assert_eq!(at, index);

    assert!(a.click_link(2, rect.y), "the pin takes the click");
    assert_eq!(a.top, row, "the scroll lands on the prompt itself");
    assert!(!a.follow, "the page stays where it was put");

    // At its own first row the prompt is whole, so nothing is drawn over
    // it: the pin exists to stand in, not to hide.
    let rows = drawn(&mut a, 80, 30);
    assert!(a.sticky.is_none(), "{rows:?}");
    assert!(rows[0].starts_with("> câu hỏi thứ hai"), "{rows:?}");
}

/// A steering message keeps the shape of a prompt and changes only its
/// marker, so a reader can see where the conversation turned without
/// mistaking a correction for a new question.
#[test]
fn a_steered_message_is_marked_as_one() {
    let mut a = app();
    a.push_entry(Entry::user("quét dự án"));
    a.push_entry(Entry::steer("và cả tests nữa"));
    let page = text(&a, 40);
    assert!(page[0].starts_with("> quét dự án"), "{page:?}");
    assert!(
        page.iter()
            .any(|line| line.starts_with("↳ và cả tests nữa")),
        "{page:?}"
    );
}

/// The footer leads with the sessions link and the working directory, and
/// closes with the context gauge measured against the profile's window.
#[test]
fn the_footer_leads_with_sessions_and_measures_the_window() {
    let mut a = app();
    a.header.cwd = r"D:\Kaiyo\Project\aivora-code".into();
    a.header.branch = "aivora-tui".into();
    a.options.context_limit = 131_072;
    a.last_usage = Some((23_000, 0));

    let rows = drawn(&mut a, 120, 24);
    let footer = rows.last().expect("a footer").clone();
    assert!(footer.starts_with("← sessions"), "{footer:?}");
    assert!(footer.contains("aivora-code"), "{footer:?}");
    assert!(footer.contains("branch aivora-tui"), "{footer:?}");
    assert!(footer.contains("ctx"), "{footer:?}");
    assert!(footer.contains("23k/131k"), "{footer:?}");
    // The session id and the token total are gone: the gauge is the number
    // that says how much room is left, and it sits where they used to.
    assert!(!footer.contains("tokens"), "{footer:?}");
}

/// No window named means no gauge: a bar over a guessed limit would read
/// like a measurement.
#[test]
fn an_unknown_window_paints_no_gauge() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    let rows = drawn(&mut a, 100, 24);
    let footer = rows.last().expect("a footer").clone();
    assert!(!footer.contains("ctx"), "no window, no bar: {footer:?}");
    assert!(footer.contains("aivora-code"), "{footer:?}");
}

/// The composer's top edge says which model answers and how the gate is
/// set, so the footer below it can be spent on where you are.
#[test]
fn the_composer_names_the_model_and_the_mode() {
    let mut a = app();
    a.header.model = "agnes-3.0-flash".into();
    a.header.mode = "ask".into();
    let rows = drawn(&mut a, 80, 24);
    let (top, _) = composer_rules(&rows);
    assert!(rows[top].contains("agnes-3.0-flash"), "{:?}", rows[top]);
    assert!(rows[top].contains("ask"), "{:?}", rows[top]);
    // Nothing to eat any more: the rule runs to its end and no corner is
    // drawn, so the title cannot take one.
    assert!(
        rows[top].trim_end().ends_with("ask") || rows[top].contains('─'),
        "the title sits on a rule: {:?}",
        rows[top]
    );
}

// ---------------------------------------------------------------------
// The Sessions page: an overlay, so the turn underneath keeps running.
// ---------------------------------------------------------------------

/// `/sessions` opens the page, `Esc` closes it, and the conversation is
/// exactly where it was: the page is a view, not another session.
#[test]
fn the_sessions_page_opens_and_closes_over_the_conversation() {
    let mut a = app();
    a.push_entry(Entry::user("quét dự án"));
    a.push_entry(Entry::Assistant("xong".into()));
    a.input = "/sessions".into();
    a.open_page();
    assert!(a.page.is_some(), "the page is up");
    assert_eq!(a.entries.len(), 2, "and the conversation is untouched");

    a.page_key(ratatui::crossterm::event::KeyEvent::from(
        ratatui::crossterm::event::KeyCode::Esc,
    ));
    assert!(a.page.is_none(), "Esc closes it");
    assert_eq!(a.entries.len(), 2);
}

/// A turn that runs while the page is open keeps writing into the
/// transcript, so closing the page shows everything it did.
#[test]
fn a_turn_keeps_arriving_while_the_page_is_open() {
    let mut a = app();
    a.push_entry(Entry::user("quét dự án"));
    a.open_page();
    a.push_streamed(OpenBlock::Assistant, "đang quét");
    a.push_entry(Entry::Note("dòng sinh ra trong lúc trang mở".into()));
    a.close_page();

    let page = text(&a, 60);
    assert!(
        page.iter().any(|line| line.contains("đang quét")),
        "{page:?}"
    );
    assert!(
        page.iter()
            .any(|line| line.contains("dòng sinh ra trong lúc trang mở")),
        "{page:?}"
    );
}

/// The page takes the keys while it is open: a typed letter is a search,
/// not a prompt, and the composer does not see it.
#[test]
fn the_page_takes_the_keys_it_is_open_for() {
    let mut a = app();
    a.open_page();
    a.page_key(ratatui::crossterm::event::KeyEvent::from(
        ratatui::crossterm::event::KeyCode::Char('/'),
    ));
    a.page_key(ratatui::crossterm::event::KeyEvent::from(
        ratatui::crossterm::event::KeyCode::Char('a'),
    ));
    let page = a.page.as_ref().expect("the page is open");
    assert!(page.searching(), "the slash started a search");
    assert_eq!(page.query(), "a");
    assert!(a.input.is_empty(), "the composer never saw the letters");
}

/// Opening the row the reader came from closes the page instead of asking
/// the binary for a session it is already in.
#[test]
fn opening_the_current_session_closes_the_page() {
    let mut a = app();
    a.header.session = "s1".into();
    let mut page = sessions::Page::new(
        vec![sessions::Row {
            id: "s1".into(),
            title: "quét dự án".into(),
            cwd: "/d/Kaiyo/Project/aivora-code".into(),
            ..sessions::Row::default()
        }],
        "s1",
    );
    sessions::Page::clamp_to(&mut page, 10);
    a.page = Some(page);
    a.open_selected();
    assert!(a.page.is_none(), "the page got out of the way");
}

// ---------------------------------------------------------------------
// §4.1: the page answers the mouse, and never the turn behind it.
// ---------------------------------------------------------------------

/// Two folders, one session each, with the first session selected.
fn page_of_two_folders() -> App {
    let mut a = app();
    a.header.session = "s1".into();
    a.page = Some(sessions::Page::new(
        vec![
            sessions::Row {
                id: "s1".into(),
                title: "quét dự án".into(),
                cwd: "/d/Kaiyo/Project/aivora-code".into(),
                updated: 20,
                ..sessions::Row::default()
            },
            sessions::Row {
                id: "s2".into(),
                title: "thử router".into(),
                cwd: "/d/Kaiyo/Project/aivora-router".into(),
                updated: 10,
                ..sessions::Row::default()
            },
        ],
        "s1",
    ));
    a
}

/// A click on a folder row filters the middle column to it, and `All`
/// brings the list back.
#[test]
fn a_click_on_a_folder_filters_the_list() {
    let mut a = page_of_two_folders();
    drawn(&mut a, 120, 30);
    assert_eq!(a.page_folders.len(), 3, "All and two folders are clickable");

    let (row, at) = a.page_folders[1];
    let folder_x = a.page_folders_area.x + 1;
    assert!(
        a.page_click(folder_x, row),
        "the folder row takes the click"
    );
    let page = a.page.as_ref().expect("the page is open");
    assert_eq!(at, 1, "the second row is the first folder");
    assert_eq!(page.visible().len(), 1, "only its sessions are listed");
    assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("s1"));

    let (row, _) = a.page_folders[0];
    assert!(a.page_click(folder_x, row), "All takes it back");
    assert_eq!(
        a.page.as_ref().expect("open").visible().len(),
        2,
        "everything is listed again"
    );
}

/// A click picks a session; a second click on the one already selected goes
/// in. The current session's own row just closes the page.
#[test]
fn a_second_click_on_the_selected_session_opens_it() {
    let mut a = page_of_two_folders();
    drawn(&mut a, 120, 30);
    let (row, at) = a.page_rows[1];
    let list_x = a.page_list.x + 1;
    assert_eq!(at, 1);

    assert!(a.page_click(list_x, row), "the first click only selects");
    assert_eq!(
        a.page
            .as_ref()
            .expect("open")
            .selected_row()
            .map(|row| row.id.as_str()),
        Some("s2")
    );
    assert!(a.page_click(list_x, row), "the second click opens s2");

    // s2 is not the session this process drives, so the page stays up and
    // the open is a question for the binary. The current session's own row
    // is the one that closes it.
    let mut a = page_of_two_folders();
    drawn(&mut a, 120, 30);
    let (row, _) = a.page_rows[0];
    let list_x = a.page_list.x + 1;
    a.page_click(list_x, row);
    a.page_click(list_x, row);
    assert!(
        a.page.is_none(),
        "clicking the current session closes the page"
    );
}

/// The wheel scrolls the preview when it is over the preview, and moves the
/// list when it is over the list.
#[test]
fn the_wheel_scrolls_what_is_under_it() {
    let mut a = page_of_two_folders();
    drawn(&mut a, 120, 30);
    let preview = a.page_preview;
    assert!(preview.width > 0, "the preview column is on screen");

    a.page
        .as_mut()
        .expect("open")
        .set_preview(sessions::Preview {
            id: "s1".into(),
            facts: Vec::new(),
            lines: (0..40)
                .map(|line| sessions::PreviewLine {
                    kind: sessions::Kind::Agent,
                    text: format!("dòng {line}"),
                })
                .collect(),
        });
    let x = preview.x + 2;
    let y = preview.y + 1;
    a.page_wheel(x, y, 3);
    assert_eq!(
        a.page.as_ref().expect("open").preview_top(),
        3,
        "the preview scrolled"
    );
    assert_eq!(
        a.page.as_ref().expect("open").selected(),
        0,
        "and the list did not move"
    );

    a.page_wheel(0, 3, 1);
    assert_eq!(
        a.page.as_ref().expect("open").selected(),
        1,
        "over the list the wheel moves the selection"
    );
}

// ---------------------------------------------------------------------
// §4.3: the preview answers the mouse, and folds its steps.
// ---------------------------------------------------------------------

/// A page with a conversation whose three tool steps fold into one row.
fn page_with_steps() -> App {
    let mut a = page_of_two_folders();
    a.page
        .as_mut()
        .expect("the page is open")
        .set_preview(sessions::Preview {
            id: "s1".into(),
            facts: vec![("Id".into(), "s1".into())],
            lines: vec![
                sessions::PreviewLine {
                    kind: sessions::Kind::User,
                    text: "quét dự án".into(),
                },
                sessions::PreviewLine {
                    kind: sessions::Kind::Tool,
                    text: "read_file src/main.rs".into(),
                },
                sessions::PreviewLine {
                    kind: sessions::Kind::Tool,
                    text: "shell cargo test".into(),
                },
                sessions::PreviewLine {
                    kind: sessions::Kind::Tool,
                    text: "shell cargo clippy".into(),
                },
                sessions::PreviewLine {
                    kind: sessions::Kind::Agent,
                    text: "xong".into(),
                },
            ],
        });
    a
}

/// A click on a folded run of steps in the preview opens it, and a second
/// click folds it again.
#[test]
fn a_click_on_the_folded_steps_opens_and_folds_them() {
    let mut a = page_with_steps();
    drawn(&mut a, 120, 30);
    let text = a.page_preview_text;
    assert!(text.width > 0, "the conversation is on screen");

    // The summary row is the second drawn row of the conversation.
    let row = text.y + 1;
    let x = text.x + 1;
    assert!(a.page_click(x, row), "the summary row takes the click");
    assert_eq!(
        a.page.as_ref().expect("open").preview_rows().len(),
        6,
        "the three steps are drawn now"
    );
    assert!(a.page_click(x, row), "and the click folds them again");
    assert_eq!(a.page.as_ref().expect("open").preview_rows().len(), 3);
}

/// A drag over the conversation copies what it covered, and says so; a drag
/// over a column that is not the conversation selects nothing.
#[test]
fn a_drag_over_the_conversation_copies_it() {
    let mut a = page_with_steps();
    drawn(&mut a, 120, 30);
    let text = a.page_preview_text;
    let x = text.x + 2;
    let y = text.y;

    a.press(x, y);
    a.drag_to(x + 10, y + 1);
    a.release(x + 10, y + 1);
    let notice = a
        .page
        .as_ref()
        .expect("open")
        .notice()
        .unwrap_or_default()
        .to_string();
    assert!(
        notice.starts_with("copied") || notice.contains("clipboard"),
        "a drag ends in a copy or says why not: {notice:?}"
    );

    // The list column is not text: a drag there selects nothing.
    let mut a = page_with_steps();
    drawn(&mut a, 120, 30);
    let list = a.page_list;
    a.press(list.x + 1, list.y);
    a.drag_to(list.x + 20, list.y + 1);
    a.release(list.x + 20, list.y + 1);
    assert!(
        a.page.as_ref().expect("open").notice().is_none(),
        "nothing was selected outside the conversation"
    );
}

/// What a drag copies is what the frame draws, folded rows included.
#[test]
fn the_copied_text_matches_the_rows_the_frame_draws() {
    let mut a = page_with_steps();
    drawn(&mut a, 120, 30);
    let rows = a.page_preview_lines();
    assert_eq!(rows[0], "> quét dự án");
    assert_eq!(rows[1], "▸ Ran 3 steps");
    assert_eq!(rows[2], "xong", "the answer is not indented");
}

// ---------------------------------------------------------------------
// §4.4: the conversation comes back, and an unread mark is the reader's.
// ---------------------------------------------------------------------

/// A session switched to shows its stored conversation, in the shapes it
/// was written in: a prompt, a step with the answer it got, the reply.
#[test]
fn a_switch_replays_the_stored_conversation() {
    let mut a = app();
    a.entries.push(Entry::Assistant("của phiên cũ".into()));
    a.replay(vec![
        sessions::PreviewLine {
            kind: sessions::Kind::User,
            text: "quét dự án".into(),
        },
        sessions::PreviewLine {
            kind: sessions::Kind::Tool,
            text: "read_file".into(),
        },
        sessions::PreviewLine {
            kind: sessions::Kind::ToolResult,
            text: "42 dòng".into(),
        },
        sessions::PreviewLine {
            kind: sessions::Kind::Agent,
            text: "xong".into(),
        },
    ]);

    let lines = text(&a, 60);
    assert!(
        lines.iter().any(|line| line.contains("quét dự án")),
        "{lines:?}"
    );
    assert!(lines.iter().any(|line| line.contains("xong")), "{lines:?}");
    assert!(
        !lines.iter().any(|line| line.contains("của phiên cũ")),
        "the old conversation is gone: {lines:?}"
    );
    // The step and its answer came back as one tool block, which is what
    // they were.
    assert!(
        matches!(&a.entries[1], Entry::Tool { name, result: Some(result), .. }
        if name == "read_file" && result.text == "42 dòng")
    );
}

/// Closing the page is not opening a session: the unread mark the store
/// keeps is the reader's, and only opening a session clears it.
#[test]
fn closing_the_page_does_not_mark_the_session_read() {
    let mut a = page_of_two_folders();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);

    a.close_page();

    assert!(
        rx.try_recv().is_err(),
        "closing asked the store for nothing: the mark is the reader's"
    );
}

/// The breakdown the panel draws in these tests: a 131072 window, the
/// default 16384 reserve, and 57k spent.
fn breakdown() -> ContextBreakdown {
    ContextBreakdown {
        window: Some(131_072),
        system_prompt: 9_000,
        tool_definitions: 12_000,
        skills: 2_000,
        conversation: 34_000,
        reserve: 16_384,
        measured: Some(57_400),
    }
}

/// The gauge is a link, and only its own columns are: a click there asks for
/// `/context` the way typing it does, and a click on the path beside it asks
/// for nothing.
#[test]
fn a_click_on_the_gauge_asks_for_the_panel() {
    let mut a = app();
    a.options.context_limit = 131_072;
    a.last_usage = Some((40_000, 17_000));
    let rows = drawn(&mut a, 100, 30);
    let rect = a.ctx_link.expect("the gauge was painted, so it is a link");
    assert!(
        rect.width > 0 && rect.right() <= 100,
        "the gauge is on the row: {rect:?}"
    );
    assert!(
        rows[rect.y as usize].contains("ctx"),
        "the row it points at is the gauge's: {:?}",
        rows[rect.y as usize]
    );

    a.press(rect.x, rect.y);
    a.release(rect.x, rect.y);
    assert_eq!(
        a.pending_line.as_deref(),
        Some("/context"),
        "the gauge leaves the surface the way a typed line does"
    );

    // The path on the left of the row is not part of the link.
    let mut b = app();
    b.options.context_limit = 131_072;
    b.last_usage = Some((40_000, 17_000));
    drawn(&mut b, 100, 30);
    b.press(1, b.ctx_link.expect("gauge").y);
    b.release(1, b.ctx_link.expect("gauge").y);
    assert_eq!(b.pending_line, None);
}

/// A window nobody knows paints no gauge, so there is nothing to click: a
/// link over an invented limit would open a panel of guesses.
#[test]
fn an_unknown_window_arms_no_gauge_link() {
    let mut a = app();
    a.options.context_limit = 0;
    a.last_usage = Some((40_000, 17_000));
    drawn(&mut a, 100, 30);
    assert!(a.ctx_link.is_none());
}

// ---------------------------------------------------------------------
// The "Select Model" panel: the composer's `/model`, and a way in from the
// model's own name on the border.
// ---------------------------------------------------------------------

/// A model as the binary sends it.
fn model(
    id: &str,
    name: &str,
    context: Option<u64>,
    thinking: model_panel::Thinking,
) -> model_panel::Model {
    model_panel::Model {
        id: id.to_string(),
        model: name.to_string(),
        base_url: "https://api.example.com/v1".to_string(),
        api_key_env: "EXAMPLE_API_KEY".to_string(),
        context,
        output: None,
        thinking,
    }
}

/// `/model` with nothing after it is a panel, not a line for the binary: it
/// docks where the composer was, and `Esc` gives the composer back.
#[test]
fn the_model_panel_opens_from_the_composer_and_esc_closes_it() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.input = "/model".into();

    assert!(a.composer_command("/model"), "the composer takes it");
    assert!(a.models.is_some(), "the panel is open");
    assert!(a.input.is_empty(), "and the composer let go of the line");
    assert!(
        matches!(rx.try_recv(), Ok(UiRequest::Models)),
        "the list was asked for: the surface reads no config"
    );

    let rows = drawn(&mut a, 80, 24);
    let joined = rows.join("\n");
    assert!(joined.contains(model_panel::title(Lang::En)), "{joined}");
    // The dock stands where the composer would have: one slot, one thing.
    assert!(!rows.iter().any(|row| row.contains("❯")), "{joined}");

    // Every key is the panel's while it is up, `Esc` included.
    assert!(a.panel_key(KeyCode::Esc, false));
    assert!(a.models.is_none(), "Esc closes it");
    let rows = drawn(&mut a, 80, 24);
    let joined = rows.join("\n");
    assert!(!joined.contains(model_panel::title(Lang::En)), "{joined}");
    // The composer is back in its own slot, rule and all.
    let (top, bottom) = composer_rules(&rows);
    assert!(top < bottom, "the composer came back");

    // `/model <id>` is still a change the binary makes: the panel never
    // opens for it.
    let mut b = app();
    assert!(!b.composer_command("/model opus"));
    assert!(b.models.is_none());
}

/// A dock too small to hold its own frame draws what fits and nothing else:
/// a narrow or short terminal is a smaller page, not a panic.
#[test]
fn the_model_panel_survives_a_narrow_terminal() {
    let mut a = app();
    a.open_models();
    a.take_models(
        vec![model(
            "opus",
            "claude-opus-4",
            Some(200_000),
            model_panel::Thinking::High,
        )],
        "opus",
    );
    for (width, height) in [(80u16, 24u16), (40, 12), (20, 10), (12, 6), (8, 4), (4, 3)] {
        let rows = drawn(&mut a, width, height);
        assert_eq!(rows.len(), height as usize);
        // Nothing was drawn into a column the terminal does not have.
        assert!(
            rows.iter().all(|row| row.chars().count() <= width as usize),
            "{width}x{height}: {rows:?}"
        );
    }
}

/// The model's name on the border is a link: the pointer tints it, the
/// columns beside it on the same row are not, and a click opens the panel.
#[test]
fn a_click_on_the_model_name_opens_the_panel() {
    let mut a = app();
    a.header.model = "agnes-3.0-flash".into();
    a.header.thinking = "medium".into();
    a.header.mode = "ask".into();
    let rows = drawn(&mut a, 100, 30);
    let rect = a.model_link.expect("the name was painted, so it is a link");
    assert!(rect.width > 0 && rect.right() <= 100, "{rect:?}");
    // The cells it names are the name's own, and the effort follows them.
    let row: Vec<char> = rows[rect.y as usize].chars().collect();
    let shown: String = row[rect.x as usize..(rect.x + rect.width) as usize]
        .iter()
        .collect();
    assert_eq!(shown, "agnes-3.0-flash");
    assert!(
        rows[rect.y as usize].contains("[medium]"),
        "the effort rides beside it: {:?}",
        rows[rect.y as usize]
    );

    assert_eq!(a.hover_target(rect.x, rect.y), Some(Hover::ModelTitle));
    // The three things on this row are three targets, because three presses
    // there mean three different things: the name opens the panel, the
    // bracket walks the effort, the mode turns the gate.
    let row = &rows[rect.y as usize];
    let column = |needle: &str| row[..row.find(needle).expect(needle)].chars().count() as u16;
    assert_eq!(
        a.hover_target(column("[medium]"), rect.y),
        Some(Hover::ThinkingTitle)
    );
    assert_eq!(
        a.hover_target(column("ask"), rect.y),
        Some(Hover::ModeTitle)
    );

    // Under the pointer the name takes the tint every link takes, and it
    // keeps it only while the pointer is there.
    let (_, fg, bg, _) = cell_at(&frame(&mut a, 100, 30), rect.x, rect.y);
    assert_eq!((fg, bg), (Color::Rgb(226, 244, 255), Color::Reset));
    a.hovered = Some(Hover::ModelTitle);
    let (symbol, fg, bg, _) = cell_at(&frame(&mut a, 100, 30), rect.x, rect.y);
    assert_eq!(symbol, "a", "the first letter of the name");
    assert_eq!(bg, Color::Rgb(38, 47, 58));
    assert_eq!(fg, Color::Rgb(56, 214, 238), "the name keeps the accent");

    // Nothing behind the panel is hoverable, and the name can only be
    // clicked while the composer is the thing in that slot.
    a.hovered = None;
    a.press(rect.x, rect.y);
    a.release(rect.x, rect.y);
    assert!(a.models.is_some(), "the name is a way in");
}

/// The list the binary answers with is what the panel draws, and the row the
/// session is running is what the title over the composer says.
#[test]
fn the_answer_fills_the_list_and_names_the_running_model() {
    let mut a = app();
    a.open_models();
    a.take_models(
        vec![
            model(
                "opus",
                "claude-opus-4",
                Some(200_000),
                model_panel::Thinking::High,
            ),
            model("gpt", "gpt-5", None, model_panel::Thinking::Off),
        ],
        "gpt",
    );
    let view = a.models.as_ref().expect("still open").view();
    assert_eq!(view.rows.len(), 2);
    assert!(view.rows[1].current, "the running profile is marked");
    // A profile that sends no effort puts no bracket on the border.
    assert_eq!(a.header.thinking, "");

    let rows = drawn(&mut a, 80, 24).join("\n");
    assert!(rows.contains("claude-opus-4"), "{rows}");
    assert!(
        rows.contains("in 200k") && rows.contains("out —"),
        "both counts are drawn, and the dash for the one the profile states not at all: {rows}"
    );
    assert!(rows.contains("[high]"), "and the effort: {rows}");

    // The row the binary moves to is the row both surfaces agree on.
    a.take_models(
        vec![model(
            "opus",
            "claude-opus-4",
            None,
            model_panel::Thinking::High,
        )],
        "opus",
    );
    assert_eq!(a.header.thinking, "high");
    // The model's own name is the binary's to send, not the list's: a run
    // may name a model its profile does not, and `UiEvent::Model` is what
    // moves it.
    a.header.model = "flag-model".into();
    a.take_models(
        vec![model(
            "opus",
            "claude-opus-4",
            None,
            model_panel::Thinking::Low,
        )],
        "opus",
    );
    assert_eq!(a.header.model, "flag-model");
    assert_eq!(a.header.thinking, "low", "the effort still follows");

    // What the binary says back is the panel's note, where the reader asked.
    if let Some(panel) = a.models.as_mut() {
        panel.set_note(Some("đã lưu vào aivora.toml".into()));
    }
    let rows = drawn(&mut a, 80, 24).join("\n");
    assert!(rows.contains("đã lưu vào aivora.toml"), "{rows}");
}

/// The panel says where the window went: the title's share, the mark the
/// reserve puts on the bar, the six parts and the key that closes it.
#[test]
fn the_panel_draws_the_title_the_mark_and_the_six_parts() {
    let mut a = app();
    a.context = Some(breakdown());
    let joined = drawn(&mut a, 100, 30).join(
        "
",
    );
    for expected in [
        "Context  43% (57k of 131k tokens)",
        "auto-compact at 87%",
        "System prompt",
        "Tool definitions",
        "Skills",
        "Conversation",
        "Free space",
        "Compaction buffer",
        "Esc close",
    ] {
        assert!(
            joined.contains(expected),
            "panel is missing {expected:?}:
{joined}"
        );
    }
    // The bar is drawn, and the panel sits in the middle of the page
    // rather than filling it: the footer is still the last row.
    assert!(joined.contains('█'), "the bar has cells");
}

/// With no window there is no share, no bar and no mark — and the panel
/// still names what the conversation holds, which is what it can know.
#[test]
fn an_unknown_window_panels_without_a_bar() {
    let mut a = app();
    a.context = Some(ContextBreakdown {
        window: None,
        ..breakdown()
    });
    let joined = drawn(&mut a, 100, 30).join(
        "
",
    );
    assert!(joined.contains("window unknown"), "{joined}");
    assert!(!joined.contains("auto-compact"), "{joined}");
    assert!(joined.contains("(9k tokens)"), "{joined}");
}

/// The panel owns the keyboard while it is up, and gives it back when it
/// closes: the keys it does not name do nothing, and claim nothing.
#[test]
fn the_panel_closes_on_esc_and_claims_no_key_before_it_opens() {
    let mut a = app();
    assert!(
        !a.panel_key(KeyCode::Esc, false),
        "no panel, no claim on the key"
    );

    a.context = Some(breakdown());
    assert!(a.panel_key(KeyCode::Char('x'), false));
    assert!(a.context.is_some(), "a stray key leaves the panel up");

    assert!(a.panel_key(KeyCode::Esc, false));
    assert!(a.context.is_none(), "Esc closes it");
    assert!(!a.panel_key(KeyCode::Esc, false));
}

/// The panel owns the row above the footer, across the whole width, and the
/// composer gives that row up while it is there.
#[test]
fn the_panel_docks_across_the_row_above_the_footer() {
    let mut a = app();
    a.context = Some(breakdown());
    a.input = "half a question".into();
    let rows = drawn(&mut a, 100, 30);
    let bar = rows
        .iter()
        .find(|row| row.contains('█'))
        .expect("the bar is on the frame");
    assert_eq!(
        bar.chars().count(),
        100,
        "the dock is the full width: {bar:?}"
    );
    // Inside the frame and its one column of air, the bar is the whole row:
    // the frame is a plain box on all four sides, and the panel fills what it
    // is given rather than stopping at its last word.
    let cells: Vec<char> = bar.chars().collect();
    assert_eq!(cells[0], '│', "the left wall: {bar:?}");
    assert_eq!(cells[99], '│', "the right wall: {bar:?}");
    assert_eq!(cells[1], ' ', "and one column of padding: {bar:?}");
    assert_eq!(cells[98], ' ', "on both sides: {bar:?}");
    assert!(
        cells[2..98].iter().all(|cell| "█░▒".contains(*cell)),
        "the bar's row holds the bar and nothing else: {bar:?}"
    );
    assert_eq!(cells[2], '█', "the bar starts where the padding ends");
    // The composer stood down: its marker and its rules are gone.
    let joined = rows.join(
        "
",
    );
    assert!(
        !joined.contains("❯"),
        "the composer gave the row up:
{joined}"
    );
    assert!(
        joined.contains("Context  43% (57k of 131k tokens)"),
        "{joined}"
    );
    // The page under it is still there: the banner's title is above the dock,
    // not covered by it.
    assert!(rows.iter().take(3).any(|row| row.contains("AIVORA CODE")));
}

/// The composer is two thin rules and no sides, with the model and the mode
/// still on the top one — and the text starts in the first column.
#[test]
fn the_composer_draws_two_rules_and_no_sides() {
    let mut a = app();
    a.input = "hi".into();
    a.header.model = "gpt-4o".into();
    a.header.mode = "ask".into();
    let rows = drawn(&mut a, 100, 30);
    let at = rows
        .iter()
        .position(|row| row.contains("❯"))
        .expect("the composer is on the frame");
    assert!(
        rows[at].starts_with("❯ hi"),
        "the marker sits in the first column, on the same edge as the rule \
         and the footer's hint: {:?}",
        rows[at]
    );
    for rule in [at - 1, at + 1] {
        let row = &rows[rule];
        assert!(!row.contains('│'), "no side border on {rule}: {row:?}");
        assert!(!row.contains('╭') && !row.contains('╰'), "{row:?}");
        assert!(row.contains('─'), "a thin rule on {rule}: {row:?}");
    }
    assert!(
        rows[at - 1].contains("gpt-4o") && rows[at - 1].contains("ask"),
        "the model and the mode sit on the top rule: {:?}",
        rows[at - 1]
    );
}

/// The status row carries the run's own counts on the right, and says
/// nothing when there is nothing to count: no invented `0 jobs`.
#[test]
fn the_status_row_sums_up_what_the_run_is_holding() {
    let mut a = app();
    a.activity = Activity {
        todos: Some((3, 7)),
        jobs: 2,
    };
    let rows = drawn(&mut a, 100, 30);
    let row = rows
        .iter()
        .find(|row| row.contains("todos 3/7"))
        .expect("the summary is on the frame");
    assert!(row.contains("2 jobs"), "{row:?}");
    assert!(
        row.ends_with("todos 3/7 · 2 jobs"),
        "the summary is right-aligned: {row:?}"
    );

    // Nothing to say is nothing drawn: an idle run with no todo list and no
    // job in the background leaves the row empty.
    let mut idle = app();
    assert_eq!(idle.activity.summary(Lang::En), "");
    let rows = drawn(&mut idle, 100, 30).join(
        "
",
    );
    assert!(!rows.contains("todos"), "{rows}");
    assert!(!rows.contains("job"), "{rows}");

    // One job is one job, not `1 jobs`.
    let one = Activity {
        todos: None,
        jobs: 1,
    };
    assert_eq!(one.summary(Lang::En), "1 job");
    assert_eq!(one.summary(Lang::Vi), "1 tiến trình");
}

/// The pointer is news only when it arrives somewhere new: the same region
/// twice, or the transcript, owes the terminal nothing.
#[test]
fn a_pointer_costs_a_frame_only_when_it_changes_target() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    a.options.context_limit = 131_072;
    a.last_usage = Some((40_000, 17_000));
    drawn(&mut a, 100, 30);
    let gauge = a.ctx_link.expect("the gauge is a link");
    let hint = a.sessions_link.expect("the hint is a link");

    assert!(a.hover(gauge.x, gauge.y), "arriving somewhere is news");
    assert_eq!(a.hovered, Some(Hover::Gauge));
    assert!(!a.hover(gauge.x + 2, gauge.y), "moving inside it is not");
    assert!(!a.hover(gauge.x, gauge.y), "nor staying put");
    assert!(a.hover(hint.x + 1, hint.y), "another link is news");
    assert_eq!(a.hovered, Some(Hover::SessionsLink));
    // The path between the two links is over nothing: news once, and then
    // never again while the pointer stays out there.
    assert!(a.hover(40, hint.y));
    assert_eq!(a.hovered, None);
    assert!(!a.hover(41, hint.y));
    assert!(!a.hover(20, 5), "the transcript is over nothing too");
}

/// A run with no gauge and no path on the row arms no hover at all, so a
/// pointer crossing that footer never asks for a frame.
#[test]
fn an_idle_footer_has_nowhere_to_hover() {
    let mut a = app();
    drawn(&mut a, 100, 30);
    assert!(a.ctx_link.is_none(), "no window, no gauge");
    assert!(a.sessions_link.is_none(), "no path, no link");
    assert!(!a.hover(95, 29));
    assert_eq!(a.hovered, None);
}

/// The hint's words take the tint and the separator behind them does not:
/// the ` · ` belongs to the path it separates.
#[test]
fn the_sessions_hint_is_tinted_without_its_separator() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    drawn(&mut a, 100, 30);
    let hint = a.sessions_link.expect("the hint is a link");

    a.hovered = Some(Hover::SessionsLink);
    let terminal = frame(&mut a, 100, 30);
    let row = hint.y;
    let (symbol, _, bg, _) = cell_at(&terminal, hint.x, row);
    assert_eq!(symbol, "←", "the arrow is the first thing on the row");
    assert_eq!(bg, Color::Rgb(38, 47, 58), "the words are tinted");

    let after = hint.x + "← sessions".chars().count() as u16;
    let (symbol, _, bg, _) = cell_at(&terminal, after, row);
    assert_eq!(symbol, " ");
    assert_eq!(bg, Color::Reset, "the separator is not part of the link");
}

/// The gauge takes the tint on its own columns, and its name keeps the
/// accent, so the link reads as one thing under the pointer.
#[test]
fn the_gauge_is_tinted_under_the_pointer() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    a.options.context_limit = 131_072;
    a.last_usage = Some((40_000, 17_000));
    drawn(&mut a, 100, 30);
    let gauge = a.ctx_link.expect("the gauge is a link");
    let (symbol, _, bg, _) = cell_at(&frame(&mut a, 100, 30), gauge.x, gauge.y);
    assert_eq!((symbol.as_str(), bg), ("c", Color::Reset), "unhovered");

    a.hovered = Some(Hover::Gauge);
    let (symbol, fg, bg, _) = cell_at(&frame(&mut a, 100, 30), gauge.x, gauge.y);
    assert_eq!(symbol, "c");
    assert_eq!(bg, Color::Rgb(38, 47, 58));
    assert_eq!(fg, Color::Rgb(56, 214, 238), "the name keeps the accent");
}

/// The pin is a link back to the prompt it stands for, so it takes the tint
/// — and only while the pointer is on it.
#[test]
fn the_pin_takes_the_tint_while_the_pointer_is_on_it() {
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    let (_, row) = a.prompt_rows[1];
    a.follow = false;
    a.top = row + 8;
    drawn(&mut a, 80, 30);
    let pin = a.sticky.expect("the pin is up").1;

    let (_, _, bg, _) = cell_at(&frame(&mut a, 80, 30), pin.x + 1, pin.y);
    assert_eq!(bg, Color::Reset, "no pointer, no tint");

    assert!(a.hover(pin.x + 1, pin.y), "the pin is a target");
    assert_eq!(a.hovered, Some(Hover::Pin));
    let (_, _, bg, _) = cell_at(&frame(&mut a, 80, 30), pin.x + 1, pin.y);
    assert_eq!(bg, Color::Rgb(38, 47, 58));
}

/// The `/context` dock answers on its foot and nowhere else: the pointer
/// lights the `Esc close` button, a click there closes the panel, and the bar
/// and the legend stay a reading.
#[test]
fn the_context_foot_is_the_one_thing_the_dock_answers() {
    let mut a = app();
    a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
    a.options.context_limit = 131_072;
    a.context = Some(breakdown());
    drawn(&mut a, 100, 30);
    let foot = *a.context_hits.first().expect("the foot is on the frame");
    assert_eq!(foot.height, 1, "a button is one row: {foot:?}");
    assert_eq!(
        foot.width,
        "Esc close".chars().count() as u16,
        "the words and nothing past them: {foot:?}"
    );
    // The cells the target names are the button's own.
    let rows = drawn(&mut a, 100, 30);
    let row: Vec<char> = rows[foot.y as usize].chars().collect();
    let shown: String = row[foot.x as usize..(foot.x + foot.width) as usize]
        .iter()
        .collect();
    assert_eq!(shown, "Esc close");

    // Nothing else in the dock is a target: not the legend above the foot,
    // and not the padding beside it.
    assert_eq!(a.hover_target(foot.x, foot.y - 3), None, "the legend");
    assert_eq!(a.hover_target(foot.x + foot.width, foot.y), None, "past it");
    assert!(a.hover(foot.x, foot.y), "the foot is news");
    assert_eq!(a.hovered, Some(Hover::ContextClose));

    // Under the pointer the button takes the tint, and it stops at its own
    // last column: the padding beside it is not part of it.
    let tint = mouse::hover_style().bg;
    let terminal = frame(&mut a, 100, 30);
    let (symbol, _, bg, _) = cell_at(&terminal, foot.x, foot.y);
    assert_eq!(symbol, "E", "the first letter of the key");
    assert_eq!(Some(bg), tint, "the button is tinted");
    let (_, _, beyond, _) = cell_at(&terminal, foot.x + foot.width, foot.y);
    assert_eq!(beyond, Color::Reset, "and the row goes back to the page");

    // A click closes it, and takes its target with it.
    a.press(foot.x, foot.y);
    a.release(foot.x, foot.y);
    assert!(a.context.is_none(), "the foot closes the dock");
    assert!(a.context_hits.is_empty(), "and leaves no target behind");

    // Anywhere else in the dock is not a click at all.
    a.context = Some(breakdown());
    drawn(&mut a, 100, 30);
    let again = *a.context_hits.first().expect("the foot is back");
    let (bar_x, bar_y) = (again.x, again.y - 4);
    a.press(bar_x, bar_y);
    a.release(bar_x, bar_y);
    assert!(a.context.is_some(), "the bar is not a control");
}

/// The model dock's foot is a row of buttons, one target each: the pointer
/// tints the one under it and a click runs the key it names — `Esc` closes
/// the dock, `a` opens the form, and the list still answers under it.
#[test]
fn the_model_docks_foot_answers_the_pointer() {
    let models = vec![
        model(
            "opus",
            "claude-opus-4",
            Some(200_000),
            model_panel::Thinking::High,
        ),
        model("gpt", "gpt-5", None, model_panel::Thinking::Off),
    ];
    let mut a = app();
    a.open_models();
    a.take_models(models.clone(), "opus");
    drawn(&mut a, 100, 30);
    assert!(!a.model_hits.is_empty(), "the foot has buttons");
    let button = |hits: &[(Rect, model_panel::Act)], act: model_panel::Act| {
        hits.iter()
            .find(|(_, here)| *here == act)
            .map(|(rect, _)| *rect)
            .unwrap_or_else(|| panic!("no target for {act:?}"))
    };
    let escape = button(&a.model_hits, model_panel::Act::Key(KeyCode::Esc));
    // The cells the target names say what the button says.
    let rows = drawn(&mut a, 100, 30);
    let row: Vec<char> = rows[escape.y as usize].chars().collect();
    let shown: String = row[escape.x as usize..(escape.x + escape.width) as usize]
        .iter()
        .collect();
    assert_eq!(shown, "Esc close");

    assert!(a.hover(escape.x + 1, escape.y), "a button is news");
    assert!(
        matches!(a.hovered, Some(Hover::PanelKey(_))),
        "the foot is a target: {:?}",
        a.hovered
    );
    // Only the button takes the tint; the dot between two buttons does not.
    let tint = mouse::hover_style().bg;
    let terminal = frame(&mut a, 100, 30);
    let (_, _, bg, _) = cell_at(&terminal, escape.x + 1, escape.y);
    assert_eq!(Some(bg), tint, "the button is tinted");
    let (dot, _, bg, _) = cell_at(&terminal, escape.x + escape.width, escape.y);
    assert_eq!(bg, Color::Reset, "the separator is not part of it: {dot:?}");

    // A click runs the key: `Esc` is the way out of the dock.
    a.press(escape.x + 1, escape.y);
    a.release(escape.x + 1, escape.y);
    assert!(a.models.is_none(), "`Esc` closes the dock");
    assert!(a.model_hits.is_empty(), "and leaves no target behind");

    // A click on a model row is still a click on a model row.
    let mut a = app();
    a.open_models();
    a.take_models(models.clone(), "opus");
    drawn(&mut a, 100, 30);
    let second = a.model_rows[1].0;
    a.press(10, second);
    a.release(10, second);
    let view = a.models.as_ref().expect("still open").view();
    assert_eq!(view.selected, 1, "the row under the pointer was chosen");
    assert_eq!(
        view.mode,
        model_panel::Mode::List,
        "and the form stayed shut"
    );

    // `a` is the door to the form, and a click on a cell of the form takes the
    // caret there — the thinking cell turns its ring on the way in.
    let add = button(&a.model_hits, model_panel::Act::Key(KeyCode::Char('a')));
    a.press(add.x, add.y);
    a.release(add.x, add.y);
    assert_eq!(
        a.models.as_ref().expect("still open").view().mode,
        model_panel::Mode::Add,
        "`a` opens the form"
    );
    drawn(&mut a, 100, 30);
    let thinking = button(
        &a.model_hits,
        model_panel::Act::Focus(model_panel::Field::Thinking),
    );
    a.press(thinking.x + 4, thinking.y);
    a.release(thinking.x + 4, thinking.y);
    let view = a.models.as_ref().expect("still open").view();
    assert_eq!(view.mode, model_panel::Mode::Add, "the form is still up");
    assert_eq!(view.form.field, model_panel::Field::Thinking, "the caret");
    assert_eq!(
        view.form.thinking,
        model_panel::Thinking::Low,
        "off → low, one press per step"
    );
}

/// The form's rows are read off the frame the terminal actually painted: the id,
/// the endpoint it talks to, the key it asks for, the model it lists, and the row
/// of limits under them. That is the order a profile is filled in, and the order
/// the cells and their targets come out in.
#[test]
fn the_model_forms_cells_stand_in_the_order_a_profile_is_filled_in() {
    let mut a = app();
    a.open_models();
    a.take_models(
        vec![model("gpt", "gpt-5", None, model_panel::Thinking::Off)],
        "gpt",
    );
    assert!(a.panel_key(KeyCode::Char('a'), false), "`a` opens the form");
    let rows = drawn(&mut a, 100, 30);
    let row_of = |label: &str| -> usize {
        rows.iter()
            .position(|row| {
                let rest = row.trim_matches('│').trim_start();
                let rest = rest.strip_prefix('›').unwrap_or(rest).trim_start();
                rest.starts_with(label)
            })
            .unwrap_or_else(|| panic!("no row says {label:?}: {rows:#?}"))
    };
    let order: Vec<usize> = ["id", "base url", "api key", "model", "limits"]
        .iter()
        .map(|label| row_of(label))
        .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "the rows run down the frame in this order: {order:?} in {rows:#?}"
    );
    // The label a reader reads down the left column is the cell beside it: the
    // endpoint stands second, where the model used to be.
    for label in ["id", "base url", "api key", "model", "limits"] {
        assert!(rows[row_of(label)].contains(label), "{label}: {rows:#?}");
    }

    // The targets come out of the same frame, in the same order.
    let focused: Vec<model_panel::Field> = a
        .model_hits
        .iter()
        .filter_map(|(_, act)| match act {
            model_panel::Act::Focus(field) => Some(*field),
            _ => None,
        })
        .collect();
    assert_eq!(
        focused,
        vec![
            model_panel::Field::Id,
            model_panel::Field::BaseUrl,
            model_panel::Field::ApiKeyEnv,
            model_panel::Field::Model,
            model_panel::Field::Context,
            model_panel::Field::Output,
            model_panel::Field::Thinking,
        ],
        "every cell, in the order the rows are drawn"
    );

    // The empty key cell says what it is, and says it without the separator the
    // rows of three cells use to divide themselves.
    let key = &rows[row_of("api key")];
    assert!(key.contains("no key needed"), "{key:?}");
    assert!(!key.contains('·'), "no separator in front of it: {key:?}");
}

/// The form asks the binary for its endpoint's list without being told to: the
/// deadline is the dock's and the loop hands it the clock, so a request leaves the
/// surface as the same question `Ctrl+F` asks — and none leaves before the wait is
/// over.
#[test]
fn the_form_asks_the_binary_for_the_endpoints_list_by_itself() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_models();
    a.take_models(
        vec![model(
            "opus",
            "claude-opus-4",
            Some(128_000),
            model_panel::Thinking::High,
        )],
        "opus",
    );
    assert!(matches!(rx.try_recv(), Ok(UiRequest::Models)));

    // The form opens over a profile that names both halves of an endpoint, so it
    // has something to ask — but not yet: the reader has only just opened it.
    a.models_key(KeyCode::Char('e'), false);
    assert!(
        matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
        "the dock asked before the wait was over"
    );
    // The clock runs out: one request, for the two cells the form holds.
    a.models_tick(Instant::now() + model_panel::FETCH_DELAY * 4);
    match rx.try_recv() {
        Ok(UiRequest::FetchModels {
            base_url,
            api_key_env,
        }) => {
            assert_eq!(base_url, "https://api.example.com/v1");
            assert_eq!(api_key_env, "EXAMPLE_API_KEY");
        }
        _ => panic!("the form did not ask the binary"),
    }
    // And it asks once: the same endpoint, a second turn of the clock later, is
    // the same question it already answered.
    a.models_tick(Instant::now() + model_panel::FETCH_DELAY * 8);
    assert!(
        matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
        "the same endpoint was asked twice"
    );
}

/// The three answers the panel grew leave the surface the way every other one
/// does: as a question for the binary, because this crate writes no config and
/// opens no connection of its own.
#[test]
fn the_model_docks_new_answers_are_questions_for_the_binary() {
    let models = vec![
        model(
            "opus",
            "claude-opus-4",
            Some(128_000),
            model_panel::Thinking::High,
        ),
        model("gpt", "gpt-5", None, model_panel::Thinking::Off),
    ];
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_models();
    a.take_models(models.clone(), "opus");
    // The list the dock asked for on opening has been answered; the next
    // question on the channel is the one this test is about.
    assert!(matches!(rx.try_recv(), Ok(UiRequest::Models)));

    // `e` opens the form over the chosen row, and its `Enter` is a write over
    // that very table — the id it was filled from travels with it.
    a.models_key(KeyCode::Char('e'), false);
    let view = a.models.as_ref().expect("the dock is open").view();
    assert_eq!(view.mode, model_panel::Mode::Edit);
    assert_eq!(
        view.form.context, "128k",
        "the cell reads back what it holds"
    );
    while a
        .models
        .as_ref()
        .expect("the dock is open")
        .view()
        .form
        .field
        != model_panel::Field::Thinking
    {
        a.models_key(KeyCode::Tab, false);
    }
    a.models_key(KeyCode::Enter, false);
    match rx.try_recv() {
        Ok(UiRequest::UpdateModel {
            id,
            original,
            model,
            api_key_env,
            context,
            output,
            ..
        }) => {
            assert_eq!((id.as_str(), original.as_str()), ("opus", "opus"));
            assert_eq!(model, "claude-opus-4");
            assert_eq!(api_key_env, "EXAMPLE_API_KEY");
            // The two token cells travel as the form holds them — words — for the
            // parser that owns what a count is.
            assert_eq!(context, "128k");
            assert_eq!(output, "");
        }
        _ => panic!("the form's `Enter` did not leave as an update"),
    }

    // `d` asks first: the one press says so on the dock and sends nothing.
    a.models_key(KeyCode::Char('d'), false);
    assert!(
        matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
        "the first `d` is a question to the reader, not to the binary"
    );
    let view = a.models.as_ref().expect("the dock is open").view();
    assert!(
        view.note
            .as_deref()
            .is_some_and(|note| note.contains("press d again")),
        "{:?}",
        view.note
    );
    a.models_key(KeyCode::Char('d'), false);
    assert!(
        matches!(rx.try_recv(), Ok(UiRequest::DeleteModel { id }) if id == "opus"),
        "the second `d` is the delete"
    );

    // `Ctrl+F` in the form is the request, and the answer fills the dock
    // the reader asked from. The bare letter types an `f` into the cell, so
    // it is the chord that asks.
    a.models_key(KeyCode::Char('e'), false);
    a.models_key(KeyCode::Char('f'), true);
    match rx.try_recv() {
        Ok(UiRequest::FetchModels {
            base_url,
            api_key_env,
        }) => {
            assert_eq!(base_url, "https://api.example.com/v1");
            assert_eq!(api_key_env, "EXAMPLE_API_KEY");
        }
        _ => panic!("`f` did not leave as a fetch"),
    }
    a.take_fetched(vec![("gpt-5-mini".to_string(), Some(64_000))], None);
    let view = a.models.as_ref().expect("the dock is open").view();
    assert!(view.picking, "the ids are on screen");
    assert_eq!(
        view.mode,
        model_panel::Mode::Edit,
        "under the form, not instead of it"
    );
    assert_eq!(view.fetched.len(), 1);
}

/// The two docks wear the same frame: a plain box on all four sides with one
/// row and one column of air inside it, and neither writes its name on the
/// border — `/context` and "Select Model" are said inside, in the accent.
#[test]
fn the_two_docks_wear_one_frame() {
    for dock in ["context", "models"] {
        let mut a = app();
        if dock == "context" {
            a.context = Some(breakdown());
        } else {
            a.open_models();
            a.take_models(
                vec![model(
                    "opus",
                    "claude-opus-4",
                    Some(200_000),
                    model_panel::Thinking::High,
                )],
                "opus",
            );
        }
        let rows = drawn(&mut a, 100, 30);
        let top = rows
            .iter()
            .rposition(|row| row.starts_with('┌'))
            .unwrap_or_else(|| panic!("{dock}: a top border: {rows:#?}"));
        let bottom = rows
            .iter()
            .rposition(|row| row.starts_with('└'))
            .unwrap_or_else(|| panic!("{dock}: a bottom border: {rows:#?}"));
        assert!(bottom > top + 3, "{dock}: {rows:#?}");
        assert_eq!(rows[top].chars().count(), 100, "{dock}: the frame's width");
        assert!(rows[top].ends_with('┐'), "{dock}: {:?}", rows[top]);
        assert!(rows[bottom].ends_with('┘'), "{dock}: {:?}", rows[bottom]);
        // Both walls, all the way down, with a column of air inside them.
        for row in &rows[top + 1..bottom] {
            assert!(row.starts_with("│ "), "{dock}: {row:?}");
            assert!(row.ends_with(" │"), "{dock}: {row:?}");
        }
        // The border says nothing: the panel says its own name inside.
        assert!(!rows[top].contains("/context"), "{dock}: {:?}", rows[top]);
        assert!(
            !rows[top].contains(model_panel::title(Lang::En)),
            "{dock}: {:?}",
            rows[top]
        );
        let inside = rows[top + 2..bottom].join("\n");
        let title = if dock == "context" {
            "Context  "
        } else {
            model_panel::title(Lang::En)
        };
        assert!(
            inside.contains(title),
            "{dock} says its name inside: {inside}"
        );
    }
}

// ---------------------------------------------------------------------
// The Skills dock: the composer's `/skills`, the list the binary answers
// with, and the `●`/`○` that is a button of its own.
// ---------------------------------------------------------------------

/// A skill as the binary sends it: the name the model sees, the root it came
/// from, the description its preview shows, what it costs and whether it is on.
fn skill(name: &str, source: &str, tokens: u64, enabled: bool) -> skills_panel::Skill {
    described(
        name,
        source,
        "one paragraph, as the file writes it",
        tokens,
        enabled,
    )
}

fn described(
    name: &str,
    source: &str,
    description: &str,
    tokens: u64,
    enabled: bool,
) -> skills_panel::Skill {
    skills_panel::Skill {
        name: name.to_string(),
        source: source.to_string(),
        description: description.to_string(),
        tokens,
        enabled,
    }
}

/// One on, one off, so the title has a fraction to say and both marks are on
/// screen.
fn two_skills() -> Vec<skills_panel::Skill> {
    vec![
        skill("graphify", "project", 400, true),
        skill("commit", "global", 120, false),
    ]
}

/// The next switch the surface asked the binary for, skipping whatever came
/// before it: opening the dock asks for the list first.
fn next_switch(rx: &std::sync::mpsc::Receiver<UiRequest>) -> (String, bool, bool) {
    loop {
        match rx.try_recv() {
            Ok(UiRequest::SetSkill { name, on, save }) => return (name, on, save),
            Ok(_) => continue,
            Err(_) => panic!("no switch was asked for"),
        }
    }
}

/// Where the foot's button that asks for `act` was drawn.
fn skill_button(a: &App, act: skills_panel::Act) -> Rect {
    a.skills_hits
        .iter()
        .find(|(_, here)| *here == act)
        .map(|(rect, _)| *rect)
        .unwrap_or_else(|| panic!("no target for {act:?}"))
}

/// The frame as the terminal holds it, before the trailing spaces are trimmed
/// off: a bar lives in the last column of the dock, and trimming is exactly what
/// would hide the column the assertion is about.
fn frame_cells(a: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("test terminal");
    terminal
        .draw(|frame| draw_app(frame, a, 1.0))
        .expect("draw");
    terminal.backend().buffer().clone()
}

/// Every cell of the frame from `top` down that is a thumb: the one glyph a bar
/// has and the frame's own border does not.
///
/// `top` is the dock's first row, because the page above it draws the same glyph
/// for its own reasons — the running turn's pulse — and neither is a scrollbar.
fn thumbs(buffer: &ratatui::buffer::Buffer, top: u16) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    for y in top..buffer.area.height {
        for x in 0..buffer.area.width {
            if buffer[(x, y)].symbol() == "▐" {
                out.push((x, y));
            }
        }
    }
    out
}

/// The row of a frame the dock's title is drawn on: the dock's own first row.
fn dock_top(buffer: &ratatui::buffer::Buffer) -> u16 {
    (0..buffer.area.height)
        .find(|y| {
            let row: String = (0..buffer.area.width)
                .map(|x| buffer[(x, *y)].symbol())
                .collect();
            row.contains(skills_panel::TITLE)
        })
        .expect("the dock is on screen")
}

/// The longest run of bar cells down one column: the track, with the thumb on it.
///
/// The track's own glyph is `│`, which the frame's border also draws, so a run is
/// what tells them apart: the border is one cell at the top and one at the bottom,
/// and a track is every row of the list.
fn bar_run(buffer: &ratatui::buffer::Buffer, x: u16) -> (u16, u16) {
    let mut best = (0u16, 0u16);
    let mut from = 0u16;
    let mut open = false;
    for y in 0..buffer.area.height {
        let cell = buffer[(x, y)].symbol();
        let bar = cell == "│" || cell == "▐";
        if bar && !open {
            from = y;
            open = true;
        }
        if !bar && open {
            open = false;
            if y - from > best.1 - best.0 {
                best = (from, y);
            }
        }
    }
    if open && buffer.area.height - from > best.1 - best.0 {
        best = (from, buffer.area.height);
    }
    best
}

/// The bar is drawn in the dock's last column when the list is taller than the
/// dock, and not at all when it fits: a track that cannot travel is a claim that
/// there is more to see.
#[test]
fn the_skills_dock_draws_a_bar_only_when_the_list_overflows() {
    let mut a = app();
    a.open_skills();
    a.take_skills(two_skills());
    let short = frame_cells(&mut a, 100, 30);
    assert_eq!(
        thumbs(&short, dock_top(&short)),
        Vec::new(),
        "two rows fit, so there is nothing to scroll"
    );

    let many: Vec<skills_panel::Skill> = (0..40)
        .map(|at| {
            described(
                &format!("pack-{at:02}"),
                "project",
                "one paragraph each, long enough to fill the preview",
                40,
                at % 2 == 0,
            )
        })
        .collect();
    a.take_skills(many);
    let long = frame_cells(&mut a, 100, 30);
    let thumb = thumbs(&long, dock_top(&long));
    assert!(
        !thumb.is_empty(),
        "the list is taller than the dock, so the bar is drawn"
    );
    // The thumb stands in one column, and that column is inside the frame.
    let at = thumb[0].0;
    assert!(thumb.iter().all(|(x, _)| *x == at), "one column: {thumb:?}");
    assert!(at > 0 && at < long.area.width - 1, "inside the frame: {at}");
    // It stands on a track longer than itself, and that track runs down the list
    // rather than from the top of the dock: the title does not scroll.
    let (from, to) = bar_run(&long, at);
    assert!(
        to - from > thumb.len() as u16,
        "a track under the thumb: {:?} for {} thumb cells",
        (from, to),
        thumb.len()
    );
    assert!(
        from > 0,
        "the bar starts below the dock's first row: {from}"
    );
    assert!(
        thumb.iter().all(|(_, y)| *y >= from && *y < to),
        "the thumb is on its track: {thumb:?} in {:?}",
        (from, to)
    );
}

/// The wheel over the open dock walks the list: the reader who scrolled meant the
/// next row, and the conversation behind the dock stays where it was.
#[test]
fn the_wheel_walks_the_skill_list() {
    let mut a = app();
    a.open_skills();
    a.take_skills(two_skills());
    drawn(&mut a, 100, 30);
    let chosen = |a: &App| a.skills.as_ref().expect("open").view().selected;
    assert_eq!(chosen(&a), 0);

    a.skills_wheel(false);
    assert_eq!(chosen(&a), 1, "a wheel down is the next row");
    a.skills_wheel(false);
    assert_eq!(chosen(&a), 1, "the last row is the last row");
    a.skills_wheel(true);
    assert_eq!(chosen(&a), 0, "and a wheel up is the one above it");
    a.skills_wheel(true);
    assert_eq!(chosen(&a), 0, "the first row is the first row");
    assert_eq!(a.top, 0, "the conversation under the dock did not scroll");

    // The frame follows the wheel: the arrow is on the row it stopped at.
    a.skills_wheel(false);
    let rows = drawn(&mut a, 100, 30);
    assert!(
        rows.iter()
            .any(|row| row.contains('›') && row.contains("commit")),
        "the row the wheel chose carries the arrow: {rows:?}"
    );
}

/// `/skills` with nothing after it is a panel, not a line for the binary: it
/// docks where the composer was, and `Esc` gives the composer back.
#[test]
fn the_skills_panel_opens_from_the_composer_and_esc_closes_it() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.input = "/skills".into();

    assert!(a.composer_command("/skills"), "the composer takes it");
    assert!(a.skills.is_some(), "the panel is open");
    assert!(a.input.is_empty(), "and the composer let go of the line");
    assert!(
        matches!(rx.try_recv(), Ok(UiRequest::Skills)),
        "the list was asked for: the surface reads no skill directory"
    );

    // An empty panel says why it is empty instead of drawing nothing.
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(joined.contains(skills_panel::TITLE), "{joined}");
    assert!(
        joined.contains(skills_panel::no_match(Lang::En)),
        "{joined}"
    );
    // The dock stands where the composer would have: one slot, one thing.
    assert!(!rows.iter().any(|row| row.contains("❯")), "{joined}");

    // Every key is the panel's while it is up, `Esc` included.
    assert!(a.panel_key(KeyCode::Esc, false));
    assert!(a.skills.is_none(), "Esc closes it");
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(!joined.contains(skills_panel::TITLE), "{joined}");
    // The composer is back in its own slot, rule and all.
    let (top, bottom) = composer_rules(&rows);
    assert!(top < bottom, "the composer came back");
    assert!(
        !a.panel_key(KeyCode::Esc, false),
        "and claims no key once closed"
    );
}

/// The list the binary answers with is what the panel draws, with the count
/// and the tokens of the ones that are on in the title.
#[test]
fn the_answer_fills_the_skill_list_and_the_title_counts_it() {
    let mut a = app();
    a.open_skills();
    a.take_skills(two_skills());

    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    // One of the two is on, and it costs the prompt what its row says.
    assert!(joined.contains("Skills · 1/2 on (~400 tok)"), "{joined}");
    assert!(joined.contains("graphify"), "{joined}");
    assert!(joined.contains("commit"), "{joined}");
    // The table's columns: the mark is the switch, `[x]` on and `[ ]` off, and the
    // name, the root it came from and the cost stand beside it in that order.
    assert!(joined.contains("[x] graphify"), "{joined}");
    assert!(joined.contains("project"), "{joined}");
    assert!(joined.contains("~400 tok"), "{joined}");
    assert!(joined.contains("[ ] commit"), "{joined}");
    assert!(joined.contains("global"), "{joined}");
    assert!(joined.contains("~120 tok"), "{joined}");
    // The foot names the keys the panel answers.
    assert!(joined.contains("Space on/off"), "{joined}");

    // A second answer replaces the list under the reader, chosen row and all.
    a.take_skills(vec![skill("graphify", "project", 400, false)]);
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(joined.contains("Skills · 0/1 on (~0 tok)"), "{joined}");
    assert!(!joined.contains("commit"), "the old list is gone: {joined}");
}

/// The foot's buttons are the keys they name, so a press there sends the
/// request the keystroke would — and `Enter` writes down what `Space` left
/// waiting, for the file rather than for this session.
#[test]
fn a_click_on_the_foot_asks_for_what_the_button_names() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_skills();
    a.take_skills(two_skills());
    drawn(&mut a, 100, 30);
    assert!(!a.skills_hits.is_empty(), "the foot has buttons");

    // `Space` turns the chosen row off for this session at once: the file is
    // not written until `Enter`, and the title follows before the answer.
    assert!(a.panel_key(KeyCode::Char(' '), false));
    assert_eq!(
        next_switch(&rx),
        ("graphify".to_string(), false, false),
        "a space is this session, not the file: it was on, so it is off"
    );
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(joined.contains("Skills · 0/2 on (~0 tok)"), "{joined}");

    // `Enter` is the button that writes what was left waiting down, and the
    // dock closes on the way out: the decision is made.
    drawn(&mut a, 100, 30);
    let write = skill_button(&a, skills_panel::Act::Key(KeyCode::Enter));
    a.press(write.x + 1, write.y);
    a.release(write.x + 1, write.y);
    assert_eq!(
        next_switch(&rx),
        ("graphify".to_string(), false, true),
        "`Enter` is the file, and the state the row was left in"
    );
    assert!(a.skills.is_none(), "and the dock is gone");
    assert!(a.skills_hits.is_empty(), "with no target left behind");

    // `s` is the same set of decisions, kept for this session.
    let mut b = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    b.requests = Some(tx);
    b.open_skills();
    b.take_skills(two_skills());
    drawn(&mut b, 100, 30);
    assert!(b.panel_key(KeyCode::Char(' '), false));
    assert_eq!(next_switch(&rx), ("graphify".to_string(), false, false));
    drawn(&mut b, 100, 30);
    let session = skill_button(&b, skills_panel::Act::Key(KeyCode::Char('s')));
    b.press(session.x + 1, session.y);
    b.release(session.x + 1, session.y);
    assert_eq!(
        next_switch(&rx),
        ("graphify".to_string(), false, false),
        "`s` leaves the file alone"
    );
    assert!(b.skills.is_none(), "and the dock is gone");
}

/// The `●`/`○` is a button of its own: a press on that column flips the row
/// at once, where a press elsewhere on the row only chooses it first.
#[test]
fn a_press_on_the_mark_flips_the_row_without_choosing_it_first() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_skills();
    a.take_skills(two_skills());
    drawn(&mut a, 100, 30);

    let mark = a.skills_mark.expect("the dock drew a mark column");
    // The second row, on its mark: one press is one toggle.
    let row = a.skill_rows[1].0;
    a.press(mark, row);
    a.release(mark, row);
    assert_eq!(
        next_switch(&rx),
        ("commit".to_string(), true, false),
        "the row the pointer stood on: off, so the press turned it on"
    );
    // The row it flipped is the row `Space` now points at.
    let view = a.skills.as_ref().expect("still open").view();
    assert_eq!(view.selected, 1);

    // The same column on the first row is the first row's switch.
    let row = a.skill_rows[0].0;
    a.press(mark, row);
    a.release(mark, row);
    assert_eq!(
        next_switch(&rx),
        ("graphify".to_string(), false, false),
        "the same column is the first row's switch"
    );

    // The mark is three cells — `[x]` and `[ ]` — and every one of them is the
    // button: the closing bracket toggles as surely as the opening one.
    let row = a.skill_rows[1].0;
    let bracket = mark + skills_panel::MARK_WIDTH - 1;
    a.press(bracket, row);
    a.release(bracket, row);
    assert_eq!(
        next_switch(&rx),
        ("commit".to_string(), false, false),
        "the last cell of the mark is the mark"
    );

    // A press on the name chooses the row and sends nothing: the pair the
    // model dock makes, one click to choose and a second to act.
    let row = a.skill_rows[0].0;
    a.press(mark + 4, row);
    a.release(mark + 4, row);
    assert!(rx.try_recv().is_err(), "choosing is not a change");
    assert_eq!(a.skills.as_ref().expect("still open").view().selected, 0);
}

/// The pointer lights the button it is on and nothing beside it: the dot
/// between two buttons is not part of either, and a skill row is a reading,
/// not a target.
#[test]
fn only_the_button_under_the_pointer_is_tinted() {
    let mut a = app();
    a.open_skills();
    a.take_skills(two_skills());
    drawn(&mut a, 100, 30);

    let close = skill_button(&a, skills_panel::Act::Key(KeyCode::Esc));
    // The cells the target names say what the button says.
    let rows = drawn(&mut a, 100, 30);
    let line: Vec<char> = rows[close.y as usize].chars().collect();
    let shown: String = line[close.x as usize..(close.x + close.width) as usize]
        .iter()
        .collect();
    assert_eq!(shown, "Esc close");

    assert!(a.hover(close.x + 1, close.y), "a button is news");
    assert_eq!(a.hovered, Some(Hover::SkillsKey(5)), "the last of the six");
    let tint = mouse::hover_style().bg;
    let terminal = frame(&mut a, 100, 30);
    let (_, _, bg, _) = cell_at(&terminal, close.x + 1, close.y);
    assert_eq!(Some(bg), tint, "the button is tinted");
    let (dot, _, bg, _) = cell_at(&terminal, close.x + close.width, close.y);
    assert_eq!(bg, Color::Reset, "the separator is not part of it: {dot:?}");

    // A row is not hoverable: only the foot answers the pointer, and leaving
    // the button for a row is the one change worth painting.
    let row = a.skill_rows[0].0;
    assert_eq!(a.hover_target(mark_of(&a) + 4, row), None);
    assert!(a.hover(mark_of(&a) + 4, row), "the button lost the pointer");
    assert_eq!(a.hovered, None, "and nothing took it");
    assert!(
        !a.hover(mark_of(&a) + 6, row),
        "staying on nothing is not news"
    );
    // Nor is the padding past the last button.
    assert_eq!(a.hover_target(close.right(), close.y), None);
}

/// The column the mark stands on, for a test that needs the row's own cells.
fn mark_of(a: &App) -> u16 {
    a.skills_mark.expect("the dock drew a mark column")
}

/// A dock too small to hold its own frame draws what fits and nothing else:
/// a narrow or short terminal is a smaller page, not a panic.
#[test]
fn the_skills_panel_survives_a_narrow_terminal() {
    let mut a = app();
    a.open_skills();
    a.take_skills(two_skills());
    for (width, height) in [
        (100u16, 30u16),
        (80, 24),
        (40, 12),
        (20, 10),
        (12, 6),
        (8, 4),
        (4, 3),
    ] {
        let rows = drawn(&mut a, width, height);
        assert_eq!(rows.len(), height as usize);
        // Nothing was drawn into a column the terminal does not have.
        assert!(
            rows.iter().all(|row| row.chars().count() <= width as usize),
            "{width}x{height}: {rows:?}"
        );
        // A square click in the corner of every one of those frames is a
        // press somewhere, never a panic: the targets are the ones drawn.
        a.press(width.saturating_sub(1), height.saturating_sub(1));
        a.release(width.saturating_sub(1), height.saturating_sub(1));
    }
}

/// The ring has five postures and comes back to where it started, so one
/// keystroke never leaves a reader without a way back.
#[test]
fn the_posture_ring_walks_every_word_and_returns() {
    let mut word = MODES[0];
    let mut walked = vec![word];
    for _ in 0..MODES.len() - 1 {
        word = next_mode(word);
        walked.push(word);
    }
    assert_eq!(walked, MODES.to_vec(), "every posture once, in order");
    assert_eq!(next_mode(word), MODES[0], "and round again");
    // A word this build does not know lands on the default: the one answer
    // that never widens the gate by accident.
    assert_eq!(next_mode("some-future-mode"), "ask");
}

/// A channel the surface can be watched through: the requests it makes, in
/// the order it makes them.
fn watched(a: &mut App) -> std::sync::mpsc::Receiver<UiRequest> {
    let (tx, rx) = std::sync::mpsc::channel();
    a.requests = Some(tx);
    rx
}

/// The posture `rx` was asked for, if the surface asked for one.
fn asked_mode(rx: &std::sync::mpsc::Receiver<UiRequest>) -> Option<String> {
    match rx.try_recv() {
        Ok(UiRequest::SetMode { mode }) => Some(mode),
        _ => None,
    }
}

/// `Shift+Tab` asks for the next posture and does not relabel anything: the
/// gate is the binary's, and the title only says what it was told.
#[test]
fn shift_tab_asks_for_the_next_posture_and_waits_for_the_answer() {
    let mut a = app();
    a.header.mode = "ask".into();
    let rx = watched(&mut a);
    a.turn_mode();
    assert_eq!(asked_mode(&rx).as_deref(), Some("plan"));
    assert_eq!(a.header.mode, "ask", "the label waits for the gate");
    // The answer is what moves it, and it is the only thing that does.
    a.header.mode = "plan".into();
    a.turn_mode();
    assert_eq!(asked_mode(&rx).as_deref(), Some("accept-edits"));
}

/// `/plan` is a toggle rather than a step round the ring: typed twice it
/// leaves, it does not land in the next posture along.
#[test]
fn the_plan_command_enters_the_posture_and_leaves_it() {
    let mut a = app();
    a.header.mode = "ask".into();
    let rx = watched(&mut a);
    a.input = "/plan".into();
    assert!(a.composer_command("/plan"));
    assert_eq!(asked_mode(&rx).as_deref(), Some("plan"));
    assert!(a.input.is_empty(), "the command line is spent");
    a.header.mode = "plan".into();
    a.composer_command("/plan");
    assert_eq!(
        asked_mode(&rx).as_deref(),
        Some("ask"),
        "back to the default, not on to accept-edits"
    );
}

/// A press on the label turns the gate, a press on the bracket walks the
/// effort, and neither reaches for the other's request.
#[test]
fn the_label_and_the_bracket_answer_their_own_presses() {
    let mut a = app();
    a.header.model = "agnes-3.0-flash".into();
    a.header.profile = "fast".into();
    a.header.thinking = "medium".into();
    a.header.mode = "ask".into();
    let rows = drawn(&mut a, 100, 30);
    let rx = watched(&mut a);
    let (column, row) = find(&rows, "ask");
    a.press(column, row);
    a.release(column, row);
    assert_eq!(
        asked_mode(&rx).as_deref(),
        Some("plan"),
        "the label turns the ring"
    );
    a.header.thinking = "medium".into();
    let (column, row) = find(&rows, "[medium]");
    a.press(column, row);
    a.release(column, row);
    assert!(
        matches!(
            rx.try_recv(),
            Ok(UiRequest::SetThinking {
                id,
                thinking: model_panel::Thinking::High,
            }) if id == "fast"
        ),
        "the bracket walks the effort on the profile's own id, not the name \
         of the model the profile is running"
    );
}

/// `/model` moving the session to another profile arrives as the id that is
/// really running, and the bracket asks for that one.
///
/// The id the run started with is a table nothing is sending to any more, so a
/// press that carried it wrote the level where it could not be reached: the
/// session kept thinking what it thought, and the panel reported a write.
#[test]
fn the_bracket_asks_for_the_profile_the_binary_reported_last() {
    let mut a = app();
    a.header.model = "deepseek-chat".into();
    a.header.profile = "deepseek".into();
    a.header.thinking = "high".into();
    let rx = watched(&mut a);

    // What the binary sends when `/model` moves the session: the model that
    // answers, and the profile it answers under, with that row's effort.
    a.header.model = "router-model".into();
    a.running_profile("router", "medium");
    assert_eq!(a.header.profile, "router", "the id that is really running");
    assert_eq!(
        a.header.thinking, "medium",
        "the bracket reads the row that runs, not the one it left"
    );

    a.turn_thinking();
    assert!(
        matches!(
            rx.try_recv(),
            Ok(UiRequest::SetThinking {
                id,
                thinking: model_panel::Thinking::High,
            }) if id == "router"
        ),
        "the press carries the id the binary last reported"
    );
}

/// A run started with a model and no profile still has a level to walk: the
/// request goes out with an empty id, which is the one way to say "this
/// session, and no table".
#[test]
fn the_bracket_asks_for_the_session_when_no_profile_named_it() {
    let mut a = app();
    a.header.model = "gpt-4o".into();
    a.header.profile = String::new();
    a.header.thinking = String::new();
    let rx = watched(&mut a);
    a.turn_thinking();
    assert!(
        matches!(
            rx.try_recv(),
            Ok(UiRequest::SetThinking {
                id,
                thinking: model_panel::Thinking::Low,
            }) if id.is_empty()
        ),
        "no profile means no table, and the session is what is left"
    );
    // The label follows the binary's answer, not the ask: nothing here moves
    // it, because nothing has told it the effort changed yet.
    assert_eq!(a.header.thinking, "");
    let mut app = a;
    app.header.thinking = "low".into();
    app.turn_thinking();
    assert!(
        matches!(
            rx.try_recv(),
            Ok(UiRequest::SetThinking {
                thinking: model_panel::Thinking::Medium,
                ..
            })
        ),
        "and the next press walks on from what the binary said"
    );
}

/// The stop button on the running line is the same request as the key: the
/// press leaves a flag, because the channel that stops a turn is not in
/// reach where the press is answered.
#[test]
fn the_stop_button_asks_for_what_the_key_asks_for() {
    let mut a = app();
    a.busy = true;
    a.status = "working".into();
    a.busy_since = Some(Instant::now());
    let rows = drawn(&mut a, 100, 30);
    let (column, row) = find(&rows, "Ctrl+C cancel");
    assert_eq!(a.hover_target(column, row), Some(Hover::CancelRun));
    assert!(!a.cancel_requested);
    a.press(column, row);
    a.release(column, row);
    assert!(a.cancel_requested, "the press asks for the cancel");
    // A press anywhere else on that line is not the button.
    assert_eq!(a.hover_target(0, row), None, "the spinner is not a target");
}

/// A line typed while a turn runs waits in the queue: the box gives it up,
/// the turn is not touched, and nothing leaves the surface.
#[test]
fn a_line_typed_mid_turn_waits_in_the_queue() {
    let mut a = app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    let started = a.busy_since;
    a.input = "  and the tests  ".into();
    assert_eq!(a.submit_composer(), Submission::Handled);
    assert_eq!(a.queue.len(), 1);
    assert_eq!(a.queue.first(), Some("and the tests"), "trimmed");
    assert!(a.input.is_empty(), "the box is free for the next line");
    assert_eq!(
        a.busy_since, started,
        "the running turn's clock did not restart"
    );
}

/// An empty box spends the head of the queue: into the turn that is running
/// it is a steer, and the clock of that turn keeps running.
#[test]
fn an_empty_box_steers_the_head_of_the_queue_into_the_running_turn() {
    let mut a = app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    let started = a.busy_since;
    a.queue.push("first".into());
    a.queue.push("second".into());
    assert_eq!(
        a.submit_composer(),
        Submission::Line("first".into()),
        "the oldest line goes first"
    );
    assert_eq!(a.queue.len(), 1);
    assert_eq!(a.queue.first(), Some("second"));
    assert_eq!(a.busy_since, started, "steering is not a new turn");
}

/// With nothing running the same gesture opens a turn of its own, and its
/// clock starts with it — the line says how long this turn has run.
#[test]
fn a_queued_line_opens_its_own_turn_once_the_last_one_ended() {
    let mut a = app();
    a.queue.push("next".into());
    assert_eq!(a.submit_composer(), Submission::Line("next".into()));
    assert!(a.busy, "the line opens a turn");
    assert!(a.busy_since.is_some(), "and starts its clock");
    assert_eq!(a.status, "working");
    assert!(a.queue.is_empty());
}

/// An empty box and an empty queue ask for nothing: a stray Enter sends
/// nothing and starts no turn.
#[test]
fn an_empty_box_with_nothing_queued_asks_for_nothing() {
    let mut a = app();
    assert_eq!(a.submit_composer(), Submission::Nothing);
    assert!(!a.busy);
    a.input = "   ".into();
    assert_eq!(a.submit_composer(), Submission::Nothing, "spaces only");
    assert!(!a.busy);
}

/// `Ctrl+C` spends the tail of the queue before it cancels anything: the
/// line that was sent nowhere is the only thing that can be taken back.
#[test]
fn the_queue_tail_goes_before_the_running_turn_does() {
    let mut a = app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    a.queue.push("keep".into());
    a.queue.push("drop".into());
    assert!(a.drop_queued(), "there was a tail to spend");
    assert_eq!(a.queue.first(), Some("keep"));
    assert_eq!(a.queue.len(), 1, "the head stays where it was");
    assert!(a.busy, "and the turn is untouched");
    assert!(a.drop_queued());
    assert!(!a.drop_queued(), "an empty queue has nothing to give");
    assert!(a.busy, "the turn is still the thing to cancel");
}

/// The strip is drawn where the reader typed, and every cell of it that
/// answers a press does what its words say: one button steers the head, one
/// drops the tail, and a row drops the one message it names.
#[test]
fn the_queue_strip_lists_what_waits_and_spends_it() {
    let mut a = app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    a.queue.push("one".into());
    a.queue.push("two".into());
    let rows = drawn(&mut a, 90, 30);
    assert!(
        rows.iter().any(|row| row.contains("» Queued")),
        "the strip says what it is: {rows:?}"
    );
    let (_, hint) = find(&rows, "» Queued");
    let hint = &rows[hint as usize];
    assert!(hint.contains("Enter send now"), "{hint:?}");
    assert!(hint.contains("Ctrl+C drop the last"), "{hint:?}");
    assert!(rows.iter().any(|row| row.contains("> one")), "{rows:?}");
    assert!(rows.iter().any(|row| row.contains("> two")), "{rows:?}");

    // The two buttons are targets, and so is each row.
    let (column, row) = find(&rows, "Enter send now");
    assert_eq!(a.hover_target(column, row), Some(Hover::QueueSteer));
    let (column, row) = find(&rows, "Ctrl+C drop the last");
    assert_eq!(a.hover_target(column, row), Some(Hover::QueueDrop));
    let (column, row) = find(&rows, "> one");
    assert_eq!(a.hover_target(column, row), Some(Hover::QueueRow(0)));

    // One press steers the head, which the event loop carries out.
    let (column, row) = find(&rows, "Enter send now");
    a.press(column, row);
    a.release(column, row);
    assert!(a.steer_queued, "the button asks for the steer");
    // The loop takes the flag on its next round; the test takes it here so
    // the next press is judged on its own.
    a.steer_queued = false;

    // One press on the tail button drops the last message, and is not a
    // second steer: two buttons, two answers.
    let (column, row) = find(&rows, "Ctrl+C drop the last");
    a.press(column, row);
    a.release(column, row);
    assert_eq!(a.queue.len(), 1);
    assert_eq!(a.queue.first(), Some("one"));
    assert!(!a.steer_queued, "the drop button does not steer");

    // A press on a row drops that row, not the one nearest the pointer.
    let mut b = app();
    b.busy = true;
    b.busy_since = Some(Instant::now());
    b.queue.push("a".into());
    b.queue.push("b".into());
    b.queue.push("c".into());
    let rows = drawn(&mut b, 90, 30);
    let (column, row) = find(&rows, "> b");
    b.press(column, row);
    b.release(column, row);
    assert_eq!(b.queue.len(), 2);
    assert_eq!(b.queue.first(), Some("a"));
}

/// The running line keeps a row of air under the page: without it the status
/// reads as the last line the turn wrote, and a turn that is still thinking
/// looks like it finished on a paragraph.
#[test]
fn the_running_line_keeps_a_row_of_air_under_the_page() {
    let mut a = app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    a.status = "working".into();
    // A page that fills the frame, so the row above the gap carries text and
    // "blank" can only mean the row this change adds.
    for at in 0..30 {
        a.push_entry(Entry::Assistant(format!("line {at}")));
    }
    let rows = drawn(&mut a, 80, 24);
    let (_, status) = find(&rows, "working");
    let status = status as usize;
    assert_eq!(
        rows[status - 1].trim(),
        "",
        "the row above the status is blank"
    );
    assert!(
        rows[status - 2].trim().starts_with("line "),
        "the gap is a single row, with the page's last line above it: {:?}",
        rows[status - 2]
    );
    // The strip sits under the running line, inside the same tier, so the one
    // row of air still separates the page from both of them.
    let mut queued = app();
    queued.busy = true;
    queued.busy_since = Some(Instant::now());
    queued.queue.push("later".into());
    let rows = drawn(&mut queued, 80, 24);
    let (_, hint) = find(&rows, "» Queued");
    let hint = hint as usize;
    assert!(
        rows[hint - 1].contains("cancel"),
        "the strip follows the running line: {:?}",
        rows[hint - 1]
    );
    assert_eq!(
        rows[hint - 2].trim(),
        "",
        "and the air is above both of them"
    );
}

/// A message steered into a running turn is its own item: the orange `↳`,
/// the words in the tone speech is read in, and a blank row between it and
/// the block of steps it interrupted — never a row hidden inside that
/// block's summary.
#[test]
fn a_steered_message_stands_apart_from_the_steps_around_it() {
    let mut a = app();
    a.push_entry(Entry::user("quét dự án"));
    a.push_entry(Entry::Thought("nghĩ một chút".into()));
    a.push_entry(Entry::Tool {
        name: "bash".into(),
        detail: "ls".into(),
        result: Some(transcript::ToolResult {
            ok: true,
            text: "/x".into(),
        }),
    });
    a.push_entry(Entry::steer("thôi bỏ qua"));
    let rows = drawn(&mut a, 60, 24);
    let (_, turn) = find(&rows, "thôi bỏ qua");
    assert_eq!(
        rows[turn as usize].chars().next(),
        Some('↳'),
        "the marker says the turn was spoken into: {:?}",
        rows[turn as usize]
    );
    assert!(
        rows[turn as usize - 1].trim().is_empty(),
        "a row of air sets it apart from the block above: {:?}",
        rows[turn as usize - 1]
    );
    // The summary of the interrupted block is above that gap, and counts only
    // what the turn did before the message arrived.
    let (_, summary) = find(&rows, "Ran");
    assert!(summary < turn, "the block ends before the message");
    assert!(
        !rows[turn as usize].contains("Ran"),
        "the message is not part of the summary: {:?}",
        rows[turn as usize]
    );
}

/// An empty queue draws no strip at all, and nothing there answers a press:
/// a click on the running line is not a click on a button nobody painted.
#[test]
fn an_empty_queue_leaves_the_running_line_alone() {
    let mut a = app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    let rows = drawn(&mut a, 90, 30);
    assert!(!rows.iter().any(|row| row.contains("» Queued")), "{rows:?}");
    assert!(a.queue_hits.is_empty(), "no targets either");
}

// ---------------------------------------------------------------------
// The chip back to the tail.
// ---------------------------------------------------------------------

/// The rows the frame's rules stand on: the only lines made of nothing but the
/// rule glyph. The composer's two are the last two, and the chip lives on the
/// row directly above the first of them.
fn rules_on_screen(rows: &[String]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !row.is_empty() && row.chars().all(|cell| cell == '─'))
        .map(|(at, _)| at)
        .collect()
}

/// Where a needle starts inside one drawn row, counted in cells.
fn column_of(row: &str, needle: &str) -> u16 {
    row.find(needle)
        .map(|byte| row[..byte].chars().count() as u16)
        .unwrap_or_else(|| panic!("{needle:?} is on this row: {row:?}"))
}

/// The row the chip is drawn on, read back from the frame: one row above the
/// composer's top rule.
fn chip_row(rows: &[String]) -> usize {
    let rules = rules_on_screen(rows);
    assert!(rules.len() >= 2, "the composer's two rules: {rows:#?}");
    rules[rules.len() - 2] - 1
}

/// Scrolled away from the tail, the frame offers the way back, on the row above
/// the box; at the tail it says nothing and spends no row on saying it.
#[test]
fn the_chip_back_to_the_tail_appears_only_while_the_reader_is_away() {
    let mut a = scrolled_app();
    a.scroll_to_end();
    let tail = drawn(&mut a, 80, 30);
    let tail_height = usize::from(a.chat_area.height);
    let rules = rules_on_screen(&tail);
    let top_rule = rules[rules.len() - 2];
    assert!(
        !tail.iter().any(|row| row.contains("Jump to bottom")),
        "the tail has nowhere to jump to: {tail:#?}"
    );
    assert!(
        !tail.iter().any(|row| row.trim_end().ends_with("End")),
        "and names no key: {tail:#?}"
    );
    assert_eq!(
        tail[top_rule - 1].trim(),
        "",
        "a reader at the tail pays no row for a trip they are on"
    );

    a.scroll_to_top();
    let away = drawn(&mut a, 80, 30);
    let row = chip_row(&away);
    assert_eq!(
        away[row].trim(),
        "↓ Jump to bottom End",
        "the chip names the trip and the key: {away:#?}"
    );
    assert_eq!(
        usize::from(a.chat_area.height) + 1,
        tail_height,
        "the chip and the row of air above it are the tier's, not the page's"
    );
    assert_eq!(
        away[row - 1].trim(),
        "",
        "a row of air keeps it off the last line of the page: {away:#?}"
    );
    assert!(
        away.iter()
            .filter(|row| row.contains("Jump to bottom"))
            .count()
            == 1,
        "one chip, not one per row: {away:#?}"
    );
}

/// The chip is a filled chip: a dark slate behind white words, with the arrow
/// and the key it names in the same soft blue the hints use.
#[test]
fn the_chip_is_a_dark_chip_with_a_blue_key() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    let terminal = frame(&mut a, 80, 30);
    let rows = screen(&terminal);
    let y = chip_row(&rows) as u16;
    let row = rows[y as usize].clone();

    let words = column_of(&row, "Jump to bottom");
    let (_, fg, bg, _) = cell_at(&terminal, words, y);
    assert_eq!(bg, PILL_BG.color(), "the fill of the chip: {row:?}");
    assert_eq!(fg, PILL_TEXT.color(), "white on the dark fill: {row:?}");

    let arrow = column_of(&row, "↓");
    assert_eq!(
        cell_at(&terminal, arrow, y).1,
        HINT_KEY.color(),
        "the arrow points in the soft blue: {row:?}"
    );
    let key = column_of(&row, "End");
    assert_eq!(
        cell_at(&terminal, key, y).1,
        HINT_KEY.color(),
        "and so does the key it names: {row:?}"
    );
    assert!(key > words, "the key comes after the words: {row:?}");

    // The chip is as wide as its words: the page's own background is back on
    // the rest of the row, whatever the terminal is wide.
    let (_, _, beyond, _) = cell_at(&terminal, terminal.backend().buffer().area.width - 1, y);
    assert_ne!(beyond, PILL_BG.color(), "the chip ends: {row:?}");
}

/// A press on the chip makes the trip and turns follow back on; a press beside
/// it is a press on the page and moves nothing.
#[test]
fn a_press_on_the_chip_goes_back_to_the_tail() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    drawn(&mut a, 80, 30);
    let area = a.jump_link.expect("the frame drew the chip");
    a.press(area.x + 2, area.y);
    a.release(area.x + 2, area.y);
    assert!(a.follow, "the press turned follow back on");
    assert_eq!(a.top, a.max_top(), "and the last line is in view");

    // A press on the page above the chip leaves the reader where they were.
    a.scroll_to_top();
    drawn(&mut a, 80, 30);
    let area = a.jump_link.expect("the frame drew the chip");
    a.press(area.x + 2, area.y - 1);
    a.release(area.x + 2, area.y - 1);
    assert!(!a.follow, "a press on the page goes nowhere");
    assert_eq!(a.top, 0, "and the page did not move");

    // And so does one on the row beside the chip, past its end.
    let beyond = area.right() + 4;
    a.press(beyond, area.y);
    a.release(beyond, area.y);
    assert!(!a.follow, "a press beside the chip goes nowhere either");
    assert_eq!(a.top, 0);
}

/// The pointer over the chip lights it, and the drawn frame carries the lifted
/// fill; a pointer anywhere else is over nothing.
#[test]
fn the_pointer_lights_the_chip_and_only_over_it() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    drawn(&mut a, 80, 30);
    let area = a.jump_link.expect("the frame drew the chip");

    assert!(a.hover(area.x + 3, area.y), "the pointer arriving repaints");
    assert_eq!(a.hovered, Some(Hover::JumpToBottom));
    assert!(
        !a.hover(area.x + 4, area.y),
        "moving inside the chip changes nothing"
    );

    let terminal = frame(&mut a, 80, 30);
    let rows = screen(&terminal);
    let y = chip_row(&rows) as u16;
    let words = column_of(&rows[y as usize], "Jump to bottom");
    let (_, _, bg, _) = cell_at(&terminal, words, y);
    assert_eq!(
        bg,
        PILL_BG_HOVER.color(),
        "the fill lifts under the hand: {:?}",
        rows[y as usize]
    );
    assert_ne!(bg, PILL_BG.color());

    assert!(a.hover(area.x + 3, area.y - 1), "the pointer leaves it");
    assert_eq!(a.hovered, None, "and is over nothing on the page");
}

/// The chip and the running line keep a row each: a reader who scrolled up in
/// the middle of a turn still reads what is running, the way back, and the key
/// that stops it.
#[test]
fn the_chip_and_the_running_line_keep_a_row_each() {
    let mut a = scrolled_app();
    a.busy = true;
    a.busy_since = Some(Instant::now());
    a.status = "working".into();
    a.scroll_to_top();
    let rows = drawn(&mut a, 80, 30);

    // `find` answers with a column and then a row: the running line is the row.
    let (_, status) = find(&rows, "Ctrl+C cancel");
    let row = chip_row(&rows) as u16;
    assert_ne!(status, row, "the chip has a row of its own: {rows:#?}");
    assert!(status < row, "and sits under the running line: {rows:#?}");
    assert!(
        rows[status as usize].contains("working"),
        "the turn is still named: {:?}",
        rows[status as usize]
    );
    assert!(
        rows[row as usize].trim() == "↓ Jump to bottom End",
        "and the way back is under it: {:?}",
        rows[row as usize]
    );
    // The chip is a target of its own, above the box's rule.
    let area = a.jump_link.expect("the frame drew the chip");
    assert_eq!(area.y, row);
}

/// A narrow frame is a smaller chip, not a broken one: the words are cut by the
/// cells that exist, and nothing is drawn outside them.
#[test]
fn the_chip_survives_a_narrow_terminal() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    for (width, height) in [(80u16, 24u16), (30, 12), (20, 10), (12, 6), (8, 4), (4, 3)] {
        let rows = drawn(&mut a, width, height);
        assert_eq!(rows.len(), height as usize, "{width}x{height}: {rows:#?}");
        assert!(
            rows.iter().all(|row| row.chars().count() <= width as usize),
            "{width}x{height} drew past its own edge: {rows:#?}"
        );
        if let Some(area) = a.jump_link {
            assert!(area.right() <= width, "{width}x{height}: {area:?}");
        }
    }
}

/// The chip is centred on the tier: the room to the left of it and the room to
/// the right of it are the same, so it belongs to the box below rather than to
/// the page above.
#[test]
fn the_chip_is_centred_on_the_tier() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    let rows = drawn(&mut a, 80, 30);
    let chip = a.jump_link.expect("the frame drew the chip");
    let y = chip.y as usize;
    assert_eq!(y, chip_row(&rows), "on the tier's last row: {rows:#?}");

    let left = usize::from(chip.x);
    let right = 80 - usize::from(chip.right());
    assert!(left > 0, "the chip does not open the row: {rows:#?}");
    assert_eq!(left, right, "the same room each side: {rows:#?}");
    assert_eq!(
        left,
        (80 - usize::from(chip.width)) / 2,
        "which is half of what the words leave: {rows:#?}"
    );

    // And the words are painted where the chip says its cells are: one cell of
    // air and the arrow sit before them, inside the chip's own left edge.
    assert_eq!(
        column_of(&rows[y], "Jump to bottom"),
        chip.x + 3,
        "the words start on the chip's own cells: {rows:#?}"
    );
    assert_eq!(
        column_of(&rows[y], "End"),
        chip.right() - 4,
        "and the key ends on them: {rows:#?}"
    );
}

/// A press in the middle of the chip is a press on the chip, which is the trip
/// `End` makes.
#[test]
fn a_press_in_the_middle_of_the_chip_goes_back_to_the_tail() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    drawn(&mut a, 80, 30);
    let chip = a.jump_link.expect("the frame drew the chip");
    let middle = chip.x + chip.width / 2;
    a.press(middle, chip.y);
    a.release(middle, chip.y);
    assert!(a.follow, "the press turned follow back on");
    assert_eq!(a.top, a.max_top(), "and the last line is in view");
}

/// One cell outside the chip is outside it: the room the centring leaves on
/// either side is the frame's, not the chip's, so a press there is a press on
/// nothing at all.
#[test]
fn a_press_one_cell_left_of_the_chip_moves_nothing() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    let rows = drawn(&mut a, 80, 30);
    let chip = a.jump_link.expect("the frame drew the chip");
    assert!(chip.x > 0, "there is a cell to the left of it: {rows:#?}");

    let beside = chip.x - 1;
    a.press(beside, chip.y);
    a.release(beside, chip.y);
    assert!(!a.follow, "the trip was not made");
    assert_eq!(a.top, 0, "and the page did not move");
    assert!(a.selection.is_none(), "nor was anything selected");
}

/// A frame narrower than the chip is a narrower chip, not a broken frame: it is
/// clamped to the tier, still drawn, and the cells it answers in stay inside the
/// tier the frame gave it.
#[test]
fn a_frame_narrower_than_the_chip_clamps_it_to_the_tier() {
    let mut a = scrolled_app();
    a.scroll_to_top();
    // Sixteen cells against a chip of twenty-two: the words do not fit, and the
    // frame cuts them at the edge instead of the chip running past it.
    let rows = drawn(&mut a, 16, 12);
    let chip = a.jump_link.expect("the chip is still drawn, and cut");
    let tier = a.chat_area;
    assert_eq!(chip.width, tier.width, "as wide as the tier: {chip:?}");
    assert_eq!(
        chip.x, tier.x,
        "and it starts where the tier does: {chip:?}"
    );
    assert!(
        chip.right() <= tier.right(),
        "inside the tier: {chip:?} against {tier:?}"
    );

    let y = chip.y as usize;
    assert_eq!(
        y,
        chip_row(&rows),
        "still on the tier's last row: {rows:#?}"
    );
    assert_eq!(
        rows[y], " ↓ Jump to botto",
        "the arrow and the start of the trip are drawn, and the frame cuts the \
         rest at the tier's edge: {rows:#?}"
    );
    assert_eq!(
        rows[y].chars().count(),
        usize::from(chip.width),
        "and no cell of the row is outside the chip: {rows:#?}"
    );
}

// ---------------------------------------------------------------------
// The plan bar: the todo list the agent wrote, above the composer.
// ---------------------------------------------------------------------

/// One step of a plan, as the tool writes it.
fn step(content: &str, status: TodoStatus) -> TodoItem {
    TodoItem {
        content: content.to_string(),
        status,
    }
}

/// A run holding the plan its agent wrote: one step done, one in hand, one still
/// waiting.
fn planned_app() -> App {
    let mut a = app();
    a.plan.set(vec![
        step("thêm update_todos vào bộ core", TodoStatus::Completed),
        step("vẽ thanh todo", TodoStatus::InProgress),
        step("cập nhật README", TodoStatus::Pending),
    ]);
    a.activity = Activity {
        todos: Some((1, 3)),
        jobs: 0,
    };
    a
}

/// The bar is one row: it counts the steps, names the one in hand, and spends
/// nothing on the checklist until the reader asks for it.
#[test]
fn the_plan_bar_counts_the_steps_and_names_the_one_in_hand() {
    let mut a = planned_app();
    let rows = drawn(&mut a, 80, 30);

    let (count, row) = find(&rows, "≡ 1/3");
    assert_eq!(count, 0, "the bar opens its row: {rows:#?}");
    assert!(
        rows[row as usize].contains("vẽ thanh"),
        "the step in hand is named: {:?}",
        rows[row as usize]
    );
    // Folded, the list is the one row: no step of it is printed.
    for hidden in ["thêm update_todos", "cập nhật README"] {
        assert!(
            !rows.iter().any(|line| line.contains(hidden)),
            "{hidden} waits for the press: {rows:#?}"
        );
    }
    // It sits above the composer's own rule.
    let rules = rules_on_screen(&rows);
    assert!(
        usize::from(row) < rules[rules.len() - 2],
        "the bar is above the box: {rows:#?}"
    );
    // The cells of the bar are the target of a press, and no more than they are.
    let area = a.todo_link.expect("the frame drew the bar");
    assert_eq!(area.y, row);
    assert_eq!(
        usize::from(area.width),
        rows[row as usize].chars().count(),
        "the target is the cells the words were drawn on: {rows:#?}"
    );
}

/// A session with no plan has no bar, and an emptied list is that session: the
/// frame is the one this tier drew before it had a plan in it, row for row.
#[test]
fn a_run_with_no_plan_spends_no_row_at_all() {
    let mut none = app();
    let quiet = drawn(&mut none, 80, 30);
    assert!(none.todo_link.is_none(), "no bar, nothing to press");
    assert!(
        !quiet.iter().any(|row| row.contains("≡")),
        "and no row spends the mark: {quiet:#?}"
    );

    // A list that was emptied draws what a session that never wrote one draws.
    // The count beside the running line is a separate message with a run of its
    // own, so it is cleared with the list it counted.
    let mut emptied = planned_app();
    emptied.plan.set(Vec::new());
    emptied.activity = Activity::default();
    assert_eq!(drawn(&mut emptied, 80, 30), quiet, "the row comes back");
    assert!(emptied.todo_link.is_none(), "nothing to press either");

    // A session that holds a list spends a row on it: the two frames differ.
    let mut planned = planned_app();
    assert_ne!(drawn(&mut planned, 80, 30), quiet);
}

/// A plan whose last step is done says so with its own count instead of naming a
/// step: there is nothing in hand to name.
#[test]
fn a_finished_plan_says_so_with_its_last_count() {
    let mut a = app();
    a.plan.set(vec![
        step("thêm update_todos vào bộ core", TodoStatus::Completed),
        step("vẽ thanh todo", TodoStatus::Completed),
    ]);
    let rows = drawn(&mut a, 80, 30);
    let (_, row) = find(&rows, "≡ 2/2");
    assert!(
        rows[row as usize].contains("done"),
        "a finished plan says it is finished: {:?}",
        rows[row as usize]
    );
    assert!(
        !rows[row as usize].contains("vẽ thanh"),
        "and names no step in hand: {:?}",
        rows[row as usize]
    );
}

/// A press on the bar opens the checklist under it, and a press on the open bar
/// folds it away again: the rows are spent and given back, and the page behind
/// them is the page it was.
#[test]
fn a_press_on_the_bar_opens_the_checklist_and_a_second_folds_it() {
    let mut a = planned_app();
    let folded = drawn(&mut a, 80, 30);
    let bar = a.todo_link.expect("the frame drew the bar");

    a.press(bar.x + 2, bar.y);
    a.release(bar.x + 2, bar.y);
    assert!(a.plan.open, "the press opened the list");

    let opened = drawn(&mut a, 80, 30);
    for line in ["✓ thêm update_todos", "▸ vẽ thanh", "· cập nhật README"] {
        assert!(
            opened.iter().any(|row| row.contains(line)),
            "{line} is printed: {opened:#?}"
        );
    }

    // The second press folds it, and the frame is the one before the first.
    let again = a.todo_link.expect("the bar is still drawn");
    a.press(again.x + 2, again.y);
    a.release(again.x + 2, again.y);
    assert!(!a.plan.open, "the same press folded it");
    assert_eq!(
        drawn(&mut a, 80, 30),
        folded,
        "the rows went back to the page"
    );
}

/// The three states are told apart at the cell: a done step ticks green, the step
/// in hand carries the accent, and a waiting one is the quiet grey of everything
/// that has not happened yet.
#[test]
fn the_three_states_of_the_checklist_read_apart_at_the_cell() {
    let mut a = planned_app();
    a.plan.open = true;
    let terminal = frame(&mut a, 80, 30);
    let rows = screen(&terminal);

    for (needle, mark, colour) in [
        ("✓ thêm update_todos", "✓", OK.color()),
        ("▸ vẽ thanh", "▸", CYAN.color()),
        ("· cập nhật README", "·", GROUP.color()),
    ] {
        let (x, y) = find(&rows, needle);
        let (glyph, fg, _, _) = cell_at(&terminal, x, y);
        assert_eq!(glyph, mark, "{rows:#?}");
        assert_eq!(
            fg, colour,
            "{mark} carries its own tone: {:?}",
            rows[y as usize]
        );
    }
    // The words follow the marks: the step in hand is not drawn in the tone of
    // one that waits.
    let (hand, hand_row) = find(&rows, "vẽ thanh");
    let (waiting, waiting_row) = find(&rows, "cập nhật README");
    assert_ne!(
        cell_at(&terminal, hand, hand_row).1,
        cell_at(&terminal, waiting, waiting_row).1,
        "the two steps do not read alike: {rows:#?}"
    );
}

/// A press beside the bar is a press on the page: the bar is as wide as its own
/// words, and the rest of the row belongs to the frame.
#[test]
fn a_press_beside_the_bar_folds_nothing() {
    let mut a = planned_app();
    drawn(&mut a, 80, 30);
    let bar = a.todo_link.expect("the frame drew the bar");

    let beside = bar.right() + 6;
    a.press(beside, bar.y);
    a.release(beside, bar.y);
    assert!(!a.plan.open, "the press landed on nothing");

    // And a cell over the open checklist is a reading, not a button.
    a.toggle_todos();
    let open = drawn(&mut a, 80, 30);
    let (item, item_row) = find(&open, "· cập nhật README");
    a.press(item, item_row);
    a.release(item, item_row);
    assert!(a.plan.open, "a step's row does not fold the list");
}

/// The key and the press are one gesture: `Ctrl+T` opens the checklist the bar
/// opens, and the same key folds it again. A run holding no list has nothing to
/// open, so the key does nothing at all.
#[test]
fn the_control_key_opens_what_the_press_opens() {
    let mut a = planned_app();
    a.toggle_todos();
    assert!(a.plan.open, "the key opened the list");
    let opened = drawn(&mut a, 80, 30);
    assert!(
        opened.iter().any(|row| row.contains("▸ vẽ thanh")),
        "{opened:#?}"
    );
    a.toggle_todos();
    assert!(!a.plan.open, "and the same key folds it");

    let mut none = app();
    none.toggle_todos();
    assert!(!none.plan.open, "there is no bar for the key to open");
}

/// The tier keeps every line it had, in the order it had them: the plan on top,
/// then what the turn is doing, then the messages waiting, then the way back to
/// the tail on the tier's last row.
#[test]
fn the_plan_sits_above_the_running_line_the_queue_and_the_chip() {
    let mut a = planned_app();
    a.plan.open = true;
    a.busy = true;
    a.busy_since = Some(Instant::now());
    a.status = "working".into();
    a.queue.push("tin đang chờ".into());
    // Away from the tail, so the chip is out too.
    a.follow = false;
    let rows = drawn(&mut a, 80, 30);

    let (_, bar) = find(&rows, "≡ 1/3");
    let (_, first) = find(&rows, "✓ thêm update_todos");
    let (_, last) = find(&rows, "· cập nhật README");
    let (_, running) = find(&rows, "working");
    let (_, queued) = find(&rows, "tin đang chờ");
    let chip = chip_row(&rows) as u16;

    assert!(bar < first, "the bar opens the list: {rows:#?}");
    assert!(first < last, "the steps keep their order: {rows:#?}");
    assert!(
        last < running,
        "the plan is above the turn's own line: {rows:#?}"
    );
    assert!(running < queued, "and the queue under that: {rows:#?}");
    assert!(
        queued < chip,
        "the chip keeps the tier's last row: {rows:#?}"
    );
    assert!(
        rows[chip as usize].contains("Jump to bottom"),
        "the way back is on it: {rows:#?}"
    );
}

/// A narrow frame cuts the bar rather than the frame: every row keeps to the width
/// it was given, and the target never points outside it.
#[test]
fn the_plan_bar_survives_a_narrow_terminal() {
    for open in [false, true] {
        let mut a = planned_app();
        a.plan.open = open;
        for (width, height) in [(80u16, 30u16), (40, 20), (20, 12), (12, 8), (8, 5), (4, 3)] {
            let rows = drawn(&mut a, width, height);
            assert_eq!(rows.len(), height as usize, "{width}x{height}: {rows:#?}");
            assert!(
                rows.iter().all(|row| row.chars().count() <= width as usize),
                "{width}x{height} drew past its own edge: {rows:#?}"
            );
            if let Some(area) = a.todo_link {
                assert!(area.right() <= width, "{width}x{height}: {area:?}");
                assert!(area.bottom() <= height, "{width}x{height}: {area:?}");
            }
        }
    }
}

/// One connected and one switched off, so the title has a fraction to say, both
/// marks are on screen and the preview has a tool list to show.
fn two_servers() -> Vec<mcp_panel::Server> {
    vec![
        mcp_panel::Server {
            id: "docs".to_string(),
            transport: "http".to_string(),
            target: "https://example.test/mcp".to_string(),
            state: mcp_panel::State::Connected,
            tools: vec!["search".to_string(), "read".to_string()],
        },
        mcp_panel::Server {
            id: "local".to_string(),
            transport: "stdio".to_string(),
            target: "node server.js".to_string(),
            state: mcp_panel::State::Disabled,
            tools: Vec::new(),
        },
    ]
}

/// The next question the surface asked about a server, skipping whatever came
/// before it: opening the dock asks for the table first.
fn next_mcp_request(rx: &std::sync::mpsc::Receiver<UiRequest>) -> UiRequest {
    loop {
        match rx.try_recv() {
            Ok(UiRequest::Mcp) => continue,
            Ok(
                request @ (UiRequest::SetMcp { .. }
                | UiRequest::SaveMcp { .. }
                | UiRequest::ReloadMcp { .. }),
            ) => return request,
            Ok(_) => continue,
            Err(_) => panic!("no server question was asked"),
        }
    }
}

/// Where the foot's button that asks for `act` was drawn.
fn mcp_button(a: &App, act: mcp_panel::Act) -> Rect {
    a.mcp_hits
        .iter()
        .find(|(_, here)| *here == act)
        .map(|(rect, _)| *rect)
        .unwrap_or_else(|| panic!("no target for {act:?}"))
}

/// The `/mcp` dock wears the same frame as `/skills` and draws the table it was
/// sent: the count, the mark, the transport and the state, with the two rows about
/// the chosen server under the list.
#[test]
fn the_mcp_dock_draws_the_table_it_was_sent() {
    let mut a = app();
    let (tx, _rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_mcp();
    assert!(a.mcp.is_some(), "the dock is open");
    a.take_mcp(two_servers());

    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(joined.contains("MCP · 1/2 on · 2 tools"), "{joined}");
    assert!(joined.contains("[x] docs"), "{joined}");
    assert!(joined.contains("http"), "{joined}");
    assert!(joined.contains("connected · 2 tools"), "{joined}");
    assert!(joined.contains("[ ] local"), "{joined}");
    assert!(joined.contains("stdio"), "{joined}");
    assert!(joined.contains("disabled"), "{joined}");
    // The two rows about the chosen server: how it is reached, then its tools.
    assert!(joined.contains("https://example.test/mcp"), "{joined}");
    assert!(joined.contains("tools: search, read"), "{joined}");
    // The foot names the keys the panel answers.
    assert!(joined.contains("Space on/off"), "{joined}");
    assert!(joined.contains("r reload"), "{joined}");
    assert!(!a.mcp_hits.is_empty(), "the foot has buttons");
    assert!(a.mcp_mark.is_some(), "and the mark has a column");

    // `j` walks to the second row, and the preview follows it; `r` asks the binary
    // to list that server's tools again, and changes nothing here by itself.
    assert!(a.panel_key(KeyCode::Char('j'), false));
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(joined.contains("node server.js"), "{joined}");
    assert!(joined.contains("off — Space turns it back on"), "{joined}");
    assert!(a.panel_key(KeyCode::Char('r'), false));
    assert!(
        matches!(next_mcp_request(&_rx), UiRequest::ReloadMcp { id } if id == "local"),
        "`r` asks about the row the walk stopped on"
    );

    // A second answer replaces the table under the reader, chosen row and all.
    a.take_mcp(vec![mcp_panel::Server {
        id: "docs".to_string(),
        transport: "http".to_string(),
        target: "https://example.test/mcp".to_string(),
        state: mcp_panel::State::Error("initialize failed".to_string()),
        tools: Vec::new(),
    }]);
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    // A server that failed is still switched on, so the count does not move; what
    // moved is the state, and the reason under it.
    assert!(joined.contains("MCP · 1/1 on · 0 tools"), "{joined}");
    assert!(!joined.contains("stdio"), "the old table is gone: {joined}");
    assert!(joined.contains("initialize failed"), "{joined}");
}

/// The foot's buttons are the keys they name, so a press there sends the question
/// the keystroke would — and `Enter` asks for the whole table to be written down.
#[test]
fn a_press_on_the_mcp_foot_asks_for_what_the_button_names() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_mcp();
    a.take_mcp(two_servers());
    drawn(&mut a, 100, 30);

    // `Space` turns the chosen row off for this session at once: nothing is written
    // until `Enter`, and the title follows before the answer.
    assert!(a.panel_key(KeyCode::Char(' '), false));
    match next_mcp_request(&rx) {
        UiRequest::SetMcp { id, on } => {
            assert_eq!(id, "docs");
            assert!(!on, "it was on, so it is off");
        }
        _ => panic!("a space asked for something else"),
    }
    let rows = drawn(&mut a, 100, 30);
    let joined = rows.join(
        "
",
    );
    assert!(joined.contains("[ ] docs"), "{joined}");
    assert!(joined.contains("MCP · 0/2 on"), "{joined}");

    // `r` is a button too, and it names the row the walk stopped on.
    assert!(a.panel_key(KeyCode::Char('r'), false));
    assert!(matches!(
        next_mcp_request(&rx),
        UiRequest::ReloadMcp { id } if id == "docs"
    ));

    // `Enter` asks for the whole table: the row the reader moved is the one that
    // differs, and the other keeps its place rather than being left out.
    drawn(&mut a, 100, 30);
    let write = mcp_button(&a, mcp_panel::Act::Key(KeyCode::Enter));
    a.press(write.x + 1, write.y);
    a.release(write.x + 1, write.y);
    match next_mcp_request(&rx) {
        UiRequest::SaveMcp { switches } => {
            assert_eq!(
                switches,
                vec![("docs".to_string(), false), ("local".to_string(), false)],
                "both rows, as the panel draws them"
            );
        }
        _ => panic!("`Enter` asked for something else"),
    }
    assert!(a.mcp.is_some(), "a save leaves the dock open to say so");
}

/// The `[x]`/`[ ]` is a button of its own, and `Esc` closes the dock: a press on
/// the mark flips that row at once, where a press elsewhere on it only chooses it.
#[test]
fn a_press_on_the_mcp_mark_flips_the_row_without_choosing_it_first() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_mcp();
    a.take_mcp(two_servers());
    drawn(&mut a, 100, 30);

    let mark = a.mcp_mark.expect("the dock drew a mark column");
    let targets = a.mcp_rows.clone();
    let second = targets
        .iter()
        .find(|(_, hit)| *hit == mcp_panel::Hit::Row(1))
        .map(|(row, _)| *row)
        .expect("the second row is on screen");
    a.press(mark + 1, second);
    a.release(mark + 1, second);
    match next_mcp_request(&rx) {
        UiRequest::SetMcp { id, on } => {
            assert_eq!(id, "local");
            assert!(on, "it was off, so it is on");
        }
        _ => panic!("the mark asked for something else"),
    }
    assert_eq!(
        a.mcp.as_ref().expect("open").view().selected,
        1,
        "and chosen"
    );

    // The wheel walks the list rather than scrolling the dock's own rows.
    a.mcp_wheel(true);
    assert_eq!(
        a.mcp.as_ref().expect("open").view().selected,
        0,
        "the wheel up is the row above, as `k` is"
    );
    a.mcp_wheel(false);
    assert_eq!(a.mcp.as_ref().expect("open").view().selected, 1);
    // `Esc` is the way out, and it leaves no target behind.
    assert!(a.panel_key(KeyCode::Esc, false));
    assert!(a.mcp.is_none(), "the dock is gone");
    assert!(a.mcp_hits.is_empty(), "with no target left behind");
}

// ---------------------------------------------------------------------
// A pasted block, the surface's own chords, and the rows the tier spends.
// ---------------------------------------------------------------------

/// A paste is text for the box and nothing else.
///
/// The terminal hands the whole block over as one event, so its line breaks are
/// lines of the message rather than the `Enter` that would send it: what was
/// pasted arrives whole, and no turn starts. Nothing on this path reads a
/// channel, which is the point — the block cannot leave the box before the
/// reader presses the key that sends it.
#[test]
fn a_pasted_block_lands_in_the_composer_and_starts_no_turn() {
    let mut a = app();
    let block = "dòng 1\ndòng 2 tiếng Việt";
    event_loop::paste(&mut a, block);
    assert_eq!(a.input, block, "the box holds the block as it arrived");
    assert_eq!(
        a.input.lines().count(),
        2,
        "a line break in the paste is a line of the message: {:?}",
        a.input
    );
    assert!(!a.busy, "nothing was sent, so no turn started");
    assert!(a.entries.is_empty(), "and no prompt block opened");
    assert!(
        a.pending_line.is_none(),
        "a paste is not a line the surface hands over"
    );

    // The box has no cursor to move — its caret sits at the end of the text —
    // so a block lands where a typed character lands: at the end of what is
    // already there.
    let mut a = app();
    a.input = "trước ".to_string();
    event_loop::paste(&mut a, "sau");
    assert_eq!(a.input, "trước sau");

    // The terminal's own line ending is one line break, and a control character
    // is dropped: the frame prints the text it holds, so the escape byte of a
    // pasted sequence never reaches the terminal that would act on it. What
    // followed it is only letters on the row.
    let mut a = app();
    event_loop::paste(&mut a, "một\r\nha\u{1b}[2J");
    assert_eq!(a.input, "một\nha[2J");

    // A paste of nothing at all leaves the box as it was.
    let mut a = app();
    event_loop::paste(&mut a, "");
    assert_eq!(a.input, "");

    // And it lands nowhere the reader cannot see it. The composer is only on
    // screen while nothing else owns the frame, so the boxes below are the ones
    // a block is dropped into and the rest are the ones it is not.
    let mut a = app();
    assert!(
        event_loop::composer_takes(&a, true),
        "the idle box takes it"
    );
    assert!(
        !event_loop::composer_takes(&a, false),
        "the splash has the keyboard"
    );
    a.open_page();
    assert!(a.page.is_some(), "the Sessions page is up");
    assert!(
        !event_loop::composer_takes(&a, true),
        "the page takes the keyboard, and the box is not even drawn"
    );
    let mut a = app();
    let (reply, _asked) = std::sync::mpsc::channel();
    a.approval = Some(("bash".into(), "{}".into(), reply, 0));
    assert!(
        !event_loop::composer_takes(&a, true),
        "a question the gate waits on outranks the box"
    );
}

/// `Control+u`, `Control+d`, `Control+e` and `Control+t` are the surface's own
/// keys: each one does its work and the composer is left alone.
///
/// They used to fall through to the arm that takes any character, so a reader
/// scrolling back through a long answer found the letter of the key they pressed
/// in the box they were about to type in.
#[test]
fn the_chords_act_and_never_type_their_letter() {
    let ctrl = |ch: char| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);

    // `Control+u` and `Control+d`: the scrollback, ten lines at a time. The
    // page is drawn first, because how far it can scroll is what the frame it
    // last drew said.
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    a.scroll_to_top();
    assert_eq!(a.input, "", "nothing in the box to start with");
    assert!(
        event_loop::chord(&mut a, ctrl('d')),
        "the key is spent here"
    );
    assert_eq!(a.input, "", "and it typed nothing");
    assert_eq!(a.top, 10, "ten lines towards the tail");
    assert!(event_loop::chord(&mut a, ctrl('u')));
    assert_eq!(a.input, "");
    assert_eq!(a.top, 0, "and ten lines back");

    // `Control+e`: the turns open, and fold again.
    let mut a = app();
    turn(&mut a);
    assert!(!a.folded.is_empty(), "a turn arrives folded");
    assert!(event_loop::chord(&mut a, ctrl('e')));
    assert_eq!(a.input, "");
    assert!(
        a.folded.is_empty() && a.folded_items.is_empty(),
        "the run of steps opened"
    );
    assert!(event_loop::chord(&mut a, ctrl('e')));
    assert_eq!(a.input, "");
    assert!(!a.folded.is_empty(), "and folded back to one line");

    // `Control+t`: the plan's checklist.
    let mut a = planned_app();
    assert!(!a.plan.open);
    assert!(event_loop::chord(&mut a, ctrl('t')));
    assert_eq!(a.input, "");
    assert!(a.plan.open, "the checklist opened");
    assert!(event_loop::chord(&mut a, ctrl('t')));
    assert_eq!(a.input, "");
    assert!(!a.plan.open, "and folded away again");

    // The box refuses a chord that is not one of the surface's too: the guard is
    // on Control itself, and a chord is never text.
    let mut a = app();
    event_loop::typed(&mut a, 'a', true);
    assert_eq!(a.input, "", "a chord is not text");
    event_loop::typed(&mut a, 'a', false);
    assert_eq!(a.input, "a", "a plain character is");

    // `End` is not spent, and it still takes the reader to the tail.
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    a.scroll_to_top();
    assert!(!event_loop::chord(
        &mut a,
        KeyEvent::new(KeyCode::End, KeyModifiers::NONE)
    ));
    assert!(a.follow, "`End` is the way back to the tail");
    // With a line in the box the page stays where it is: the text being typed is
    // the composer's, and `End` is not a trip back from it.
    let mut a = scrolled_app();
    drawn(&mut a, 80, 30);
    a.scroll_to_top();
    a.input = "đang viết".to_string();
    assert!(!event_loop::chord(
        &mut a,
        KeyEvent::new(KeyCode::End, KeyModifiers::NONE)
    ));
    assert!(!a.follow, "a line in the box keeps the page where it is");
    assert_eq!(a.input, "đang viết", "and the chord typed nothing");
}

/// The way back to the tail is drawn while a plan is the only thing the tier
/// says.
///
/// A session whose agent wrote a plan while no turn is running draws the bar and
/// the counts and no status line of its own; the counts used to be added after
/// the tier's height had been decided, so they took the row the chip is painted
/// on and the chip went missing exactly while a plan was on screen.
#[test]
fn the_chip_is_drawn_while_a_plan_is_the_only_thing_the_tier_says() {
    let mut a = planned_app();
    assert!(!a.busy, "no turn is running");
    assert_eq!(a.status, "ready", "and no status line is drawn for it");
    a.follow = false;
    let rows = drawn(&mut a, 80, 30);

    let chip = a.jump_link.expect("the way back is drawn");
    assert_eq!(
        usize::from(chip.y),
        chip_row(&rows),
        "on the tier's last row: {rows:#?}"
    );
    assert_eq!(
        rows[usize::from(chip.y)].trim(),
        "↓ Jump to bottom End",
        "centred on that row, so the words are read off its middle: {rows:#?}"
    );
    // Above it, the counts on a row of their own, and the bar over them.
    let (_, summary) = find(&rows, "todos 1/3");
    let (_, bar) = find(&rows, "≡ 1/3");
    assert!(bar < summary, "the bar opens the tier: {rows:#?}");
    assert!(
        summary < chip.y,
        "the counts sit between the bar and the chip: {rows:#?}"
    );
    // And the composer keeps both of its rules: the counts were inside the tier,
    // not painted over the box below it.
    let rules = rules_on_screen(&rows);
    assert_eq!(rules.len(), 2, "the box has two rules: {rows:#?}");
}

/// The idle frame is the frame this tier drew before the counts were counted
/// into its height — compared row for row, because "nothing moved" is a claim
/// about every row and not about the tier alone.
///
/// A frame with no plan and nothing running pays no row for a count that is not
/// there, and one that carries a count beside no status line spends the row it
/// always spent: the tier's own.
#[test]
fn the_idle_frame_is_row_for_row_the_frame_it_was() {
    let mut quiet = app();
    assert_eq!(
        drawn(&mut quiet, 60, 14),
        vec![
            "",
            "         ▄▀▀          AIVORA CODE",
            "     ▄▄▀▀▀▀▀▄▄   ▄▀   Hello · Kaiyo Shark on watch",
            "   ▄▀▀▀▀▀▀▀▀▀▀▀▀▄▀ ▄  Type /help to list the commands",
            "    ▀▀▀▀▀▀▀▀▀▀▀▀   ▀",
            "      ▀▀▀▀▀▀▀",
            "",
            "",
            "",
            "",
            "────────────────────────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────────────────────────",
            "",
        ],
        "a session with no plan and nothing running"
    );

    let mut jobs = app();
    jobs.activity = Activity {
        todos: None,
        jobs: 2,
    };
    assert_eq!(
        drawn(&mut jobs, 60, 14),
        vec![
            "",
            "         ▄▀▀          AIVORA CODE",
            "     ▄▄▀▀▀▀▀▄▄   ▄▀   Hello · Kaiyo Shark on watch",
            "   ▄▀▀▀▀▀▀▀▀▀▀▀▀▄▀ ▄  Type /help to list the commands",
            "    ▀▀▀▀▀▀▀▀▀▀▀▀   ▀",
            "      ▀▀▀▀▀▀▀",
            "",
            "",
            "",
            "                                                      2 jobs",
            "────────────────────────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────────────────────────",
            "",
        ],
        "the counts sit on the tier's own row, as they did"
    );
}

/// A plan restored from a session's history is drawn by the bar that draws one
/// written during a turn: the count and the step in hand are the list's, not the
/// turn's, so a session reopened from the page says where it stopped.
#[test]
fn a_restored_plan_names_its_count_and_the_step_in_hand() {
    let mut a = app();
    // The list a reopened session's history holds — the last `update_todos` it
    // kept: one step done, one in hand.
    a.plan.set(vec![
        step("dọn build", TodoStatus::Completed),
        step("viết test cho plan", TodoStatus::InProgress),
    ]);
    let rows = drawn(&mut a, 80, 30);
    let (_, row) = find(&rows, "≡ 1/2");
    let bar = rows[usize::from(row)].clone();
    assert!(
        bar.contains("viết test cho plan"),
        "the step in hand is named: {bar:?}"
    );
    assert!(
        !bar.contains("dọn build"),
        "and a step already done is not: {bar:?}"
    );
}

/// The next question the surface asked about a setting, skipping the one that
/// opened the dock: opening it asks for the four values first.
fn next_settings_request(rx: &std::sync::mpsc::Receiver<UiRequest>) -> (String, String) {
    loop {
        match rx.try_recv() {
            Ok(UiRequest::Settings) => continue,
            Ok(UiRequest::SetSetting { key, value }) => return (key, value),
            Ok(_) => continue,
            Err(_) => panic!("no setting was asked about"),
        }
    }
}

/// The five values a test's answer carries, drawn in `lang`.
fn five_values(lang: Lang) -> settings_panel::Settings {
    settings_panel::Settings {
        language: lang,
        auto_update: false,
        co_author: true,
        turn_line: true,
        mode: "plan".to_string(),
    }
}

/// `/settings` on the composer opens the dock and asks the binary for the four
/// values: the frame before the answer is the four documented defaults, the answer
/// replaces them, and `Esc` is the way out.
#[test]
fn the_settings_dock_opens_with_a_question_and_draws_its_four_rows() {
    let mut a = app_in(Lang::Vi);
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.input = "/settings".into();
    assert_eq!(a.press_enter(), Submission::Handled);
    assert!(a.settings.is_some(), "the dock is open");
    assert!(a.input.is_empty(), "and the composer was cleared");
    assert!(
        matches!(rx.try_recv(), Ok(UiRequest::Settings)),
        "the four values are asked for"
    );

    // The answer is the four values, and the frame says them in the language the
    // dock speaks.
    a.take_settings(five_values(Lang::Vi));
    let rows = drawn(&mut a, 100, 30).join("\n");
    assert!(rows.contains("Cài đặt"), "the title: {rows}");
    for name in [
        lang::settings::LANGUAGE.of(Lang::Vi),
        lang::settings::AUTO_UPDATE.of(Lang::Vi),
        lang::settings::CO_AUTHOR.of(Lang::Vi),
        lang::settings::MODE.of(Lang::Vi),
    ] {
        assert!(rows.contains(name), "{name} is on screen: {rows}");
    }
    assert!(rows.contains("vi"), "the language row: {rows}");
    assert!(rows.contains("tắt"), "auto-update is off: {rows}");
    assert!(rows.contains("plan"), "the posture: {rows}");
    assert!(
        rows.contains("Space/Enter"),
        "the foot names its keys: {rows}"
    );
    assert!(!a.settings_hits.is_empty(), "and its buttons are targets");

    // A terminal too small for the dock still draws it rather than half of it: the
    // frame is exactly as tall as the terminal, whatever the dock was given.
    for (width, height) in [(40u16, 12u16), (24, 9), (16, 6), (10, 4)] {
        let frame = drawn(&mut a, width, height);
        assert_eq!(
            frame.len(),
            height as usize,
            "{width}x{height} drew {} rows",
            frame.len()
        );
    }

    // `Esc` closes it, and the conversation behind it is still there.
    a.settings_key(KeyCode::Esc);
    assert!(a.settings.is_none(), "the dock is gone");
    assert!(a.settings_hits.is_empty(), "and its targets with it");
}

/// `Space` on a row asks the binary to write that setting, and the value it asks for
/// is the one the row was moved to: the language, the three switches, and a posture
/// that steps rather than turning over.
#[test]
fn a_change_on_a_settings_row_asks_the_binary_to_write_it() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_settings();
    a.take_settings(five_values(Lang::En));

    // The language first: `en` steps to `vi`, and the request names the row by the
    // key the config file keeps it under.
    a.settings_key(KeyCode::Char(' '));
    assert_eq!(
        next_settings_request(&rx),
        ("language".to_string(), "vi".to_string())
    );
    // Auto-update, which opened off, so `Enter` turns it on.
    a.settings_key(KeyCode::Down);
    a.settings_key(KeyCode::Enter);
    assert_eq!(
        next_settings_request(&rx),
        ("auto_update".to_string(), "on".to_string())
    );
    // Co-author, which opened on.
    a.settings_key(KeyCode::Down);
    a.settings_key(KeyCode::Char(' '));
    assert_eq!(
        next_settings_request(&rx),
        ("co_author".to_string(), "off".to_string())
    );
    // The turn line, which opened on too: one press takes the line away, and the
    // key the request names is the one the config file keeps it under.
    a.settings_key(KeyCode::Down);
    a.settings_key(KeyCode::Char(' '));
    assert_eq!(
        next_settings_request(&rx),
        ("turn_line".to_string(), "off".to_string())
    );
    // The posture steps to the next word in the ring, and `right` is the same press.
    a.settings_key(KeyCode::Down);
    a.settings_key(KeyCode::Right);
    assert_eq!(
        next_settings_request(&rx),
        ("mode".to_string(), "read-only".to_string())
    );
    a.settings_key(KeyCode::Left);
    assert_eq!(
        next_settings_request(&rx),
        ("mode".to_string(), "plan".to_string()),
        "and back the way it came"
    );
    assert!(a.settings.is_some(), "a change leaves the dock open");
}

/// A press on a row chooses it and a second press changes it, the foot's buttons run
/// the keys they name, and the pointer over one of them is a hover the frame tints.
#[test]
fn a_press_on_a_settings_row_chooses_and_then_changes_it() {
    let mut a = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_settings();
    a.take_settings(five_values(Lang::En));
    let _ = rx.try_recv();
    drawn(&mut a, 100, 30);

    let row = a
        .settings_rows
        .iter()
        .find(|(_, hit)| *hit == settings_panel::Hit::Row(2))
        .map(|(row, _)| *row)
        .expect("the third row is on screen");
    // The first press only chooses: the pointer is where the eye already is.
    a.press(10, row);
    a.release(10, row);
    assert_eq!(
        a.settings.as_ref().expect("open").view().selected,
        2,
        "the row under the pointer is chosen"
    );
    assert!(rx.try_recv().is_err(), "and nothing left the surface yet");
    // The second press on the same row changes it.
    a.press(10, row);
    a.release(10, row);
    assert_eq!(
        next_settings_request(&rx),
        ("co_author".to_string(), "off".to_string())
    );

    // A foot button is its own cells: the press there runs the key it names, and the
    // pointer over it is what the frame tints.
    drawn(&mut a, 100, 30);
    let escape = a
        .settings_hits
        .iter()
        .find(|(_, act)| *act == settings_panel::Act::Key(KeyCode::Esc))
        .map(|(rect, _)| *rect)
        .expect("the foot's way out");
    assert_eq!(
        a.hover_target(escape.x + 1, escape.y),
        Some(mouse::Hover::SettingsKey(3)),
        "the fourth button is the one under the pointer"
    );
    a.press(escape.x + 1, escape.y);
    a.release(escape.x + 1, escape.y);
    assert!(a.settings.is_none(), "`Esc` on the foot closes the dock");

    // A press on the title chooses nothing and changes nothing.
    let mut b = app();
    let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
    b.requests = Some(tx);
    b.open_settings();
    b.take_settings(five_values(Lang::En));
    let _ = rx.try_recv();
    drawn(&mut b, 100, 30);
    b.press(10, 0);
    b.release(10, 0);
    assert!(rx.try_recv().is_err(), "the title is a reading, not a row");
}

/// The one line the binary says back about a change that did not land is drawn in the
/// dock while it is open, and reaches the transcript when it has already closed: a
/// write that was refused must not disappear with the frame.
#[test]
fn a_refused_write_lands_in_the_dock_or_in_the_transcript() {
    let mut a = app();
    let (tx, _rx) = std::sync::mpsc::channel::<UiRequest>();
    a.requests = Some(tx);
    a.open_settings();
    a.take_settings(five_values(Lang::En));
    a.take_settings_applied(Some("could not write language".to_string()));
    let rows = drawn(&mut a, 100, 30).join("\n");
    assert!(rows.contains("could not write language"), "{rows}");

    // A change moves the row, which is the answer to whatever the last write said.
    a.settings_key(KeyCode::Char(' '));
    let rows = drawn(&mut a, 100, 30).join("\n");
    assert!(!rows.contains("could not write language"), "{rows}");

    // With the dock closed there is nowhere to draw it, so it goes to the page.
    a.settings_key(KeyCode::Esc);
    a.take_settings_applied(Some("could not write co_author".to_string()));
    let rows = drawn(&mut a, 100, 30).join("\n");
    assert!(rows.contains("could not write co_author"), "{rows}");
}
/// The announcement a build that updates itself sends, in the two languages the
/// binary words it in.
///
/// The words are repeated here rather than imported: the surface is handed a
/// finished sentence and knows nothing about what it says, so what a reader sees
/// is the binary's wording — and these are the two halves of it that a box beside
/// the banner has to hold.
const ANNOUNCED_EN: &str =
    "Auto-update is on. Turn it off in /settings, or with AIVORA_NO_UPDATE_CHECK=1.";
const ANNOUNCED_VI: &str =
    "Tự cập nhật đang bật. Muốn tắt, mở /settings, hoặc đặt AIVORA_NO_UPDATE_CHECK=1.";

/// The columns a notice box takes on a page with room for the whole of it: two of
/// border and two of padding, as the banner counts them.
const NOTICE_FRAME: usize = 36;

/// The row a notice box starts on, and the column its top-left corner stands in.
fn notice_corner(rows: &[String]) -> (usize, usize) {
    for (index, row) in rows.iter().enumerate() {
        if let Some(column) = row.chars().position(|ch| ch == '┌') {
            return (index, column);
        }
    }
    panic!("no notice box on the frame: {rows:#?}");
}

/// A page with room to spare puts the notice beside the banner, on the rows the
/// banner already spends.
///
/// The claim is geometric rather than a matter of taste, which is why it is read
/// off the drawn frame: the box's first column is past the last column the
/// banner's words reach, and its first row is the row carrying `AIVORA CODE`. A
/// notice drawn under the banner — which is where the conversation would put it,
/// rows further down the page — fails both, and one that pushed the conversation
/// down by its own height would fail the second.
#[test]
fn the_notice_rides_beside_the_banner_on_a_wide_page() {
    let mut a = app();
    a.notice = Some(ANNOUNCED_EN.to_string());
    let shown = drawn(&mut a, 120, 16);

    let mut quiet = app();
    let plain = drawn(&mut quiet, 120, 16);
    // How wide the banner's own half is: its widest row above the composer, which
    // is the words it writes beside the shark.
    let composer = plain
        .iter()
        .position(|row| !row.is_empty() && row.chars().all(|ch| ch == '─'))
        .expect("the composer's border");
    let cluster = plain[..composer]
        .iter()
        .map(|row| row.chars().count())
        .max()
        .expect("a banner");

    let title = shown
        .iter()
        .position(|row| row.contains("AIVORA CODE"))
        .expect("the build's name");
    let (top, column) = notice_corner(&shown);
    assert_eq!(
        top, title,
        "the box's first row is the banner's own: {shown:#?}"
    );
    assert!(
        column > cluster,
        "the box starts past the banner's words: column {column} of a {cluster}-column banner"
    );

    // A frame, and the words inside it: the binary's sentence folds into three
    // rows, and the frame closes on the far side of them.
    let cells = |row: &String, at: usize| row.chars().nth(at);
    assert_eq!(cells(&shown[top], column), Some('┌'));
    assert_eq!(cells(&shown[top], column + NOTICE_FRAME - 1), Some('┐'));
    let body: Vec<&String> = shown[top + 1..]
        .iter()
        .take_while(|row| cells(row, column) == Some('│'))
        .collect();
    assert_eq!(body.len(), 3, "two or three rows of words: {shown:#?}");
    assert_eq!(cells(&shown[top + 4], column), Some('└'));
    assert!(
        body[0].contains("Auto-update is on."),
        "the words are the binary's: {:?}",
        body[0]
    );
    // The rows under the banner are the ones it had: the box cost the page none.
    assert_eq!(
        shown[top + 5..]
            .iter()
            .filter(|row| !row.is_empty())
            .count(),
        plain[top + 5..]
            .iter()
            .filter(|row| !row.is_empty())
            .count(),
        "nothing was pushed down: {shown:#?}"
    );
}

/// A page with no column to spare puts the box under the banner, and never over
/// the art or the words it stands below.
///
/// The widths walk down from one that is only too narrow for a box beside the
/// banner to one too narrow for a box at all, which is the state a window being
/// dragged narrower passes through: the frame either squeezes or leaves the
/// notice out, and never panics on the way down.
#[test]
fn the_notice_goes_under_the_banner_when_there_is_no_column_for_it() {
    for (width, height) in [(60u16, 16u16), (44, 18), (30, 20), (20, 22), (14, 24)] {
        let mut a = app();
        a.notice = Some(ANNOUNCED_EN.to_string());
        let shown = drawn(&mut a, width, height);
        assert_eq!(shown.len(), height as usize, "{width} rows");

        let mut quiet = app();
        let plain = drawn(&mut quiet, width, height);
        let (top, column) = notice_corner(&shown);
        let title = shown
            .iter()
            .position(|row| row.contains("AIVORA CODE"))
            .expect("the build's name");
        assert!(top > title, "under the banner at {width}: {top} > {title}");
        assert_eq!(column, 0, "the box starts at the page's edge at {width}");
        // The banner above the box is the frame it always was: the art and the
        // words are painted first, so the box can never cover them.
        assert_eq!(shown[..top], plain[..top], "the banner moved at {width}");

        // Every row of the box is as wide as the box asked for, and its far
        // border was painted rather than cut by the edge of the page.
        let asked = NOTICE_FRAME.min(width as usize);
        let rows: Vec<&String> = shown[top..]
            .iter()
            .take_while(|row| matches!(row.chars().next(), Some('┌' | '│' | '└')))
            .collect();
        assert!(
            rows.len() >= 3,
            "a frame and its words at {width}: {shown:#?}"
        );
        for row in &rows {
            assert_eq!(
                row.chars().count(),
                asked,
                "row {row:?} is not the box's width at {width}"
            );
        }
        assert_eq!(shown[top].chars().last(), Some('┐'), "at {width}");
        assert_eq!(
            rows.last().and_then(|row| row.chars().last()),
            Some('┘'),
            "at {width}"
        );
    }

    // Narrower than a frame worth drawing: the notice is left out rather than
    // painted as a column of border, and the page is still the page.
    for (width, height) in [(12u16, 16u16), (8, 12), (4, 10), (1, 8)] {
        let mut a = app();
        a.notice = Some(ANNOUNCED_EN.to_string());
        let shown = drawn(&mut a, width, height);
        assert_eq!(shown.len(), height as usize, "{width} rows");
        assert!(
            !shown.iter().any(|row| row.contains('┌')),
            "no box at {width}: {shown:#?}"
        );
    }
}

/// With nothing to say the notice takes no room at all: the frame is the one this
/// build drew before the notice had a box of its own, row for row.
///
/// The three frames are the recorded answer of the start before this change — an
/// empty run at two widths, and a page too narrow for the art at all — so a row
/// that moves here is a row the change moved without meaning to. It is the common
/// case by far: most starts have nothing to announce.
#[test]
fn a_start_with_nothing_to_say_draws_the_frame_it_always_did() {
    let expected: [&[&str]; 3] = [
        // 100x14
        &[
            "",
            "         ▄▀▀          AIVORA CODE",
            "     ▄▄▀▀▀▀▀▄▄   ▄▀   Hello · Kaiyo Shark on watch",
            "   ▄▀▀▀▀▀▀▀▀▀▀▀▀▄▀ ▄  Type /help to list the commands",
            "    ▀▀▀▀▀▀▀▀▀▀▀▀   ▀",
            "      ▀▀▀▀▀▀▀",
            "",
            "",
            "",
            "",
            "────────────────────────────────────────────────────────────────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────────────────────────────────────────────────────────────────",
            "",
        ],
        // 60x12
        &[
            "",
            "         ▄▀▀          AIVORA CODE",
            "     ▄▄▀▀▀▀▀▄▄   ▄▀   Hello · Kaiyo Shark on watch",
            "   ▄▀▀▀▀▀▀▀▀▀▀▀▀▄▀ ▄  Type /help to list the commands",
            "    ▀▀▀▀▀▀▀▀▀▀▀▀   ▀",
            "      ▀▀▀▀▀▀▀",
            "",
            "",
            "────────────────────────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────────────────────────",
            "",
        ],
        // 44x16
        &[
            "",
            "AIVORA CODE",
            "Hello · Kaiyo Shark on watch",
            "Type /help to list the commands",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "────────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────────",
            "",
        ],
    ];
    for ((width, height), want) in [(100u16, 14u16), (60u16, 12u16), (44u16, 16u16)]
        .into_iter()
        .zip(expected)
    {
        let mut a = app();
        assert_eq!(a.notice, None, "nothing to say");
        let shown = drawn(&mut a, width, height);
        assert_eq!(shown.len(), want.len(), "{width}x{height} rows");
        for (row, want) in shown.iter().zip(want) {
            assert_eq!(row, want, "{width}x{height} moved");
        }
    }
}

/// The same announcement in the two languages is two different boxes of the same
/// shape.
///
/// The words travel through the binary's table, so the surface cannot prove what
/// they say — but it can prove that what it was handed is what it drew, that the
/// Vietnamese box is not the English one, and that neither grew a row the banner
/// beside it would have to answer for.
#[test]
fn the_notice_is_drawn_in_the_language_the_run_speaks() {
    let mut en = app_in(Lang::En);
    en.notice = Some(ANNOUNCED_EN.to_string());
    let english = drawn(&mut en, 120, 16);
    let mut vi = app_in(Lang::Vi);
    vi.notice = Some(ANNOUNCED_VI.to_string());
    let vietnamese = drawn(&mut vi, 120, 16);

    let (top, column) = notice_corner(&english);
    let (other, other_column) = notice_corner(&vietnamese);
    assert_eq!(top, other, "the same row in both languages");
    let boxed = |rows: &[String], top: usize, column: usize| -> Vec<String> {
        rows[top..top + 5]
            .iter()
            .map(|row| row.chars().skip(column).take(NOTICE_FRAME).collect())
            .collect()
    };
    let en_box = boxed(&english, top, column);
    let vi_box = boxed(&vietnamese, other, other_column);
    assert_ne!(en_box, vi_box, "the two languages read differently");
    assert!(
        en_box[1].contains("Auto-update is on."),
        "the English box: {en_box:?}"
    );
    assert!(
        vi_box[1].contains("Tự cập nhật đang bật."),
        "the Vietnamese box: {vi_box:?}"
    );
    for row in en_box.iter().chain(vi_box.iter()) {
        assert_eq!(
            row.chars().count(),
            NOTICE_FRAME,
            "the same shape in either language: {row:?}"
        );
    }
}

/// A turn one tool call, so the line under it has a count to name.
fn turn_with_one_call(a: &mut App, session: (u64, u64), turn: (u64, u64)) {
    a.begin_turn();
    a.push_entry(Entry::user("quét dự án"));
    a.push_entry(Entry::Tool {
        name: "read_file".into(),
        detail: "src/main.rs".into(),
        result: Some(ToolResult {
            ok: true,
            text: "fn main() {}".into(),
        }),
    });
    a.push_entry(Entry::Assistant("xong".into()));
    a.tokens_in = session.0;
    a.tokens_out = session.1;
    a.turn_in = turn.0;
    a.turn_out = turn.1;
    a.turn_reported = true;
    a.busy_since = Some(Instant::now() - Duration::from_secs(12));
}

/// A finished turn is closed with one dim line: what this turn spent, what the
/// session has spent, how many calls it ran, and how long it took — the last row
/// of the turn it belongs to rather than a row of the frame.
#[test]
fn a_finished_turn_is_closed_with_what_it_cost() {
    let mut a = app();
    turn_with_one_call(&mut a, (80_000, 6_000), (12_000, 4_000));
    a.close_turn();

    let lines = text(&a, 80);
    assert_eq!(
        lines.last().unwrap(),
        "12k in · 4k out · session 86k · 1 tool call · 12s",
        "the turn's numbers, the session's, the calls and the clock: {lines:?}"
    );
    // One row and no frame around it: it closes the answer above it.
    let above = &lines[lines.len() - 2];
    assert_eq!(above, "xong", "the answer is the row above it: {lines:?}");
    // Dim, which is the note colour the summary's own `· 12s` wears: a number a
    // reader can look at without being spoken to.
    let drawn = a.transcript(80, transcript::PULSE_SOLID);
    let colspan = drawn.lines.last().expect("a row for the turn");
    assert!(
        colspan
            .spans
            .iter()
            .all(|span| span.style.fg == Some(NOTE.color())),
        "the whole row is one quiet colour: {colspan:?}"
    );
}

/// A turn whose provider reported nothing has nothing to draw: silence is not a
/// zero, and a line of zeros would say the run was free.
#[test]
fn a_turn_that_reported_no_usage_is_closed_with_nothing() {
    let mut a = app();
    a.begin_turn();
    a.push_entry(Entry::user("chào"));
    a.push_entry(Entry::Assistant("chào cậu".into()));
    // The clock ran and the session has numbers from turns before this one, and
    // still there is nothing to say about this turn.
    a.busy_since = Some(Instant::now() - Duration::from_secs(9));
    a.tokens_in = 40_000;
    a.tokens_out = 2_000;
    a.close_turn();

    assert!(
        !a.entries
            .iter()
            .any(|entry| matches!(entry, Entry::Spend(_))),
        "no row was added"
    );
    let lines = text(&a, 80);
    assert_eq!(lines.last().unwrap(), "chào cậu", "{lines:?}");
    assert!(
        !lines.iter().any(|line| line.contains("session")),
        "nothing was drawn: {lines:?}"
    );
}

/// The one preference is off in the file, so the page draws no line; and a run
/// that was handed no preference at all has it on, which is what an installation
/// that configured nothing reads.
#[test]
fn a_turn_line_the_reader_turned_off_is_not_drawn() {
    assert!(
        Options::default().turn_line,
        "a surface handed nothing closes a turn with what it cost"
    );

    let mut a = app();
    a.options.turn_line = false;
    turn_with_one_call(&mut a, (80_000, 6_000), (12_000, 4_000));
    a.close_turn();
    let lines = text(&a, 80);
    assert_eq!(
        lines.last().unwrap(),
        "xong",
        "no line under the turn: {lines:?}"
    );

    // And the same turn with the line wanted does draw it: the switch is the only
    // difference between the two frames.
    a.options.turn_line = true;
    a.busy_since = Some(Instant::now() - Duration::from_secs(12));
    a.close_turn();
    let lines = text(&a, 80);
    assert!(
        lines.last().unwrap().starts_with("12k in"),
        "the line is back: {lines:?}"
    );
}
