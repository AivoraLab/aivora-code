//! How the Sessions page fills the screen.
//!
//! Rendering only: it takes the state [`Page`] already holds and paints it into
//! the rect the layout handed it, so no key, no store and no `App` is involved.
//!
//! The page covers the whole screen on top of the transcript, so it repaints
//! every cell of its rect instead of writing into what was there. Every
//! measurement is in display cells rather than characters, because a Vietnamese
//! title is cut with `…` and must never be split inside a glyph.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::sessions::{Column, Page, Row};
use crate::{CYAN, ERR, GROUP, NOTE, PROMPT, RULE, SELECT_BG, SELECT_TEXT, USER_TEXT};

/// The page keeps one blank column on either side, so no glyph of it touches
/// the edge of the terminal.
const MARGIN: u16 = 1;
/// The fewest columns the preview is drawn in — Vibe's `WITH_PREVIEW`. Below
/// this the list needs the room more than the reader needs the preview.
const WITH_PREVIEW: u16 = 80;
/// The fewest columns the folder column is drawn in. It goes before the
/// preview, the way Vibe's page does: a narrow window keeps the facts about the
/// session it is showing and loses the way to filter between them.
const WITH_FOLDERS: u16 = 100;
/// The least room a session name keeps for itself before the muted folder and
/// time earn their space on the same row.
const MIN_NAME: usize = 8;
/// Blank cells between the filter and the legend, and between two foot
/// messages, so neither reads as one sentence.
const GAP: u16 = 4;
/// The title of the page.
const TITLE: &str = "Sessions";
/// The search field before anything is typed into it.
const PLACEHOLDER: &str = " Search sessions";
/// What the list is filtered and sorted by. The other Vibe filters (archived,
/// this folder, gone folders) are not implemented, so they are not printed.
const FILTER: &str = "s sorted by activity";
/// What the glyphs in the list mean. Only the four states this build can tell
/// apart appear: `●` new reply and `◎` waiting-for-you need a store field the
/// binary does not send.
const LEGEND: &str = "○ nothing new · ◉ working · ◐ open elsewhere · ⊗ failed";
/// The keys that work on this page. Archive, rename, collapse, unread and the
/// full key help are not implemented, so they are left out: a footer that lists
/// keys which do nothing is worse than a short footer.
const KEYS: &str = "↑↓ di chuyển · ← thư mục · Enter mở · n phiên mới · / tìm · Esc đóng";
/// Said at the top of the preview when the lease on the session belongs to
/// another live process.
const ELSEWHERE_TOP: &str = "Đang mở ở tiến trình Aivora khác";
/// And again at the foot of the page, where a reader looks after a key did
/// nothing.
const ELSEWHERE_FOOT: &str =
    "Phiên này đang mở ở tiến trình Aivora khác. Đóng ở đó rồi mở lại ở đây.";

/// What the frame painted, so a click can land on a session row.
pub(crate) struct Layout {
    /// Screen rows of the visible sessions, and the index each stands for.
    pub rows: Vec<(u16, usize)>,
}

/// The session this surface is driving, and whether it is driving it now.
///
/// A session is only `◉` while its turn is actually running: an idle session
/// that claimed to be working would contradict the legend on the same page.
pub(crate) struct Here<'a> {
    pub id: &'a str,
    pub busy: bool,
}

/// Draw the page into `area` and report what it painted.
pub(crate) fn draw(
    frame: &mut Frame,
    area: Rect,
    page: &mut Page,
    here: Here<'_>,
    now: i64,
) -> Layout {
    // A frame with no cells has nowhere to put a glyph, and the model still has
    // to be told how tall the list it cannot show would be.
    if area.width == 0 || area.height == 0 {
        page.clamp_to(0);
        return Layout { rows: Vec::new() };
    }

    let plan = Plan::new(area);
    // The model scrolls by the rows the list actually got, so the plan settles
    // the height before a single session is painted. Doing it the other way
    // round would let `top` point past the last row the frame can show.
    page.clamp_to(plan.body.height as usize);

    let rows = paint(frame.buffer_mut(), &plan, page, here, now);
    Layout { rows }
}

/// Where each part of the page goes, worked out once from the frame's rect.
///
/// The chrome is three rows at the top (title, search, filter) and the keys are
/// the last row, so the three columns get what is left between them.
struct Plan {
    /// The page's last row, exclusive.
    bottom: u16,
    title_y: u16,
    search_y: u16,
    filter_y: u16,
    foot_y: u16,
    /// Where the inner width starts and how wide it is, for the chrome rows and
    /// the foot that span all three columns.
    left: u16,
    width: u16,
    /// The three columns below the chrome, minus the ones this width has no
    /// room for.
    body: Rect,
    folders: Option<Rect>,
    list: Rect,
    preview: Option<Rect>,
    /// The columns the vertical rules stand in, one rule between each pair of
    /// columns this width has room for.
    rules: Vec<u16>,
}

impl Plan {
    fn new(area: Rect) -> Plan {
        let bottom = area.y.saturating_add(area.height);
        // Rows are counted from the top even where the frame is too short to
        // hold them; every one of them is checked against `bottom` before it is
        // painted, so a tiny frame simply draws less.
        let title_y = area.y;
        let search_y = area.y.saturating_add(1);
        let filter_y = area.y.saturating_add(2);
        let chrome_end = area.y.saturating_add(3).min(bottom);
        let foot_y = bottom.saturating_sub(1);
        // The body gives way to the keys rather than to the header: a frame one
        // row taller than the chrome keeps its keys, and one that cannot hold
        // both draws no keys instead of writing over the filter line.
        let body_end = foot_y.max(chrome_end);

        let left = area.x.saturating_add(MARGIN);
        let right = area.x.saturating_add(area.width).saturating_sub(MARGIN);
        let width = right.saturating_sub(left);

        let with_preview = area.width >= WITH_PREVIEW;
        let with_folders = area.width >= WITH_FOLDERS;
        // The folder column is a fifth of the page, never so narrow that a
        // project name is one letter and never so wide that it crowds the list.
        let folders_w = if with_folders {
            (width / 5).clamp(12, 24)
        } else {
            0
        };
        // The preview is the other two fifths of what the list does not take:
        // wide enough for a folder path and a line of conversation, while the
        // list keeps the room its names and times need. The lower bound only
        // matters on a page wide enough to have a preview at all.
        let preview_w = if with_preview {
            (width * 2 / 5).max(16)
        } else {
            0
        };
        let rules_w = u16::from(with_folders) + u16::from(with_preview);
        let list_w = width.saturating_sub(folders_w + preview_w + rules_w);

        let body = Rect::new(left, chrome_end, width, body_end.saturating_sub(chrome_end));
        let mut at = left;
        let mut rules = Vec::with_capacity(2);
        let folders = if with_folders {
            let rect = Rect::new(at, body.y, folders_w, body.height);
            at = at.saturating_add(folders_w);
            rules.push(at);
            at = at.saturating_add(1);
            Some(rect)
        } else {
            None
        };
        let list = Rect::new(at, body.y, list_w, body.height);
        at = at.saturating_add(list_w);
        let preview = if with_preview {
            rules.push(at);
            at = at.saturating_add(1);
            Some(Rect::new(at, body.y, preview_w, body.height))
        } else {
            None
        };

        Plan {
            bottom,
            title_y,
            search_y,
            filter_y,
            foot_y,
            left,
            width,
            body,
            folders,
            list,
            preview,
            rules,
        }
    }
}

/// Paint the planned page and return the screen row of every session row it
/// drew, so a click can land on the one under the pointer.
fn paint(
    buf: &mut Buffer,
    plan: &Plan,
    page: &Page,
    here: Here<'_>,
    now: i64,
) -> Vec<(u16, usize)> {
    // The page sits on top of the transcript, so its whole rect is cleared
    // first, margins included: whatever was there must not read as part of this
    // page.
    blank(
        buf,
        Rect::new(
            plan.left.saturating_sub(MARGIN),
            plan.title_y,
            plan.width.saturating_add(MARGIN * 2),
            plan.bottom.saturating_sub(plan.title_y),
        ),
        Style::default(),
    );

    if plan.title_y < plan.bottom {
        let style = ink(CYAN).add_modifier(Modifier::BOLD);
        put(buf, plan.title_y, plan.left, plan.width, TITLE, style);
    }
    if plan.search_y < plan.bottom {
        draw_search(buf, plan.search_y, plan.left, plan.width, page);
    }
    if plan.filter_y < plan.bottom {
        draw_filter(buf, plan.filter_y, plan.left, plan.width);
    }

    // The rules run the height of the body only: a rule through the chrome
    // would cut the title and the search field in half.
    for x in &plan.rules {
        for y in plan.body.top()..plan.body.bottom() {
            put(buf, y, *x, 1, "│", ink(RULE));
        }
    }

    if let Some(rect) = plan.folders {
        draw_folders(buf, rect, page);
    }
    let painted = draw_list(buf, plan.list, page, here, now);
    if let Some(rect) = plan.preview {
        draw_preview(buf, rect, page);
    }
    if plan.foot_y >= plan.body.top() && plan.foot_y < plan.bottom {
        draw_foot(buf, plan.foot_y, plan.left, plan.width, page);
    }
    painted
}

/// The search field: the slash, then either the placeholder, what was typed, or
/// what was typed plus a caret while the field holds the keys.
fn draw_search(buf: &mut Buffer, y: u16, x: u16, width: u16, page: &Page) {
    put(buf, y, x, width, "/", ink(PROMPT));
    let field_x = x.saturating_add(1);
    let field_w = width.saturating_sub(1);
    // The space after the slash belongs to the field, so the query starts where
    // the placeholder starts and the caret sits right after the last character.
    let (text, style) = if page.query().is_empty() && !page.searching() {
        (PLACEHOLDER.to_string(), ink(NOTE))
    } else {
        (format!(" {}", page.query()), ink(USER_TEXT))
    };
    let drawn = fit(&text, field_w as usize);
    let used = drawn.width() as u16;
    put(buf, y, field_x, field_w, &drawn, style);
    if page.searching() {
        // The caret says the field is live, and it is gone the moment the keys
        // go back to the list.
        let caret_x = field_x.saturating_add(used);
        put(
            buf,
            y,
            caret_x,
            field_w.saturating_sub(used),
            "▌",
            ink(CYAN),
        );
    }
}

/// The filter line and the legend of what the glyphs in the list mean.
fn draw_filter(buf: &mut Buffer, y: u16, x: u16, width: u16) {
    put(buf, y, x, width, FILTER, ink(NOTE));
    let at = x.saturating_add(FILTER.width() as u16 + GAP);
    put(
        buf,
        y,
        at,
        width.saturating_sub(FILTER.width() as u16 + GAP),
        LEGEND,
        ink(GROUP),
    );
}

/// The folder column: `All` and every project with its count, the chosen row
/// marked with `›`.
fn draw_folders(buf: &mut Buffer, rect: Rect, page: &Page) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let width = rect.width as usize;
    // The keys being here is what makes the marker bright; while they are on
    // the list the chosen folder still shows, so the reader can see what the
    // list is filtered to.
    let live = page.column() == Column::Folders;
    for (at, folder) in page.folders().iter().enumerate() {
        if at >= rect.height as usize {
            break;
        }
        let y = rect.y.saturating_add(at as u16);
        let chosen = at == page.folder_at();
        if chosen {
            let marker = if live {
                ink(CYAN)
            } else {
                ink(GROUP).add_modifier(Modifier::DIM)
            };
            put(buf, y, rect.x, 1, "›", marker);
        }
        // The count is right-aligned against the rule, and the name takes what
        // is left: a long project name gives way, the number never does.
        let count = folder.count.to_string();
        let count_w = count.width();
        if width <= count_w {
            put(buf, y, rect.x, rect.width, &count, ink(GROUP));
            continue;
        }
        let label_w = width - count_w - 1;
        let label_style = if chosen {
            if live {
                ink(SELECT_TEXT)
            } else {
                ink(GROUP)
            }
        } else {
            ink(NOTE)
        };
        let label = fit(&folder.label, label_w);
        put(
            buf,
            y,
            rect.x.saturating_add(2),
            label_w as u16,
            &label,
            label_style,
        );
        let count_x = rect.x.saturating_add(width.saturating_sub(count_w) as u16);
        put(buf, y, count_x, count_w as u16, &count, ink(GROUP));
    }
}

/// The session list: one row per visible session from `page.top()`, the
/// selected one painted as a band across the column.
fn draw_list(
    buf: &mut Buffer,
    rect: Rect,
    page: &Page,
    here: Here<'_>,
    now: i64,
) -> Vec<(u16, usize)> {
    let mut painted = Vec::new();
    if rect.width == 0 || rect.height == 0 {
        return painted;
    }
    let width = rect.width as usize;
    let visible = page.visible();
    for offset in 0..rect.height as usize {
        let index = page.top() + offset;
        let Some(row) = visible.get(index) else {
            break;
        };
        let y = rect.y.saturating_add(offset as u16);
        let picked = index == page.selected();
        if picked {
            // The band covers the whole column rather than the words, so the
            // chosen row does not read as a ragged edge.
            let band = Rect::new(rect.x, y, rect.width, 1);
            blank(buf, band, ink(SELECT_TEXT).bg(SELECT_BG.color()));
        }
        // The session this process is driving is working exactly while its
        // turn runs: the store only learns about a turn when one lands, and an
        // idle session that claimed to be working would be a lie the legend
        // itself contradicts.
        let glyph = if row.id == here.id && here.busy {
            '◉'
        } else {
            row.glyph()
        };
        let glyph_style = if picked {
            glyph_ink(glyph).bg(SELECT_BG.color())
        } else {
            glyph_ink(glyph)
        };
        put(buf, y, rect.x, 1, &glyph.to_string(), glyph_style);

        // Everything to the right of the glyph and its space.
        let room = width.saturating_sub(2);
        if room == 0 {
            painted.push((y, index));
            continue;
        }
        let (tail, tail_w) = pick_tail(&tail_of(row, now), &time_of(row, now), room);
        let show_tail = tail_w > 0;
        let name_w = if show_tail { room - tail_w - 1 } else { room };
        let text_style = if picked {
            ink(SELECT_TEXT).bg(SELECT_BG.color())
        } else {
            ink(USER_TEXT)
        };
        let name = fit(row.name(), name_w);
        put(
            buf,
            y,
            rect.x.saturating_add(2),
            name_w as u16,
            &name,
            text_style,
        );
        if show_tail {
            // The folder and the time sit against the rule, so the eye can run
            // down one column of times instead of hunting for each row's.
            let muted = if picked {
                ink(SELECT_TEXT)
                    .bg(SELECT_BG.color())
                    .add_modifier(Modifier::DIM)
            } else {
                ink(NOTE)
            };
            let tail_x = rect.x.saturating_add((2 + name_w + 1) as u16);
            put(buf, y, tail_x, tail_w as u16, &tail, muted);
        }
        painted.push((y, index));
    }
    painted
}

/// The right-hand column: who the session is, then the stored conversation.
fn draw_preview(buf: &mut Buffer, rect: Rect, page: &Page) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let row = page.selected_row();
    let open_elsewhere = row.is_some_and(|row| row.open_elsewhere.is_some());
    let mut y = rect.y;

    if open_elsewhere && y < rect.bottom() {
        // Above the name, because it changes what the reader can do with the
        // session they are looking at, not something about it.
        put(buf, y, rect.x, rect.width, ELSEWHERE_TOP, ink(PROMPT));
        y = y.saturating_add(1);
    }

    let name = match (row, page.preview()) {
        (Some(row), _) => row.name().to_string(),
        (None, Some(preview)) => preview.id.clone(),
        (None, None) => String::new(),
    };
    if y < rect.bottom() {
        let style = ink(CYAN).add_modifier(Modifier::BOLD);
        put(buf, y, rect.x, rect.width, &name, style);
        y = y.saturating_add(1);
    }

    let Some(preview) = page.preview() else {
        return;
    };
    let width = rect.width as usize;
    // Labels share one width so the values start on the same column: a column
    // of facts is read by comparing values, which needs them to line up.
    let label_w = preview
        .facts
        .iter()
        .map(|(label, _)| label.width())
        .max()
        .unwrap_or(0);
    for (label, value) in &preview.facts {
        if y >= rect.bottom() {
            return;
        }
        let padded = format!(
            "{label}{}",
            " ".repeat(label_w.saturating_sub(label.width()))
        );
        put(buf, y, rect.x, label_w as u16, &padded, ink(NOTE));
        let value_x = rect.x.saturating_add((label_w + 2) as u16);
        let value_w = width.saturating_sub(label_w + 2);
        put(buf, y, value_x, value_w as u16, value, ink(USER_TEXT));
        y = y.saturating_add(1);
    }

    if y < rect.bottom() {
        // The rule keeps the facts from reading as the first line of the
        // conversation underneath them.
        let rule = "─".repeat(width);
        put(buf, y, rect.x, rect.width, &rule, ink(RULE));
        y = y.saturating_add(1);
    }

    for line in preview.lines.iter().skip(page.preview_top()) {
        if y >= rect.bottom() {
            break;
        }
        // One stored line is one screen row: wrapping would change the count
        // that `preview_top` scrolls by, so a long line is cut with `…`
        // instead.
        let text = fit(line, width);
        put(buf, y, rect.x, rect.width, &text, ink(USER_TEXT));
        y = y.saturating_add(1);
    }
}

/// The last row: what went wrong or what the binary answered, then the keys.
fn draw_foot(buf: &mut Buffer, y: u16, x: u16, width: u16, page: &Page) {
    let open_elsewhere = page
        .selected_row()
        .is_some_and(|row| row.open_elsewhere.is_some());
    let mut pieces: Vec<(&str, Style)> = Vec::with_capacity(3);
    if let Some(notice) = page.notice() {
        pieces.push((notice, ink(PROMPT)));
    }
    if open_elsewhere {
        // Repeating the preview's warning here is what the reader sees after
        // pressing Enter on a session another process holds.
        pieces.push((ELSEWHERE_FOOT, ink(PROMPT)));
    }
    pieces.push((KEYS, ink(GROUP)));

    let mut at = x;
    let mut room = width;
    for (index, (text, style)) in pieces.iter().enumerate() {
        if room == 0 {
            break;
        }
        let gap = if index == 0 { 0 } else { GAP };
        room = room.saturating_sub(gap);
        at = at.saturating_add(gap);
        let drawn = fit(text, room as usize);
        let used = drawn.width() as u16;
        put(buf, y, at, room, &drawn, *style);
        at = at.saturating_add(used);
        room = room.saturating_sub(used);
    }
}

/// The colour of a glyph in the list: the state the row is in, in the page's own
/// palette rather than a colour invented for it.
fn glyph_ink(glyph: char) -> Style {
    match glyph {
        '◉' => ink(CYAN),
        '◐' => ink(PROMPT),
        '⊗' => ink(ERR),
        _ => ink(NOTE),
    }
}

/// A foreground from the crate's palette, with the background left alone.
fn ink(colour: crate::Rgb) -> Style {
    Style::default().fg(colour.color())
}

/// The longest muted tail that still leaves `MIN_NAME` cells for the name: the
/// folder and the time, the time alone on a narrow list, or nothing at all. A
/// session is recognised by its name, so the name is what never gives way.
fn pick_tail(full: &str, time: &str, room: usize) -> (String, usize) {
    for candidate in [full, time] {
        let width = candidate.width();
        if width > 0 && room >= width + 1 + MIN_NAME {
            return (candidate.to_string(), width);
        }
    }
    (String::new(), 0)
}

/// The muted half of a session row: which project it is in and how long ago it
/// was last written. A part the store never recorded is left out rather than
/// printed as a gap or as a made-up number.
fn tail_of(row: &Row, now: i64) -> String {
    [row.folder(), time_of(row, now)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<String>>()
        .join(" · ")
}

/// How long ago the session was last written, or nothing when the store never
/// dated it.
fn time_of(row: &Row, now: i64) -> String {
    if row.updated > 0 {
        relative(row.updated, now)
    } else {
        String::new()
    }
}

/// How long ago a session was written, in the one unit the list has room for.
fn relative(updated: i64, now: i64) -> String {
    // A clock behind ours is not a future session; it is the same second seen
    // from two sides.
    let seconds = now.saturating_sub(updated).max(0);
    if seconds < 60 {
        return "just now".to_string();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    if days < 7 {
        return format!("{days}d ago");
    }
    format!("{}w ago", days / 7)
}

/// `text` cut to `cells` display cells, ending in `…` when anything was lost.
fn fit(text: &str, cells: usize) -> String {
    if cells == 0 {
        return String::new();
    }
    if text.width() <= cells {
        return text.to_string();
    }
    // One cell belongs to the ellipsis, so the text keeps the rest.
    let budget = cells - 1;
    let mut out = String::with_capacity(text.len());
    let mut used = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if used + width > budget {
            break;
        }
        used += width;
        out.push(ch);
    }
    out.push('…');
    out
}

/// Write `text` at `x` on `y`, cut to `width` cells, never past the edge of the
/// buffer it is drawn into.
fn put(buf: &mut Buffer, y: u16, x: u16, width: u16, text: &str, style: Style) {
    if width == 0 || text.is_empty() || y >= buf.area.bottom() {
        return;
    }
    let room = width.min(buf.area.right().saturating_sub(x));
    if room == 0 {
        return;
    }
    let clipped = fit(text, room as usize);
    buf.set_stringn(x, y, clipped, room as usize, style);
}

/// Clear `area` to blank cells in `style`. The cells are reset rather than
/// painted over, so nothing of the transcript shows through a colour the page
/// did not ask for.
fn blank(buf: &mut Buffer, area: Rect, style: Style) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            cell.reset();
            cell.set_style(style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{Preview, State};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    /// The clock every test draws against: a real second since the epoch, so
    /// the sessions a test dates days and weeks back are still in the past.
    const NOW: i64 = 1_760_000_000;

    fn row(id: &str, title: &str, cwd: &str, updated: i64) -> Row {
        Row {
            id: id.to_string(),
            title: title.to_string(),
            cwd: cwd.to_string(),
            updated,
            ..Row::default()
        }
    }

    /// Eight sessions over four projects, one per relative-time scale, so a
    /// test can tell a row apart by its name alone.
    fn registry() -> Vec<Row> {
        vec![
            row("s1", "quét dự án", "/d/Kaiyo/Project/aivora-code", NOW),
            row(
                "s2",
                "sửa footer",
                "/d/Kaiyo/Project/aivora-code",
                NOW - 5 * 60,
            ),
            row(
                "s3",
                "thử router",
                "/d/Kaiyo/Project/aivora-router",
                NOW - 3 * 3600,
            ),
            row(
                "s4",
                "bot zalo",
                "/d/Kaiyo/Project/zalo-bot-js",
                NOW - 3 * 86_400,
            ),
            row(
                "s5",
                "vá lỗi lease",
                "/d/Kaiyo/Project/aivora-router",
                NOW - 8 * 86_400,
            ),
            row(
                "s6",
                "ghi chú",
                "/d/Kaiyo/Project/test-aivora",
                NOW - 15 * 86_400,
            ),
            row(
                "s7",
                "thêm phím",
                "/d/Kaiyo/Project/aivora-code",
                NOW - 90 * 60,
            ),
            row("s8", "xoá nhánh", "/d/Kaiyo/Project/test-aivora", NOW - 20),
        ]
    }

    /// The page drawn into a fixed-size frame, with the map it returned.
    fn render(
        page: &mut Page,
        width: u16,
        height: u16,
        current: &str,
        now: i64,
    ) -> (Terminal<TestBackend>, Layout) {
        render_live(page, width, height, current, false, now)
    }

    /// The same, saying whether a turn is running in the current session.
    fn render_live(
        page: &mut Page,
        width: u16,
        height: u16,
        current: &str,
        busy: bool,
        now: i64,
    ) -> (Terminal<TestBackend>, Layout) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        let mut layout = Layout { rows: Vec::new() };
        terminal
            .draw(|frame| {
                let area = frame.area();
                layout = draw(frame, area, page, Here { id: current, busy }, now);
            })
            .expect("draw");
        (terminal, layout)
    }

    /// The screen as rows of glyphs with the trailing blanks trimmed, the way a
    /// reader's eye sees it.
    fn screen(terminal: &Terminal<TestBackend>) -> Vec<String> {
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

    /// One span of one row as cells, so a test can talk about a single column
    /// without counting characters. The span stops at the edge of the buffer,
    /// the way the page itself does.
    fn cells(terminal: &Terminal<TestBackend>, x: u16, y: u16, width: u16) -> String {
        let buffer = terminal.backend().buffer();
        let room = width.min(buffer.area.width.saturating_sub(x));
        (x..x.saturating_add(room))
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    /// The style the frame left on one cell, for the places where colour is the
    /// only thing that tells two rows apart.
    fn style_at(terminal: &Terminal<TestBackend>, x: u16, y: u16) -> Style {
        terminal.backend().buffer()[(x, y)].style()
    }

    /// Where the vertical rules stand on one row.
    fn rule_columns(terminal: &Terminal<TestBackend>, y: u16) -> Vec<u16> {
        let width = terminal.backend().buffer().area.width;
        (0..width)
            .filter(|x| cells(terminal, *x, y, 1) == "│")
            .collect()
    }

    /// A preview of one session, the way the binary sends it.
    fn preview(id: &str, model: &str, lines: &[&str]) -> Preview {
        Preview {
            id: id.to_string(),
            facts: vec![
                (
                    "Folder".to_string(),
                    "/d/Kaiyo/Project/aivora-code".to_string(),
                ),
                ("Model".to_string(), model.to_string()),
            ],
            lines: lines.iter().map(|line| line.to_string()).collect(),
        }
    }

    /// The page is three columns with a rule between each pair, the title and
    /// the search field above them and the keys below: the whole screen, filled.
    #[test]
    fn the_three_columns_stand_apart_with_a_rule_between_them() {
        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);

        assert!(rows[0].trim_start().starts_with("Sessions"), "{rows:?}");
        assert!(
            rows[1].trim_start().starts_with("/ Search sessions"),
            "{rows:?}"
        );
        assert!(rows[2].contains("s sorted by activity"), "{rows:?}");
        assert!(
            rows[2].contains("○ nothing new"),
            "the legend is on the same line"
        );
        assert!(rows[2].contains("⊗ failed"), "{rows:?}");
        assert!(
            rows[29].contains("Esc đóng"),
            "the keys are the last row: {rows:?}"
        );

        // Three columns means two rules, each in the rule colour.
        let rules = rule_columns(&terminal, 4);
        assert_eq!(rules.len(), 2, "two rules split three columns: {rules:?}");
        for x in &rules {
            assert_eq!(style_at(&terminal, *x, 4).fg, Some(RULE.color()));
        }

        // The left column: `All` with the whole count, then each project.
        let left = cells(&terminal, 1, 3, rules[0] - 1);
        assert!(left.contains("All"), "{left:?}");
        assert_eq!(
            cells(&terminal, rules[0] - 1, 3, 1),
            "8",
            "counts are right-aligned"
        );
        let folders = [4u16, 5, 6, 7]
            .iter()
            .map(|y| cells(&terminal, 1, *y, rules[0] - 1))
            .collect::<Vec<String>>();
        assert!(folders[0].contains("aivora-code"), "{folders:?}");
        assert!(folders[1].contains("aivora-router"), "{folders:?}");
        assert!(folders[2].contains("test-aivora"), "{folders:?}");
        assert!(folders[3].contains("zalo-bot-js"), "{folders:?}");
        assert_eq!(
            cells(&terminal, rules[0] - 1, 4, 1),
            "3",
            "three sessions in aivora-code"
        );

        // The middle column: the newest first, with its folder and time.
        let list = cells(&terminal, rules[0] + 1, 3, rules[1] - rules[0] - 1);
        assert!(list.contains("quét dự án"), "{list:?}");
        assert!(list.contains("aivora-code"), "{list:?}");
        assert!(list.contains("just now"), "{list:?}");

        // The right column names the selected session even before the binary
        // has sent its preview.
        let right = cells(&terminal, rules[1] + 1, 3, 118 - rules[1]);
        assert!(right.contains("quét dự án"), "{right:?}");

        // The margins are cleared rather than written into: the first and last
        // columns of the page are blank, not inherited from the transcript.
        assert_eq!(cells(&terminal, 0, 12, 1), " ");
        assert_eq!(cells(&terminal, 119, 12, 1), " ");
    }

    /// The chosen folder carries `›`, bright while the keys are in that column
    /// and dim once they are on the list.
    #[test]
    fn the_chosen_folder_keeps_its_marker_when_the_keys_leave() {
        let mut page = Page::new(registry(), "s1");
        page.to_folders();
        page.step(1);
        let (terminal, _) = render_live(&mut page, 120, 30, "s1", true, NOW);
        let rules = rule_columns(&terminal, 4);
        assert_eq!(
            cells(&terminal, 1, 4, 1),
            "›",
            "the chosen folder is marked"
        );
        assert_eq!(cells(&terminal, 1, 3, 1), " ", "All is not the chosen one");
        let live = style_at(&terminal, 1, 4);
        assert_eq!(live.fg, Some(CYAN.color()), "bright with the keys here");
        assert!(!live.add_modifier.contains(Modifier::DIM));

        // Choosing the folder moves the keys to the list, and the marker stays
        // as a dimmer statement of what the list is filtered to.
        page.enter_folder();
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        assert_eq!(page.column(), Column::Sessions);
        assert_eq!(cells(&terminal, 1, 4, 1), "›", "still marked");
        let dim = style_at(&terminal, 1, 4);
        assert!(
            dim.add_modifier.contains(Modifier::DIM),
            "but no longer live"
        );
        assert!(cells(&terminal, rules[0] + 1, 3, 40).contains("quét dự án"));
    }

    /// The row the model calls selected is the one painted as a band, and the
    /// list starts where `top` says.
    #[test]
    fn the_selected_row_is_the_painted_one_and_the_list_follows_top() {
        let mut page = Page::new(registry(), "s1");
        // Four list rows: the body of a twelve-row frame.
        let (terminal, layout) = render(&mut page, 120, 8, "s1", NOW);
        let rules = rule_columns(&terminal, 3);
        let list_x = rules[0] + 1;
        let band = style_at(&terminal, list_x, 3);
        assert_eq!(band.bg, Some(SELECT_BG.color()), "s1 is the band");
        assert_eq!(
            band.fg,
            Some(NOTE.color()),
            "an idle session's glyph is muted, band or no band"
        );
        // A working one keeps its own colour through the selection.
        let mut busy = Page::new(registry(), "s1");
        let (terminal, _) = render_live(&mut busy, 120, 8, "s1", true, NOW);
        let rules = rule_columns(&terminal, 3);
        assert_eq!(
            style_at(&terminal, rules[0] + 1, 3).fg,
            Some(CYAN.color()),
            "a running turn stays cyan through the band"
        );
        assert_eq!(
            style_at(&terminal, list_x + 4, 3).fg,
            Some(SELECT_TEXT.color()),
            "the name is painted in the selected text colour"
        );
        assert_ne!(
            style_at(&terminal, list_x, 4).bg,
            Some(SELECT_BG.color()),
            "and s2 is not"
        );
        assert_eq!(layout.rows, vec![(3, 0), (4, 1), (5, 2), (6, 3)]);

        // Moving five rows down scrolls the window so the selection stays in it.
        page.step(5);
        assert_eq!(page.top(), 2, "the window moved down");
        let (terminal, layout) = render(&mut page, 120, 8, "s1", NOW);
        assert_eq!(layout.rows, vec![(3, 2), (4, 3), (5, 4), (6, 5)]);
        assert_ne!(
            style_at(&terminal, list_x, 3).bg,
            Some(SELECT_BG.color()),
            "the band moved with the selection"
        );
        assert_eq!(
            style_at(&terminal, list_x, 6).bg,
            Some(SELECT_BG.color()),
            "the last painted row is the selected one"
        );
        assert!(
            cells(&terminal, list_x, 3, 40).contains("thử router"),
            "the list starts at the model's top"
        );
    }

    /// The search line shows what was typed, and the caret only while the field
    /// is live.
    #[test]
    fn the_search_line_shows_the_query_and_the_caret_only_while_searching() {
        let mut page = Page::new(registry(), "s1");
        page.begin_search();
        for ch in "router".chars() {
            page.type_search(ch);
        }
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);
        assert!(rows[1].trim_start().starts_with("/ router▌"), "{rows:?}");

        // Leaving the field keeps what it found but drops the caret.
        page.end_search();
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);
        assert!(rows[1].trim_start().starts_with("/ router"), "{rows:?}");
        assert!(
            !rows[1].contains('▌'),
            "no caret once the keys are back: {rows:?}"
        );
        // `router` matches one name and one folder, and leaving the field does
        // not put the other six sessions back.
        assert_eq!(
            page.visible().len(),
            2,
            "the search still narrows the list while it is only kept"
        );
    }

    /// Moving to another session changes both halves of the preview, so the
    /// right column never describes the row above the selected one.
    #[test]
    fn moving_to_another_session_changes_the_preview() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "deepseek-v4-flash",
            &["dòng một", "dòng hai"],
        ));
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let right_x = rules[1] + 1;
        let right_w = 118 - rules[1];
        let right = [3u16, 4, 5, 6, 7, 8]
            .iter()
            .map(|y| cells(&terminal, right_x, *y, right_w))
            .collect::<String>();
        assert!(right.contains("quét dự án"), "{right:?}");
        assert!(right.contains("Folder"), "{right:?}");
        assert!(right.contains("deepseek-v4-flash"), "{right:?}");
        assert!(right.contains("dòng một"), "{right:?}");

        page.step(1);
        page.set_preview(preview("s2", "glm-5", &["đoạn khác"]));
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let right = cells(&terminal, right_x, 3, right_w)
            + &cells(&terminal, right_x, 4, right_w)
            + &cells(&terminal, right_x, 5, right_w)
            + &cells(&terminal, right_x, 6, right_w)
            + &cells(&terminal, right_x, 7, right_w);
        assert!(
            right.contains("sửa footer"),
            "the name followed the cursor: {right:?}"
        );
        assert!(right.contains("glm-5"), "{right:?}");
        assert!(right.contains("đoạn khác"), "{right:?}");
        assert!(
            !right.contains("deepseek-v4-flash"),
            "the old facts are gone: {right:?}"
        );
        assert!(
            !right.contains("dòng một"),
            "and so are the old lines: {right:?}"
        );
    }

    /// The session this process drives is `◉` whatever the store wrote, one held
    /// by another process is `◐`, and that one says so twice.
    #[test]
    fn the_current_session_is_working_and_one_open_elsewhere_says_so_twice() {
        let mut rows = registry();
        // The store's last write says the current session failed, and the view
        // overrides it: the turn on screen is the truth about it.
        rows[0].state = State::Failed;
        rows[1].state = State::Failed;
        rows[3].open_elsewhere = Some(4242);
        let mut page = Page::new(rows, "s1");

        let (terminal, _) = render_live(&mut page, 120, 30, "s1", true, NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;
        assert_eq!(
            cells(&terminal, list_x, 3, 1),
            "◉",
            "the current session, while its turn runs"
        );
        assert_eq!(cells(&terminal, list_x, 4, 1), "⊗", "a failed one");
        assert_eq!(cells(&terminal, list_x, 6, 1), "◐", "one open elsewhere");
        assert_eq!(cells(&terminal, list_x, 5, 1), "○", "nothing new");

        // No turn running here any more: the store's last write speaks, and an
        // idle session is not called working.
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        assert_eq!(
            cells(&terminal, rules[0] + 1, 3, 1),
            "⊗",
            "an idle current session shows what the store recorded"
        );

        // The session another process holds says so above its preview and again
        // at the foot of the page.
        page.step(3);
        let (terminal, _) = render_live(&mut page, 120, 30, "s1", true, NOW);
        let rows = screen(&terminal);
        assert!(rows[3].contains("Đang mở ở tiến trình Aivora khác"));
        let foot = cells(&terminal, 1, 29, 118);
        assert!(foot.contains(ELSEWHERE_FOOT), "{foot:?}");
        assert!(
            foot.contains("↑↓ di chuyển"),
            "the keys still follow it: {foot:?}"
        );
        let right = cells(&terminal, rules[1] + 1, 3, 118 - rules[1]);
        assert!(
            right.contains(ELSEWHERE_TOP),
            "the preview leads with it: {right:?}"
        );
    }

    /// Every scale the list prints, and the same second reading as now.
    #[test]
    fn the_relative_time_covers_every_scale_the_list_prints() {
        assert_eq!(relative(NOW, NOW), "just now", "the same second is now");
        assert_eq!(relative(NOW - 59, NOW), "just now", "a minute is not up");
        assert_eq!(relative(NOW - 30, NOW), "just now");
        assert_eq!(relative(NOW + 30, NOW), "just now", "a clock behind ours");
        assert_eq!(relative(NOW - 60, NOW), "1m ago");
        assert_eq!(relative(NOW - 5 * 60, NOW), "5m ago");
        assert_eq!(relative(NOW - 3600, NOW), "1h ago");
        assert_eq!(relative(NOW - 3 * 3600, NOW), "3h ago");
        assert_eq!(relative(NOW - 86_400, NOW), "1d ago");
        assert_eq!(relative(NOW - 3 * 86_400, NOW), "3d ago");
        assert_eq!(relative(NOW - 7 * 86_400, NOW), "1w ago");
        assert_eq!(relative(NOW - 15 * 86_400, NOW), "2w ago");

        // And the list paints those words, not a raw count.
        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_w = rules[1] - rules[0] - 1;
        assert!(cells(&terminal, rules[0] + 1, 4, list_w).contains("5m ago"));
        assert!(cells(&terminal, rules[0] + 1, 5, list_w).contains("3h ago"));
        assert!(cells(&terminal, rules[0] + 1, 6, list_w).contains("3d ago"));
        assert!(cells(&terminal, rules[0] + 1, 7, list_w).contains("1w ago"));
        // A session the store never dated shows its folder and no time at all,
        // rather than a number nobody recorded.
        let mut undated = registry();
        undated[1].updated = 0;
        let mut page = Page::new(undated, "s1");
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        assert!(!cells(&terminal, rules[0] + 1, 4, list_w).contains("ago"));
    }

    /// The page gives up the folder column first, at 99 columns, then the
    /// preview at 79 — Vibe's order, so a page that is merely narrow keeps the
    /// facts and loses the way to filter — and never panics on what is left.
    #[test]
    fn the_page_drops_the_folders_before_the_preview_as_the_window_narrows() {
        for (width, with_preview, with_folders) in [
            (120u16, true, true),
            (100, true, true),
            (99, true, false),
            (80, true, false),
            (79, false, false),
            (40, false, false),
            (1, false, false),
        ] {
            let mut page = Page::new(registry(), "s1");
            page.set_preview(preview("s1", "deepseek-v4-flash", &["dòng một"]));
            let (terminal, layout) = render(&mut page, width, 12, "s1", NOW);
            let rows = screen(&terminal);
            assert_eq!(
                rows.iter().any(|row| row.contains("deepseek-v4-flash")),
                with_preview,
                "preview at {width} columns"
            );
            assert_eq!(
                rows.iter().any(|row| row.contains("All")),
                with_folders,
                "folders at {width} columns"
            );
            // Whatever is left, the list draws what it has room for and says
            // where those rows are. One column of page has no list column at
            // all, so nothing is painted there to click on.
            let painted = layout.rows.len();
            let expected = if width > 2 {
                page.visible().len().min(8)
            } else {
                0
            };
            assert_eq!(painted, expected, "list rows at {width} columns");
        }
    }

    /// A frame with no room for a page still draws, and a page with no sessions
    /// still has its columns.
    #[test]
    fn a_degenerate_frame_and_an_empty_page_still_draw() {
        let mut empty = Page::new(Vec::new(), "");
        for (width, height) in [(1u16, 1u16), (1, 30), (3, 3), (120, 1), (120, 4)] {
            let (terminal, layout) = render(&mut empty, width, height, "", NOW);
            assert!(layout.rows.is_empty(), "{width}x{height} paints no rows");
            assert_eq!(screen(&terminal).len(), height as usize);
        }

        // An empty page at full size: the chrome, the columns and no sessions.
        let (terminal, layout) = render(&mut empty, 120, 30, "", NOW);
        let rows = screen(&terminal);
        assert!(rows[0].trim_start().starts_with("Sessions"));
        assert!(rows[3].contains("All"), "{rows:?}");
        assert!(layout.rows.is_empty());

        // A preview the binary sent with no lines and no facts still owns the
        // column: it draws whatever it has and stops, rather than reaching for
        // a line that is not there.
        empty.set_preview(Preview {
            id: "s9".to_string(),
            facts: Vec::new(),
            lines: Vec::new(),
        });
        let (terminal, _) = render(&mut empty, 120, 30, "", NOW);
        let rows = screen(&terminal);
        assert!(rows[3].contains("s9"), "{rows:?}");
    }

    /// The returned map is what a click needs: one entry per painted row, and
    /// the index each row stands for in `visible()`.
    #[test]
    fn the_painted_rows_map_back_to_the_visible_sessions() {
        let mut page = Page::new(registry(), "s1");
        let (terminal, layout) = render(&mut page, 120, 8, "s1", NOW);
        let rules = rule_columns(&terminal, 3);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;
        let visible = page.visible();
        assert_eq!(layout.rows.len(), 4, "four list rows at eight tall");
        for (y, index) in &layout.rows {
            let name = visible[*index].name();
            assert!(
                cells(&terminal, list_x, *y, list_w).contains(name),
                "row {y} should hold {name}"
            );
        }

        // Past the last session the map stops with the list instead of naming
        // rows that were never painted.
        let mut page = Page::new(registry()[..2].to_vec(), "s1");
        let (_, layout) = render(&mut page, 120, 8, "s1", NOW);
        assert_eq!(layout.rows, vec![(3, 0), (4, 1)]);
    }
}
