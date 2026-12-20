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

use crate::sessions::{Attention, Column, Kind, ListLine, Page, PreviewRow, Row, Sort};
use crate::{
    ASSIST_TEXT, CYAN, ERR, GROUP, NOTE, PROMPT, RULE, SELECT_BG, SELECT_TEXT, TOOL_DETAIL,
    USER_TEXT,
};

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
/// Blank cells between two foot messages, so neither reads as one sentence.
const GAP: u16 = 4;
/// The title of the page.
const TITLE: &str = "Sessions";
/// The search field before anything is typed into it.
const PLACEHOLDER: &str = " Search sessions";
/// What stands between two filters on the line under the search.
const FILTER_SEP: &str = " · ";
/// The mark on the row of the session this process is driving. It is not one of
/// the state glyphs, so it reads as "you are here" rather than as a state.
const MARK: &str = "▸";
/// The cells the state glyph and its space take at the start of a session row.
const LEAD: u16 = 2;
/// The cells the mark and its space take. The slot is kept on every row, so no
/// name starts in a different column from its neighbours'.
const MARK_W: u16 = 2;
/// The mark before the reader's own line in the preview, in the colour the
/// composer uses for its prompt: the same mark in the same tone is what makes a
/// stored prompt read as a prompt here.
const USER_MARK: &str = "> ";
/// How far a step or a note is indented. A step is detail of the turn above it
/// rather than words of its own, so it sits under them and not beside them.
const STEP_INDENT: &str = "  ";
/// The keys that work while the list has them. Archive, rename, collapse,
/// unread and the full key help are not implemented, so they are left out: a
/// footer that lists keys which do nothing is worse than a short footer.
const KEYS: &str =
    "↑↓ di chuyển · ← thư mục · Enter mở · n phiên mới · / tìm · s . c g bộ lọc · Esc đóng";
/// And the keys that work while the search field does. Naming the list's keys
/// here would be a promise the page cannot keep: they do nothing until the
/// field gives them back.
const KEYS_SEARCH: &str = "↑↓ di chuyển · →/Enter mở · Esc rời ô tìm";
/// Said at the foot of the page when the lease on the session belongs to
/// another live process, where a reader looks after a key did nothing.
const ELSEWHERE_FOOT: &str =
    "Phiên này đang mở ở tiến trình Aivora khác. Đóng ở đó rồi mở lại ở đây.";

/// What the frame painted, so a click can land on a folder or a session.
pub(crate) struct Layout {
    /// Screen rows of the painted sessions, and the index into `visible()` each
    /// stands for. A group's header is not a row: nothing opens from it.
    pub rows: Vec<(u16, usize)>,
    /// Screen rows of the folder column, and the index into `folders()` each
    /// stands for.
    pub folders: Vec<(u16, usize)>,
    /// The rect the folder column occupied, empty when this width had no room
    /// for it. The columns share screen rows, so a click is placed by its
    /// column before its row is looked up.
    pub folders_area: Rect,
    /// The rect the session list occupied.
    pub list: Rect,
    /// The rect the preview column occupied, empty when this width had no room
    /// for it.
    pub preview: Rect,
    /// The rect the conversation rows of the preview occupy, empty when this
    /// width had no room for the column. The name, the status, the facts and
    /// the rule are above it, so a click inside it can be turned back into the
    /// drawn row it stands for by counting from its first screen row.
    pub preview_text: Rect,
}

impl Layout {
    /// Nothing painted: a frame with no cells to paint into.
    fn empty() -> Layout {
        Layout {
            rows: Vec::new(),
            folders: Vec::new(),
            folders_area: Rect::new(0, 0, 0, 0),
            list: Rect::new(0, 0, 0, 0),
            preview: Rect::new(0, 0, 0, 0),
            preview_text: Rect::new(0, 0, 0, 0),
        }
    }
}

/// The session this surface is driving, and whether it is driving it now.
///
/// A session is only `◉` while its turn is actually running: an idle session
/// that claimed to be working would contradict the store the same page reads.
#[derive(Clone, Copy)]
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
        return Layout::empty();
    }

    let plan = Plan::new(area);
    // The model scrolls by the lines the list actually got, so the plan settles
    // the height before a single line is painted. Doing it the other way round
    // would let `top` point past the last line the frame can show.
    page.clamp_to(plan.body.height as usize);

    let painted = paint(frame.buffer_mut(), &plan, page, here, now);
    Layout {
        rows: painted.rows,
        folders: painted.folders,
        folders_area: plan.folders.unwrap_or(Rect::new(0, 0, 0, 0)),
        list: plan.list,
        preview: plan.preview.unwrap_or(Rect::new(0, 0, 0, 0)),
        preview_text: painted.preview_text,
    }
}

/// Where each part of the page goes, worked out once from the frame's rect.
///
/// The chrome is three rows at the top (title, search, filters) and the keys are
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

/// The rows one frame painted, before they are wrapped in a [`Layout`].
struct Painted {
    /// Screen rows of the sessions, and the index into `visible()` each is.
    rows: Vec<(u16, usize)>,
    /// Screen rows of the folders, and the index into `folders()` each is.
    folders: Vec<(u16, usize)>,
    /// The rect the preview's conversation rows landed in, empty when the
    /// column was not drawn.
    preview_text: Rect,
}

/// Paint the planned page and report the screen row of every session row and
/// folder row it drew, so a click can land on the one under the pointer.
fn paint(buf: &mut Buffer, plan: &Plan, page: &Page, here: Here<'_>, now: i64) -> Painted {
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
        draw_filter(buf, plan.filter_y, plan.left, plan.width, page);
    }

    // The rules run the height of the body only: a rule through the chrome
    // would cut the title and the search field in half.
    for x in &plan.rules {
        for y in plan.body.top()..plan.body.bottom() {
            put(buf, y, *x, 1, "│", ink(RULE));
        }
    }

    let folders = match plan.folders {
        Some(rect) => draw_folders(buf, rect, page),
        None => Vec::new(),
    };
    let rows = draw_list(buf, plan.list, page, here, now);
    let preview_text = match plan.preview {
        Some(rect) => draw_preview(buf, rect, page, here),
        None => Rect::new(0, 0, 0, 0),
    };
    if plan.foot_y >= plan.body.top() && plan.foot_y < plan.bottom {
        draw_foot(buf, plan.foot_y, plan.left, plan.width, page);
    }
    Painted {
        rows,
        folders,
        preview_text,
    }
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

/// The line under the search: the four things this page can be sorted and
/// filtered by. An enabled filter is bright with its key letter in the accent; a
/// disabled one is a single muted phrase, because it is not doing anything yet.
fn draw_filter(buf: &mut Buffer, y: u16, x: u16, width: u16, page: &Page) {
    let filters = page.filters();
    let sort = match filters.sort {
        Sort::Activity => " sorted by activity",
        Sort::Name => " sorted by name",
    };
    // The sort is always on: the list is always ordered by one thing or the
    // other, so this filter is never drawn as if it were off.
    let pieces = [
        ('s', sort, true),
        ('.', " archived", filters.archived),
        ('c', " this folder", filters.this_folder),
        ('g', " gone folders", filters.gone),
    ];

    let mut at = x;
    let mut room = width;
    for (index, (key, label, on)) in pieces.iter().enumerate() {
        if room == 0 {
            return;
        }
        if index > 0 {
            let used = put_cells(buf, y, at, room, FILTER_SEP, ink(NOTE));
            at = at.saturating_add(used);
            room = room.saturating_sub(used);
        }
        let used = put_filter(buf, y, at, room, *key, label, *on);
        at = at.saturating_add(used);
        room = room.saturating_sub(used);
    }
}

/// One filter, with the key letter the reader presses to turn it on. `label`
/// starts with the space that separates the key from its words, so the two
/// halves meet without the caller counting columns.
fn put_filter(
    buf: &mut Buffer,
    y: u16,
    x: u16,
    room: u16,
    key: char,
    label: &str,
    on: bool,
) -> u16 {
    if room == 0 {
        return 0;
    }
    if !on {
        // Off is one muted phrase: nothing here is worth the accent.
        let text = format!("{key}{label}");
        return put_cells(buf, y, x, room, &text, ink(NOTE));
    }
    let used = put_cells(buf, y, x, room, &key.to_string(), ink(CYAN));
    used.saturating_add(put_cells(
        buf,
        y,
        x.saturating_add(used),
        room.saturating_sub(used),
        label,
        ink(USER_TEXT),
    ))
}

/// The folder column: `All` and every project, each with the mark its sessions
/// are asking for and how many there are, the chosen row marked with `›`.
fn draw_folders(buf: &mut Buffer, rect: Rect, page: &Page) -> Vec<(u16, usize)> {
    let mut painted = Vec::new();
    if rect.width == 0 || rect.height == 0 {
        return painted;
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

        // The count is right-aligned against the rule, so a reader can run down
        // the column of numbers, and the mark sits one blank cell before it:
        // `aivora-code ◐ 4`, the way Vibe's folder column reads.
        let count = folder.count.to_string();
        let count_w = count.width();
        if width <= count_w {
            put(buf, y, rect.x, rect.width, &count, ink(GROUP));
            painted.push((y, at));
            continue;
        }
        let count_x = rect.x.saturating_add((width - count_w) as u16);
        let mark_x = count_x.saturating_sub(2);
        let label_x = rect.x.saturating_add(2);
        let label_w = mark_x.saturating_sub(label_x).saturating_sub(1) as usize;
        if label_w == 0 {
            // Too narrow for a name and a mark: the count is the part that
            // still says something true.
            put(buf, y, rect.x, rect.width, &count, ink(GROUP));
            painted.push((y, at));
            continue;
        }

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
        put(buf, y, label_x, label_w as u16, &label, label_style);
        let mark = folder.attention.glyph().to_string();
        put(buf, y, mark_x, 1, &mark, glyph_ink(folder.attention));
        put(buf, y, count_x, count_w as u16, &count, ink(GROUP));
        painted.push((y, at));
    }
    painted
}

/// The session list: the folders' groups, each under its own header, scrolled
/// by `page.top()` in line units, the selected session painted as a band across
/// the column.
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
    let lines = page.lines();
    let visible = page.visible();
    let top = page.top();

    // A group's header that has scrolled off the top still names the rows under
    // it, so it is pinned to the first row of the column. It takes the row of
    // the line the scroll pushed away and nothing below it moves: a list that
    // jumps every time a header slides past is harder to follow than one whose
    // first row is briefly a title. It is left off while that row holds the
    // selected session, because hiding the row the cursor is on would hide
    // where you are.
    let pinned = page
        .header_for(top)
        .filter(|(header, _, _)| *header < top && top != page.selected_line());
    let shift = usize::from(pinned.is_some());
    if let Some((_, label, count)) = &pinned {
        // The cells are reset first: the line that was here is not painted, and
        // none of its glyphs may show through the title that replaces it.
        blank(
            buf,
            Rect::new(rect.x, rect.y, rect.width, 1),
            Style::default(),
        );
        draw_header(buf, rect.y, rect.x, rect.width, label, *count);
    }

    let rows = (rect.height as usize).saturating_sub(shift);
    for offset in 0..rows {
        let line = top.saturating_add(offset).saturating_add(shift);
        let Some(entry) = lines.get(line) else {
            break;
        };
        let y = rect.y.saturating_add((offset + shift) as u16);
        match entry {
            ListLine::Header { label, count } => {
                draw_header(buf, y, rect.x, rect.width, label, *count);
            }
            ListLine::Session(index) => {
                let Some(row) = visible.get(*index) else {
                    break;
                };
                let picked = *index == page.selected();
                if picked {
                    // The band covers the whole column rather than the words,
                    // so the chosen row does not read as a ragged edge.
                    let band = Rect::new(rect.x, y, rect.width, 1);
                    blank(buf, band, ink(SELECT_TEXT).bg(SELECT_BG.color()));
                }
                let attention = attention_of(row, here);
                let glyph = attention.glyph().to_string();
                let glyph_style = if picked {
                    glyph_ink(attention).bg(SELECT_BG.color())
                } else {
                    glyph_ink(attention)
                };
                put(buf, y, rect.x, 1, &glyph, glyph_style);
                // The session this process is driving is marked ahead of its
                // name, so the reader knows which row they came from without
                // reading the titles.
                if row.id == here.id {
                    let mark_style = if picked {
                        ink(CYAN).bg(SELECT_BG.color())
                    } else {
                        ink(CYAN)
                    };
                    put(
                        buf,
                        y,
                        rect.x.saturating_add(LEAD),
                        MARK_W - 1,
                        MARK,
                        mark_style,
                    );
                }

                // Everything to the right of the glyph and the mark.
                let lead = LEAD.saturating_add(MARK_W) as usize;
                let room = width.saturating_sub(lead);
                if room == 0 {
                    painted.push((y, *index));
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
                    rect.x.saturating_add(lead as u16),
                    name_w as u16,
                    &name,
                    text_style,
                );
                if show_tail {
                    // The folder and the time sit against the rule, so the eye
                    // can run down one column of times instead of hunting for
                    // each row's.
                    let muted = if picked {
                        ink(SELECT_TEXT)
                            .bg(SELECT_BG.color())
                            .add_modifier(Modifier::DIM)
                    } else {
                        ink(NOTE)
                    };
                    let tail_x = rect.x.saturating_add((lead + name_w + 1) as u16);
                    put(buf, y, tail_x, tail_w as u16, &tail, muted);
                }
                painted.push((y, *index));
            }
        }
    }
    painted
}

/// A group's header: the project in the accent, then the muted count of the
/// sessions under it.
fn draw_header(buf: &mut Buffer, y: u16, x: u16, width: u16, label: &str, count: usize) {
    if width == 0 {
        return;
    }
    let style = ink(CYAN).add_modifier(Modifier::BOLD);
    let label = fit(label, width as usize);
    let used = label.width() as u16;
    put(buf, y, x, width, &label, style);
    // One blank cell between the name and the number, so the two do not read as
    // one word.
    let at = x.saturating_add(used).saturating_add(1);
    let room = width.saturating_sub(used.saturating_add(1));
    put(buf, y, at, room, &count.to_string(), ink(NOTE));
}

/// The right-hand column: which session this is, what it is doing, the facts
/// the binary sent about it, then the stored conversation, one drawn row per row
/// the model hands over.
///
/// The rect it answers with is where the conversation's own rows land. The rows
/// above it belong to the session rather than to the conversation, so a click
/// that is turned back into a drawn row has to start counting from there.
fn draw_preview(buf: &mut Buffer, rect: Rect, page: &Page, here: Here<'_>) -> Rect {
    let nothing = Rect::new(0, 0, 0, 0);
    if rect.width == 0 || rect.height == 0 {
        return nothing;
    }
    let row = page.selected_row();
    let mut y = rect.y;

    // The name of the session this column is about, in the accent: it is the
    // one thing that says which session the facts under it belong to.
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

    // What it is doing, in the muted tone: a line to glance at, not a second
    // title. Every session has this line, even one with nothing to report,
    // because a column of facts with nothing above it leaves the reader unsure
    // whether the page knows what the session is doing at all. A page with no
    // session at all has no state to name, so it draws none.
    if let Some(row) = row {
        if y < rect.bottom() {
            let status = status_of(attention_of(row, here));
            put(buf, y, rect.x, rect.width, status, ink(NOTE));
            y = y.saturating_add(1);
        }
    }

    let Some(preview) = page.preview() else {
        return nothing;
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
            return nothing;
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

    // Whatever room is left belongs to the conversation, whether or not there
    // are rows to fill it: a region with no height is a region no click can
    // land in, and this is the one the click-to-fold counts from.
    let text = Rect::new(rect.x, y, rect.width, rect.bottom().saturating_sub(y));
    let rows = page.preview_rows();
    // `preview_top` counts drawn rows, not stored lines, so skipping it here is
    // what keeps a folded run of steps scrolling as the single row it is.
    for (offset, row) in rows.iter().skip(page.preview_top()).enumerate() {
        let offset = offset as u16;
        if offset >= text.height {
            break;
        }
        let at = text.y.saturating_add(offset);
        draw_preview_row(buf, at, text.x, text.width, row);
    }
    text
}

/// One row of the conversation, drawn the way what wrote it deserves: the
/// reader's own words behind the prompt's mark, the answer as plain speech, a
/// step and a note indented and muted, and a run of steps as one summary the
/// reader can open.
fn draw_preview_row(buf: &mut Buffer, y: u16, x: u16, width: u16, row: &PreviewRow) {
    match row {
        PreviewRow::Line { kind, text } => match kind {
            Kind::User => {
                // The mark in the prompt's colour and the words in the tone
                // speech is read in, so a stored prompt is told apart from the
                // answer without reading a word of either.
                let spans = [(USER_MARK, ink(PROMPT)), (text.as_str(), ink(USER_TEXT))];
                put_spans(buf, y, x, width, &spans);
            }
            Kind::Agent => put(buf, y, x, width, text, ink(ASSIST_TEXT)),
            Kind::Tool | Kind::ToolResult | Kind::Note => {
                // A step, its answer and a harness note are detail: they sit
                // under the turn they belong to, in the muted tones of detail
                // rather than of speech.
                let tone = match kind {
                    Kind::Note => NOTE,
                    _ => TOOL_DETAIL,
                };
                let line = format!("{STEP_INDENT}{text}");
                put(buf, y, x, width, &line, ink(tone));
            }
        },
        PreviewRow::Steps { count, open, .. } => {
            let (mark, hint) = if *open {
                ('▾', " bước · bấm để gập")
            } else {
                ('▸', " bước · bấm để mở")
            };
            // The count is the one number worth reading on this row, so it is
            // the one run drawn in the brighter tone inside the muted summary.
            let lead = format!("{mark} Đã chạy ");
            let number = count.to_string();
            let spans = [
                (lead.as_str(), ink(GROUP)),
                (number.as_str(), ink(USER_TEXT)),
                (hint, ink(GROUP)),
            ];
            put_spans(buf, y, x, width, &spans);
        }
    }
}

/// The last row: what went wrong or what the binary answered, then the keys
/// that work right now.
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
    // The foot names the keys that work in the mode the page is in, and only
    // those: the search field has its own, and every other key is asleep.
    pieces.push((
        if page.searching() { KEYS_SEARCH } else { KEYS },
        ink(GROUP),
    ));

    let mut at = x;
    let mut room = width;
    for (index, (text, style)) in pieces.iter().enumerate() {
        if room == 0 {
            break;
        }
        let gap = if index == 0 { 0 } else { GAP };
        room = room.saturating_sub(gap);
        at = at.saturating_add(gap);
        let used = put_cells(buf, y, at, room, text, *style);
        at = at.saturating_add(used);
        room = room.saturating_sub(used);
    }
}

/// What the session is asking of the reader, as this page tells it: the turn
/// this surface is running counts as working before the store has recorded
/// anything, and a session another process holds says so whatever else is true.
fn attention_of(row: &Row, here: Here<'_>) -> Attention {
    if row.open_elsewhere.is_some() {
        return Attention::OpenElsewhere;
    }
    if row.id == here.id && here.busy {
        return Attention::Working;
    }
    row.attention()
}

/// What the preview says the session is doing.
///
/// Every session has a line here, including one with nothing to report: the
/// facts below it say what the session is, and the reader should never have to
/// work out whether a missing line means "quiet" or "unknown". The ladder is the
/// one the list's marks use, so the two columns of the page cannot disagree
/// about the same session — a lease in another live process outranks a turn
/// here, and the two cannot both be true of a healthy tree anyway, since the
/// process holding the lease is not this one.
fn status_of(attention: Attention) -> &'static str {
    match attention {
        Attention::Working => "Đang chạy",
        Attention::OpenElsewhere => "Đang mở ở tiến trình Aivora khác",
        Attention::Failed => "Lượt trước bị dừng",
        Attention::NothingNew => "Không có gì mới",
    }
}

/// The colour of a mark: the state it stands for, in the page's own palette
/// rather than a colour invented for it.
fn glyph_ink(attention: Attention) -> Style {
    match attention {
        Attention::Working => ink(CYAN),
        Attention::OpenElsewhere => ink(PROMPT),
        Attention::Failed => ink(ERR),
        Attention::NothingNew => ink(NOTE),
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
    let mut out = head(text, cells - 1);
    out.push('…');
    out
}

/// The longest run of `text` that fits in `cells` display cells, with no mark of
/// its own for what it dropped: the caller knows how much room it has and says
/// so itself.
///
/// The cut falls between whole glyphs, so a Vietnamese letter built from a base
/// and its marks is never halved on the way out.
fn head(text: &str, cells: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut used = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if used + width > cells {
            break;
        }
        used += width;
        out.push(ch);
    }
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

/// `put`, reporting how many cells the text took: the filter line and the foot
/// are built one phrase at a time, and each needs to know where the next one
/// starts.
fn put_cells(buf: &mut Buffer, y: u16, x: u16, room: u16, text: &str, style: Style) -> u16 {
    let drawn = fit(text, room as usize);
    let used = (drawn.width() as u16)
        .min(room)
        .min(buf.area.right().saturating_sub(x));
    put(buf, y, x, room, &drawn, style);
    used
}

/// Write a row built from more than one tone, cut to `width` cells with one `…`
/// at its end when it does not fit. Answers the cells it used.
///
/// The preview's rows are pieces of two or three tones — a mark and the words
/// after it, a number inside a sentence — so the cut is decided once for the
/// whole row. Cutting each piece on its own would leave two ellipses in the
/// middle of a row that was only cut once.
fn put_spans(buf: &mut Buffer, y: u16, x: u16, width: u16, spans: &[(&str, Style)]) -> u16 {
    if width == 0 || y >= buf.area.bottom() {
        return 0;
    }
    let room = width.min(buf.area.right().saturating_sub(x)) as usize;
    if room == 0 {
        return 0;
    }
    let total: usize = spans.iter().map(|(text, _)| text.width()).sum();
    let cut = total > room;
    // The last cell is kept for the ellipsis, so the cut is marked rather than
    // left looking like the end of what was written.
    let mut left = if cut { room - 1 } else { room };
    let mut at = x;
    let mut last = Style::default();
    for (text, style) in spans {
        if left == 0 {
            break;
        }
        let piece = head(text, left);
        let used = piece.width();
        put(buf, y, at, left as u16, &piece, *style);
        at = at.saturating_add(used as u16);
        left = left.saturating_sub(used);
        last = *style;
    }
    if cut {
        put(buf, y, at, 1, "…", last);
        at = at.saturating_add(1);
    }
    at.saturating_sub(x)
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
    use crate::sessions::{Preview, PreviewLine, State};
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
        let mut layout = Layout::empty();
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

    /// The first column of `window` where `needle` starts, so a test can look at
    /// the style of exactly the glyph it means instead of guessing an offset.
    fn column_of(
        terminal: &Terminal<TestBackend>,
        y: u16,
        window: (u16, u16),
        needle: &str,
    ) -> u16 {
        let (from, width) = window;
        let span = needle.width() as u16;
        (from..from.saturating_add(width))
            .find(|x| cells(terminal, *x, y, span) == needle)
            .unwrap_or_else(|| panic!("{needle:?} is not on row {y} in {window:?}"))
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

    /// The screen row the frame painted `id` on, found through the layout's map
    /// so a test does not have to know where a group header put it.
    fn painted_row(layout: &Layout, page: &Page, id: &str) -> u16 {
        let visible = page.visible();
        let index = visible
            .iter()
            .position(|row| row.id == id)
            .unwrap_or_else(|| panic!("{id} is not listed"));
        layout
            .rows
            .iter()
            .find(|(_, at)| *at == index)
            .map(|(y, _)| *y)
            .unwrap_or_else(|| panic!("{id} is not painted"))
    }

    /// A preview of one session, the way the binary sends it: two facts, then
    /// the conversation as `(kind, text)` lines, oldest first.
    fn preview(id: &str, model: &str, lines: &[(Kind, &str)]) -> Preview {
        Preview {
            id: id.to_string(),
            facts: vec![
                (
                    "Folder".to_string(),
                    "/d/Kaiyo/Project/aivora-code".to_string(),
                ),
                ("Model".to_string(), model.to_string()),
            ],
            lines: lines
                .iter()
                .map(|(kind, text)| PreviewLine {
                    kind: *kind,
                    text: (*text).to_string(),
                })
                .collect(),
        }
    }

    /// The conversation rows a frame painted: one string per screen row of the
    /// region the layout reported, read across the preview column, so a test
    /// reads the column the way a reader does instead of counting offsets of
    /// its own.
    fn conversation(terminal: &Terminal<TestBackend>, layout: &Layout) -> Vec<String> {
        (layout.preview_text.top()..layout.preview_text.bottom())
            .map(|y| cells(terminal, layout.preview.x, y, layout.preview.width))
            .collect()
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
        assert!(rows[2].contains("g gone folders"), "{rows:?}");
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

        // The left column: `All` with the whole count, then each project, each
        // with its state mark in front of the count.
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

        // The middle column opens with the group header, then the sessions
        // under it, newest first, each with its folder and time.
        let list_w = rules[1] - rules[0] - 1;
        let header = cells(&terminal, rules[0] + 1, 3, list_w);
        assert!(header.starts_with("aivora-code"), "{header:?}");
        assert!(
            !header.contains("quét dự án"),
            "the header is not a session: {header:?}"
        );
        let first = cells(&terminal, rules[0] + 1, 4, list_w);
        assert!(first.contains("quét dự án"), "{first:?}");
        assert!(first.contains("aivora-code"), "{first:?}");
        assert!(first.contains("just now"), "{first:?}");

        // The right column names the selected session even before the binary
        // has sent its preview.
        let right = cells(&terminal, rules[1] + 1, 3, 118 - rules[1]);
        assert!(right.contains("quét dự án"), "{right:?}");

        // The margins are cleared rather than written into: the first and last
        // columns of the page are blank, not inherited from the transcript.
        assert_eq!(cells(&terminal, 0, 12, 1), " ");
        assert_eq!(cells(&terminal, 119, 12, 1), " ");
    }

    /// Every folder row, `All` included, carries the mark of the session inside
    /// it that wants the most attention, one blank cell before its count.
    #[test]
    fn every_folder_row_shows_its_mark_before_the_count_including_all() {
        let mut working = row("s1", "quét dự án", "/d/Kaiyo/Project/aivora-code", NOW);
        working.state = State::Working;
        let mut failed = row(
            "s2",
            "thử router",
            "/d/Kaiyo/Project/aivora-router",
            NOW - 60,
        );
        failed.state = State::Failed;
        let mut held = row("s3", "bot zalo", "/d/Kaiyo/Project/zalo-bot-js", NOW - 120);
        held.open_elsewhere = Some(4242);
        let quiet = row("s4", "ghi chú", "/d/Kaiyo/Project/test-aivora", NOW - 180);

        let mut page = Page::new(vec![working, failed, held, quiet], "s1");
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        // The whole folder column, up to the rule: the count is its last cell.
        let window = (1u16, rules[0] - 1);

        // `All` is the sum of the folders under it: one session open elsewhere
        // makes the whole list's mark an open one.
        for (y, mark, count, tone) in [
            (3u16, "◐", 4, PROMPT),
            (4, "◉", 1, CYAN),
            (5, "⊗", 1, ERR),
            (6, "○", 1, NOTE),
            (7, "◐", 1, PROMPT),
        ] {
            let text = cells(&terminal, 1, y, window.1);
            assert!(
                text.trim_end().ends_with(&format!("{mark} {count}")),
                "row {y} should end with its mark and count: {text:?}"
            );
            let x = column_of(&terminal, y, window, mark);
            assert_eq!(
                style_at(&terminal, x, y).fg,
                Some(tone.color()),
                "the mark on row {y} is toned by its state"
            );
        }

        // Each folder row is a place a click can land.
        assert_eq!(
            layout.folders,
            vec![(3, 0), (4, 1), (5, 2), (6, 3), (7, 4)],
            "one entry per painted folder, in the order the model gives them"
        );
    }

    /// The line under the search is the four filters of the page, each bright
    /// while it is on and muted while it is off, and the glyph legend is gone.
    #[test]
    fn the_filter_line_lists_four_filters_that_light_up_when_they_are_on() {
        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);
        let line = rows[2].clone();
        assert!(
            line.contains("s sorted by activity · . archived · c this folder · g gone folders"),
            "{line:?}"
        );
        assert!(
            !line.contains("nothing new") && !line.contains("open elsewhere"),
            "the legend no longer lives on this line: {line:?}"
        );

        let window = (0u16, 120);
        // The sort is always on, so its key letter is the accent and its words
        // are bright.
        let key = column_of(&terminal, 2, window, "s sorted by activity");
        assert_eq!(style_at(&terminal, key, 2).fg, Some(CYAN.color()));
        let words = column_of(&terminal, 2, window, " sorted by activity");
        assert_eq!(style_at(&terminal, words, 2).fg, Some(USER_TEXT.color()));
        // A filter that is off is one muted phrase, key letter included.
        for off in [". archived", "c this folder", "g gone folders"] {
            let x = column_of(&terminal, 2, window, off);
            assert_eq!(
                style_at(&terminal, x, 2).fg,
                Some(NOTE.color()),
                "{off} is off and muted"
            );
        }

        // Turning them on makes the whole phrase bright, and the sort says what
        // it is sorting by.
        page.toggle_archived();
        page.toggle_this_folder();
        page.toggle_gone();
        page.toggle_sort();
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);
        assert!(rows[2].contains("s sorted by name"), "{rows:?}");
        assert!(!rows[2].contains("sorted by activity"), "{rows:?}");
        for on in [". archived", "c this folder", "g gone folders"] {
            let x = column_of(&terminal, 2, window, on);
            assert_eq!(
                style_at(&terminal, x, 2).fg,
                Some(CYAN.color()),
                "{on} is on and its key leads"
            );
            let words = column_of(&terminal, 2, window, &on[1..]);
            assert_eq!(
                style_at(&terminal, words, 2).fg,
                Some(USER_TEXT.color()),
                "{on} is on and bright"
            );
        }
    }

    /// Under `All` the list is split into a group per folder, each opened by a
    /// header; choosing one folder leaves a flat list with no headers in it.
    #[test]
    fn the_list_groups_sessions_under_a_folder_header_and_only_while_showing_all() {
        let mut page = Page::new(registry(), "s1");
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list = (rules[0] + 1, rules[1] - rules[0] - 1);

        // The first header is the project, in the accent and in bold, with the
        // muted count of its sessions after it.
        let header = cells(&terminal, list.0, 3, list.1);
        assert!(header.starts_with("aivora-code"), "{header:?}");
        assert_eq!(style_at(&terminal, list.0, 3).fg, Some(CYAN.color()));
        assert!(style_at(&terminal, list.0, 3)
            .add_modifier
            .contains(Modifier::BOLD));
        let count_x = list.0 + "aivora-code".width() as u16 + 1;
        assert_eq!(cells(&terminal, count_x, 3, 1), "3");
        assert_eq!(
            style_at(&terminal, count_x, 3).fg,
            Some(NOTE.color()),
            "the count is muted, so the name is what stands out"
        );

        // Every folder that has a session opens a group.
        for (y, label) in [
            (7u16, "aivora-router"),
            (10, "test-aivora"),
            (13, "zalo-bot-js"),
        ] {
            let row = cells(&terminal, list.0, y, list.1);
            assert!(row.starts_with(label), "a header at {y}: {row:?}");
        }
        assert_eq!(
            layout.rows.len(),
            8,
            "eight sessions are painted and no header is a row"
        );

        // One folder chosen: no headers at all, just its sessions.
        page.to_folders();
        page.step(1);
        page.enter_folder();
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list = (rules[0] + 1, rules[1] - rules[0] - 1);
        let first = cells(&terminal, list.0, 3, list.1);
        assert!(
            first.starts_with("○ ▸ quét dự án"),
            "a session row, not a header: {first:?}"
        );
        assert_eq!(
            layout.rows.len(),
            3,
            "the three sessions of the chosen folder"
        );
    }

    /// A header that has scrolled off the top is pinned to the first row of the
    /// list, and the rows below it keep the positions they had.
    #[test]
    fn a_group_header_that_scrolled_away_pins_to_the_top_without_moving_the_rows_below() {
        let mut page = Page::new(registry(), "s1");
        // Five list rows: enough to see one group end and the next begin.
        page.clamp_to(5);
        page.step(4);
        assert_eq!(
            page.top(),
            1,
            "the aivora-code header is the line above the window"
        );
        assert_eq!(
            page.header_for(page.top()),
            Some((0, "aivora-code".to_string(), 3)),
            "the top line belongs to the group whose header sits at line 0"
        );

        let (terminal, layout) = render(&mut page, 120, 9, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list = (rules[0] + 1, rules[1] - rules[0] - 1);

        // The pinned header takes the first row and names the group the rows
        // under it are in.
        let top_row = cells(&terminal, list.0, 3, list.1);
        assert!(
            top_row.starts_with("aivora-code"),
            "the header is pinned at the top: {top_row:?}"
        );
        assert!(
            top_row.trim_end().ends_with('3'),
            "and carries its count: {top_row:?}"
        );

        // The pin took the row of the line that scrolled away, so no session is
        // painted twice and nothing moved down to make room for it: line 2
        // lands on row 4 and the rest follow one row apart.
        assert_eq!(layout.rows, vec![(4, 2), (5, 3), (7, 4)]);
        let painted: String = layout
            .rows
            .iter()
            .map(|(y, _)| cells(&terminal, list.0, *y, list.1))
            .collect();
        assert!(
            !painted.contains("quét dự án"),
            "the line the pin replaced is not painted twice: {painted:?}"
        );

        // The next group's header is still a line of its own, where it was.
        let next = cells(&terminal, list.0, 6, list.1);
        assert!(next.starts_with("aivora-router"), "{next:?}");
    }

    /// The session this process is driving carries a mark of its own, between
    /// its state glyph and its name, and it is the only row that does.
    #[test]
    fn the_current_session_keeps_its_own_mark_ahead_of_its_name() {
        let mut page = Page::new(registry(), "s2");
        let (terminal, layout) = render(&mut page, 120, 30, "s2", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;

        let y = painted_row(&layout, &page, "s2");
        assert_eq!(
            cells(&terminal, list_x, y, 5),
            "○ ▸ s",
            "the mark sits between the glyph and the name"
        );
        assert_eq!(
            style_at(&terminal, list_x + 2, y).fg,
            Some(CYAN.color()),
            "and is drawn in the accent"
        );
        assert!(
            cells(&terminal, list_x, y, list_w).contains("sửa footer"),
            "the name still follows it"
        );

        let marked: Vec<u16> = layout
            .rows
            .iter()
            .map(|(y, _)| *y)
            .filter(|y| cells(&terminal, list_x + 2, *y, 1) == MARK)
            .collect();
        assert_eq!(marked, vec![y], "only the current session is marked");

        // Every row keeps the mark's cells clear, so no name starts in a column
        // of its own: the next session lines up with the marked one.
        let other = painted_row(&layout, &page, "s7");
        assert_eq!(
            cells(&terminal, list_x, other, 3),
            "○  ",
            "an unmarked row leaves the slot empty"
        );
    }

    /// The preview opens with the session's name, then what the session is
    /// doing, then the facts the binary sent.
    #[test]
    fn the_preview_names_the_session_then_says_what_it_is_doing() {
        let mut rows = registry();
        rows[2].state = State::Failed;
        rows[3].open_elsewhere = Some(4242);

        // A turn running here is the truth about the current session, even
        // before the store has written anything about it.
        let mut page = Page::new(rows.clone(), "s1");
        page.set_preview(preview(
            "s1",
            "deepseek-v4-flash",
            &[(Kind::Agent, "dòng một")],
        ));
        let (terminal, _) = render_live(&mut page, 120, 30, "s1", true, NOW);
        let rules = rule_columns(&terminal, 4);
        let right_x = rules[1] + 1;
        let right_w = 118 - rules[1];
        let title = cells(&terminal, right_x, 3, right_w);
        assert!(title.starts_with("quét dự án"), "{title:?}");
        assert_eq!(style_at(&terminal, right_x, 3).fg, Some(CYAN.color()));
        assert!(style_at(&terminal, right_x, 3)
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(
            cells(&terminal, right_x, 4, right_w).starts_with("Đang chạy"),
            "the status follows the name: {:?}",
            cells(&terminal, right_x, 4, right_w)
        );
        assert_eq!(
            style_at(&terminal, right_x, 4).fg,
            Some(NOTE.color()),
            "in the muted tone, so it does not compete with the name"
        );
        assert!(
            cells(&terminal, right_x, 5, right_w).starts_with("Folder"),
            "the facts come after the status: {:?}",
            cells(&terminal, right_x, 5, right_w)
        );

        // The other three states, each on the row under the name: a session
        // another process holds names that process, one whose turn was cut off
        // says so, and a quiet one says it has no news rather than nothing at
        // all.
        for (current, busy, status) in [
            ("s1", true, "Đang chạy"),
            ("s4", false, "Đang mở ở tiến trình Aivora khác"),
            ("s3", false, "Lượt trước bị dừng"),
            ("s2", false, "Không có gì mới"),
        ] {
            let mut page = Page::new(rows.clone(), current);
            page.set_preview(preview(current, "glm-5", &[(Kind::Agent, "dòng khác")]));
            let (terminal, _) = render_live(&mut page, 120, 30, current, busy, NOW);
            let name = cells(&terminal, right_x, 3, right_w);
            assert!(!name.trim().is_empty(), "{current} is named: {name:?}");
            let line = cells(&terminal, right_x, 4, right_w);
            assert!(line.starts_with(status), "{current}: {line:?}");
            assert_eq!(
                style_at(&terminal, right_x, 4).fg,
                Some(NOTE.color()),
                "{current}'s status is muted"
            );
            assert!(
                cells(&terminal, right_x, 5, right_w).starts_with("Folder"),
                "{current}'s facts follow the status: {:?}",
                cells(&terminal, right_x, 5, right_w)
            );
        }
    }

    /// The reader's own line opens with the prompt's mark in the prompt's
    /// colour and runs on in the tone speech is read in; a line too long for
    /// the column is cut with `…` rather than wrapped, because a wrapped line
    /// would be a drawn row the scroll does not count.
    #[test]
    fn a_user_line_is_drawn_behind_the_prompt_mark() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "glm-5",
            &[(Kind::User, "quét giúp anh thư mục này")],
        ));
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let at = layout.preview_text;
        assert_eq!(cells(&terminal, layout.preview.x, at.y, 2), USER_MARK);
        assert_eq!(
            style_at(&terminal, layout.preview.x, at.y).fg,
            Some(PROMPT.color()),
            "the mark is the composer's own mark"
        );
        assert_eq!(
            style_at(&terminal, layout.preview.x + 2, at.y).fg,
            Some(USER_TEXT.color()),
            "and the words behind it are the reader's"
        );
        assert!(
            cells(&terminal, layout.preview.x + 2, at.y, at.width - 2).starts_with("quét giúp anh"),
            "the line itself follows the mark"
        );

        page.set_preview(preview(
            "s1",
            "glm-5",
            &[(
                Kind::User,
                "một câu rất dài mà cột xem trước không đủ chỗ để vẽ hết trên một dòng",
            )],
        ));
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let line = cells(
            &terminal,
            layout.preview.x,
            layout.preview_text.y,
            layout.preview.width,
        );
        assert!(line.trim_end().ends_with('…'), "{line:?}");
        assert_eq!(page.preview_rows().len(), 1, "one stored line, one row");
    }

    /// A run of tool steps is one row: it says how many ran and how to open
    /// them, in the muted tone of detail, with the count the one bright run in
    /// the sentence.
    #[test]
    fn a_run_of_three_tool_steps_folds_into_one_drawn_row() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "glm-5",
            &[
                (Kind::User, "kiểm tra giúp anh"),
                (Kind::Tool, "read_file src/main.rs"),
                (Kind::Tool, "shell cargo test"),
                (Kind::Tool, "shell cargo clippy"),
                (Kind::Agent, "xong rồi"),
            ],
        ));
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rows = conversation(&terminal, &layout);
        assert_eq!(
            page.preview_rows().len(),
            3,
            "a prompt, one folded run and an answer"
        );
        assert!(rows[0].starts_with("> kiểm tra giúp anh"), "{rows:?}");
        assert!(
            rows[1].starts_with("▸ Đã chạy 3 bước · bấm để mở"),
            "{rows:?}"
        );
        assert!(rows[2].starts_with("xong rồi"), "{rows:?}");
        // None of the steps is on the page while the run is folded.
        assert!(!rows.join("").contains("cargo clippy"), "{rows:?}");

        let y = layout.preview_text.y + 1;
        assert_eq!(
            style_at(&terminal, layout.preview.x, y).fg,
            Some(GROUP.color()),
            "the summary is detail, so it is muted"
        );
        let count_x = layout.preview.x + "▸ Đã chạy ".width() as u16;
        assert_eq!(cells(&terminal, count_x, y, 1), "3", "the count is there");
        assert_eq!(
            style_at(&terminal, count_x, y).fg,
            Some(USER_TEXT.color()),
            "and it is the one bright run"
        );
        assert_eq!(
            style_at(&terminal, count_x + 1, y).fg,
            Some(GROUP.color()),
            "the words after it are muted again"
        );
    }

    /// Opening the run draws its steps under the summary, two cells in and in
    /// the colour of detail, and the hint turns from opening to folding.
    #[test]
    fn an_opened_run_draws_its_three_step_lines_under_the_summary() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "glm-5",
            &[
                (Kind::User, "kiểm tra giúp anh"),
                (Kind::Tool, "read_file src/main.rs"),
                (Kind::Tool, "shell cargo test"),
                (Kind::Tool, "shell cargo clippy"),
                (Kind::Agent, "xong rồi"),
            ],
        ));
        assert!(page.click_preview(1), "the summary row takes the click");
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rows = conversation(&terminal, &layout);
        assert!(
            rows[1].starts_with("▾ Đã chạy 3 bước · bấm để gập"),
            "{rows:?}"
        );
        for (offset, step) in [
            "read_file src/main.rs",
            "shell cargo test",
            "shell cargo clippy",
        ]
        .iter()
        .enumerate()
        {
            let row = &rows[2 + offset];
            assert!(
                row.starts_with(&format!("{STEP_INDENT}{step}")),
                "step {offset} is indented under the summary: {row:?}"
            );
        }
        assert!(rows[5].starts_with("xong rồi"), "{rows:?}");
        assert_eq!(
            style_at(&terminal, layout.preview.x + 2, layout.preview_text.y + 2).fg,
            Some(TOOL_DETAIL.color()),
            "a step is detail, not speech"
        );
    }

    /// `preview_top` counts drawn rows, so one row of scroll over a folded run
    /// steps past the whole run and never into the middle of it.
    #[test]
    fn the_preview_starts_the_conversation_at_the_drawn_row_it_is_scrolled_to() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "glm-5",
            &[
                (Kind::User, "kiểm tra giúp anh"),
                (Kind::Tool, "read_file src/main.rs"),
                (Kind::Tool, "shell cargo test"),
                (Kind::Tool, "shell cargo clippy"),
                (Kind::Agent, "xong rồi"),
            ],
        ));
        assert_eq!(page.preview_rows().len(), 3);
        page.scroll_preview(1);
        assert_eq!(page.preview_top(), 1);
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rows = conversation(&terminal, &layout);
        assert!(
            rows[0].starts_with("▸ Đã chạy 3 bước"),
            "the run is the first row now: {rows:?}"
        );
        assert!(
            !rows.join("").contains("kiểm tra"),
            "the prompt above it has gone: {rows:?}"
        );
        assert!(rows[1].starts_with("xong rồi"), "{rows:?}");
    }

    /// The layout says where the conversation's own rows begin, so a click on
    /// the first of them can be turned back into the drawn row it stands for:
    /// the name, the status, the facts and the rule above it are not rows to
    /// fold.
    #[test]
    fn the_layout_reports_where_the_conversation_rows_start() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview("s1", "glm-5", &[(Kind::Agent, "dòng đầu")]));
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let at = layout.preview_text;
        assert_eq!(at.x, layout.preview.x, "the rows span the column");
        assert_eq!(at.width, layout.preview.width);
        assert_eq!(at.bottom(), layout.preview.bottom(), "down to its last row");
        assert_eq!(
            cells(&terminal, at.x, at.y, at.width).trim_end(),
            "dòng đầu",
            "the first conversation row lands on the first row it reports"
        );
        assert!(
            cells(&terminal, at.x, layout.preview.y, at.width).starts_with("quét dự án"),
            "the name is above it, not in it"
        );
        assert!(
            cells(&terminal, at.x, layout.preview.y + 1, at.width).starts_with("Không có gì mới"),
            "and so is the status"
        );
        assert!(
            cells(&terminal, at.x, at.y - 1, at.width).starts_with("──"),
            "the rule parts them from it"
        );
    }

    /// The foot names the search's keys while the field holds them and the
    /// list's keys otherwise, and never a key this page cannot answer.
    #[test]
    fn the_foot_names_the_search_keys_while_the_field_is_live_and_the_list_keys_otherwise() {
        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let foot = cells(&terminal, 1, 29, 118);
        assert!(
            foot.contains(
                "↑↓ di chuyển · ← thư mục · Enter mở · n phiên mới · / tìm · s . c g bộ lọc · Esc đóng"
            ),
            "{foot:?}"
        );
        // Nothing the page cannot do is promised here.
        for absent in ["lưu trữ", "đổi tên", "Space", "Ctrl", "trợ giúp"] {
            assert!(!foot.contains(absent), "{absent} is not a key: {foot:?}");
        }

        // While the field is live the list's keys are asleep, so the foot says
        // what the search itself answers.
        page.begin_search();
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let foot = cells(&terminal, 1, 29, 118);
        assert!(
            foot.contains("↑↓ di chuyển · →/Enter mở · Esc rời ô tìm"),
            "{foot:?}"
        );
        assert!(
            !foot.contains("n phiên mới"),
            "the list's keys are not offered mid-search: {foot:?}"
        );
    }

    /// The row the model calls selected is the one painted as a band, and the
    /// list starts where `top` says.
    #[test]
    fn the_selected_row_is_the_painted_one_and_the_list_follows_top() {
        let mut page = Page::new(registry(), "s1");
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;

        let y = painted_row(&layout, &page, "s1");
        let band = style_at(&terminal, list_x, y);
        assert_eq!(band.bg, Some(SELECT_BG.color()), "s1 is the band");
        assert_eq!(
            band.fg,
            Some(NOTE.color()),
            "an idle session's glyph is muted, band or no band"
        );
        assert_eq!(
            style_at(&terminal, list_x + 4, y).fg,
            Some(SELECT_TEXT.color()),
            "the name is painted in the selected text colour"
        );
        let next = painted_row(&layout, &page, "s2");
        assert_ne!(
            style_at(&terminal, list_x, next).bg,
            Some(SELECT_BG.color()),
            "and the row under it is not"
        );

        // A working one keeps its own colour through the selection.
        let mut busy = Page::new(registry(), "s1");
        let (terminal, layout) = render_live(&mut busy, 120, 30, "s1", true, NOW);
        let y = painted_row(&layout, &busy, "s1");
        assert_eq!(
            style_at(&terminal, list_x, y).fg,
            Some(CYAN.color()),
            "a running turn stays cyan through the band"
        );

        // A short frame scrolls so the selection stays in it.
        let mut page = Page::new(registry(), "s1");
        let (_, layout) = render(&mut page, 120, 8, "s1", NOW);
        assert_eq!(
            layout.rows,
            vec![(3, 0), (4, 2), (5, 3)],
            "four list rows, one of them the router header"
        );
        page.step(5);
        assert_eq!(page.top(), 8, "the window moved down");
        let (terminal, layout) = render(&mut page, 120, 8, "s1", NOW);
        let rules = rule_columns(&terminal, 3);
        assert_eq!(
            layout.rows,
            vec![(4, 7), (6, 5)],
            "the pinned header holds the first row of the new window"
        );
        assert!(
            cells(&terminal, rules[0] + 1, 3, 40).starts_with("test-aivora"),
            "the pinned header names the group the window opens in"
        );
        assert_eq!(
            style_at(&terminal, rules[0] + 1, 6).bg,
            Some(SELECT_BG.color()),
            "the last painted row is the selected one"
        );
    }

    /// The chosen folder carries `›`, bright while the keys are in that column
    /// and dim once they are on the list.
    #[test]
    fn the_chosen_folder_keeps_its_marker_when_the_keys_leave() {
        let mut page = Page::new(registry(), "s1");
        page.to_folders();
        page.step(1);
        let (terminal, _) = render_live(&mut page, 120, 30, "s1", true, NOW);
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
        let rules = rule_columns(&terminal, 4);
        assert!(cells(&terminal, rules[0] + 1, 3, 40).contains("quét dự án"));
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
            &[(Kind::Agent, "dòng một"), (Kind::Agent, "dòng hai")],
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
        page.set_preview(preview("s8", "glm-5", &[(Kind::Agent, "đoạn khác")]));
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let right = [3u16, 4, 5, 6, 7, 8]
            .iter()
            .map(|y| cells(&terminal, right_x, *y, right_w))
            .collect::<String>();
        assert!(
            right.contains("xoá nhánh"),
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

        let (terminal, layout) = render_live(&mut page, 120, 30, "s1", true, NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;
        let current = painted_row(&layout, &page, "s1");
        assert_eq!(
            cells(&terminal, list_x, current, 1),
            "◉",
            "the current session, while its turn runs"
        );
        let failed = painted_row(&layout, &page, "s2");
        assert_eq!(cells(&terminal, list_x, failed, 1), "⊗", "a failed one");
        let quiet = painted_row(&layout, &page, "s3");
        assert_eq!(cells(&terminal, list_x, quiet, 1), "○", "nothing new");
        let held = painted_row(&layout, &page, "s4");
        assert_eq!(cells(&terminal, list_x, held, 1), "◐", "one open elsewhere");

        // No turn running here any more: the store's last write speaks, and an
        // idle session is not called working.
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let current = painted_row(&layout, &page, "s1");
        assert_eq!(
            cells(&terminal, rules[0] + 1, current, 1),
            "⊗",
            "an idle current session shows what the store recorded"
        );

        // The session another process holds says so in its preview and again at
        // the foot of the page, where a reader looks after a key did nothing.
        page.step(5);
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("s4"));
        let (terminal, _) = render_live(&mut page, 120, 30, "s1", true, NOW);
        let rules = rule_columns(&terminal, 4);
        let right = cells(&terminal, rules[1] + 1, 4, 118 - rules[1]);
        assert!(
            right.starts_with("Đang mở ở tiến trình Aivora khác"),
            "the preview leads with it: {right:?}"
        );
        let foot = cells(&terminal, 1, 29, 118);
        assert!(foot.contains(ELSEWHERE_FOOT), "{foot:?}");
        assert!(
            foot.contains("↑↓ di chuyển"),
            "the keys still follow it: {foot:?}"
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
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;
        for (id, time) in [
            ("s1", "just now"),
            ("s2", "5m ago"),
            ("s3", "3h ago"),
            ("s4", "3d ago"),
            ("s5", "1w ago"),
            ("s6", "2w ago"),
        ] {
            let y = painted_row(&layout, &page, id);
            let row = cells(&terminal, list_x, y, list_w);
            assert!(row.contains(time), "{id} should read {time}: {row:?}");
        }

        // A session the store never dated shows its folder and no time at all,
        // rather than a number nobody recorded.
        let mut undated = registry();
        undated[1].updated = 0;
        let mut page = Page::new(undated, "s1");
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let y = painted_row(&layout, &page, "s2");
        let row = cells(&terminal, list_x, y, list_w);
        assert!(row.contains("aivora-code"), "{row:?}");
        assert!(!row.contains("ago"), "{row:?}");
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
            page.set_preview(preview(
                "s1",
                "deepseek-v4-flash",
                &[(Kind::Agent, "dòng một")],
            ));
            let (terminal, layout) = render(&mut page, width, 12, "s1", NOW);
            let rows = screen(&terminal);
            assert_eq!(
                rows.iter().any(|row| row.contains("deepseek-v4-flash")),
                with_preview,
                "preview at {width} columns"
            );
            assert_eq!(
                layout.preview.width > 0,
                with_preview,
                "the preview rect at {width} columns"
            );
            assert_eq!(
                layout.preview_text.width > 0,
                with_preview,
                "the conversation rect at {width} columns"
            );
            assert_eq!(
                rows.iter().any(|row| row.contains("All")),
                with_folders,
                "folders at {width} columns"
            );
            assert_eq!(
                !layout.folders.is_empty(),
                with_folders,
                "the folder rect at {width} columns"
            );
            // Whatever is left, the list draws what it has room for and says
            // where those rows are. One column of page has no list column at
            // all, so nothing is painted there to click on.
            let painted = layout.rows.len();
            if width > 2 {
                assert!(
                    painted > 0 && painted <= 8,
                    "list rows at {width} columns: {painted}"
                );
                let listed = page.visible().len();
                for (_, index) in &layout.rows {
                    assert!(*index < listed, "row {index} at {width} columns");
                }
            } else {
                assert_eq!(painted, 0, "no list column at {width} columns");
            }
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
            assert!(
                layout.folders.is_empty(),
                "{width}x{height} paints no folders"
            );
            assert_eq!(screen(&terminal).len(), height as usize);
        }

        // An empty page at full size: the chrome, the columns and no sessions.
        let (terminal, layout) = render(&mut empty, 120, 30, "", NOW);
        let rows = screen(&terminal);
        assert!(rows[0].trim_start().starts_with("Sessions"));
        assert!(rows[3].contains("All"), "{rows:?}");
        assert!(
            rows[3].contains('○'),
            "even a folder with no sessions has a mark: {rows:?}"
        );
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
        assert_eq!(layout.rows.len(), 3, "three sessions in four list rows");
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
        assert_eq!(layout.rows, vec![(4, 0), (5, 1)]);
    }

    /// The smallest frames a page can be handed still draw, and say nothing
    /// they cannot fit.
    #[test]
    fn a_one_column_frame_draws_without_panicking() {
        for height in [1u16, 2, 3, 4, 5, 12] {
            let mut page = Page::new(registry(), "s1");
            let (terminal, layout) = render(&mut page, 1, height, "s1", NOW);
            assert_eq!(layout.preview.width, 0, "no preview in one column");
            assert_eq!(
                layout.preview_text.width, 0,
                "and no conversation to fold in one column"
            );
            assert!(layout.folders.is_empty(), "no folder column in one column");
            assert!(layout.rows.is_empty(), "no list column in one column");
            assert_eq!(screen(&terminal).len(), height as usize);
        }
    }
}
