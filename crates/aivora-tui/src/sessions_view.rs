//! How the Sessions page fills the screen.
//!
//! Rendering only: it takes the state [`Page`] already holds and paints it into
//! the rect the layout handed it, so no key, no store and no `App` is involved.
//!
//! The page covers the whole screen on top of the transcript, so it repaints
//! every cell of its rect instead of writing into what was there. Every
//! measurement is in display cells rather than characters, because a Vietnamese
//! title is cut with `…` and must never be split inside a glyph.
//!
//! Nothing here chooses a language: the page carries the one the run speaks, and
//! every word this module paints — the title, the filters, the state of a
//! session, the keys and the help — is looked up in it.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::lang::{self, Lang};
use crate::mouse::{self, Hover};
use crate::sessions::{Attention, Column, Kind, ListLine, Page, Place, PreviewRow, Row, Sort};
use crate::{
    ASSIST_TEXT, CYAN, ERR, GROUP, NOTE, OK, PROMPT, RULE, SELECT_BG, SELECT_TEXT, TOOL_DETAIL,
    USER_TEXT,
};

/// The page keeps one blank column on either side, so no glyph of it touches
/// the edge of the terminal.
const MARGIN: u16 = 1;
/// The fewest columns the page is drawn with a preview: 80. The preview carries
/// the stored conversation of the chosen session and takes two fifths of the
/// width, so below this it would crowd out the names and times the list is there
/// to show, and the list needs the room more than the reader needs the preview.
const WITH_PREVIEW: u16 = 80;
/// The fewest columns the page is drawn with a folder column: 100. The folders
/// go before the preview, because the column is only how a reader filters the
/// list while the preview is the session itself, so a narrow window keeps the
/// facts about the session it is showing and loses the way to filter between
/// them.
const WITH_FOLDERS: u16 = 100;
/// The least room a session name keeps for itself before the muted folder and
/// time earn their space on the same row.
const MIN_NAME: usize = 8;
/// Blank cells between two foot messages, so neither reads as one sentence.
const GAP: u16 = 4;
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
/// How far a child session is drawn in from the column a top-level row starts
/// in: one level of the family tree, which is also the lead of its branch mark.
const INDENT: u16 = 2;
/// The cells the branch mark `├ ` or `└ ` takes before a child's own glyph. The
/// glyph keeps its column so a child's state reads exactly like its parent's.
const BRANCH_W: u16 = 2;
/// The blank cells between the key (or mark) a help row is about and the words
/// that say what it does.
const HELP_GUTTER: u16 = 2;
/// The mark before the reader's own line in the preview, in the colour the
/// composer uses for its prompt: the same mark in the same tone is what makes a
/// stored prompt read as a prompt here.
const USER_MARK: &str = "> ";
/// The mark a message that was steered into a running turn wears.
const STEER_MARK: &str = "↳ ";
/// How far a step or a note is indented. A step is detail of the turn above it
/// rather than words of its own, so it sits under them and not beside them.
const STEP_INDENT: &str = "  ";
/// The marks the page draws, in the order it ranks them: one line of the help
/// screen each, and the drawing order is the ladder the whole page uses, so a
/// reader who learns the list here reads the list anywhere.
const HELP_MARKS: [Attention; 6] = [
    Attention::OpenElsewhere,
    Attention::Waiting,
    Attention::Working,
    Attention::Failed,
    Attention::Unread,
    Attention::NothingNew,
];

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
///
/// `hover` is what the pointer is over, if it is over something the page answers
/// a click on: the row it names is painted as the place a press would land, and
/// a row it does not name is painted exactly as it always was.
///
/// Every word of the frame — the title, the search field, the filter line, the
/// state of a session, the keys at the foot and the help screen — is read from
/// the language the page carries, so one language is never mixed with the other
/// in the same frame.
pub(crate) fn draw(
    frame: &mut Frame,
    area: Rect,
    page: &mut Page,
    here: Here<'_>,
    now: i64,
    hover: Option<Hover>,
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

    let painted = paint(frame.buffer_mut(), &plan, page, here, now, hover);
    // The help screen stands where the columns were, so nothing on it is a
    // folder or a session: the frame reports no place to click at all, and a
    // pointer over the keys cannot open what it is only reading about.
    if page.help() {
        return Layout::empty();
    }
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

/// How the row being painted is tinted: by nothing, by the cursor that is on it,
/// or by the pointer that rests over it.
///
/// The three are one ladder because only one answer is ever true of a row: the
/// pointer outranks the cursor, so a reader who points at the row their cursor
/// is already on sees where the mouse is rather than a band mixing the two.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Band {
    /// Neither the cursor nor the pointer is on this row.
    Plain,
    /// The cursor is on it: the selection's band, laid under the row's own tones.
    Selected,
    /// The pointer is over it: the pointer's tint, which re-tones the whole row.
    Hovered,
}

impl Band {
    /// The band one row is drawn in. `hovered` is the caller's answer to whether
    /// the row it is drawing is the row the pointer names.
    fn of(picked: bool, hovered: bool) -> Band {
        match (hovered, picked) {
            (true, _) => Band::Hovered,
            (false, true) => Band::Selected,
            (false, false) => Band::Plain,
        }
    }

    /// One run of the row, in the tone the band gives it.
    ///
    /// The pointer's band replaces the run's own colour instead of tinting it:
    /// what the reader is looking at then is the row as one target, not the
    /// difference between two of its words.
    fn tint(self, style: Style) -> Style {
        match self {
            Band::Plain => style,
            Band::Selected => style.bg(SELECT_BG.color()),
            Band::Hovered => mouse::hover_style(),
        }
    }

    /// The one glyph that names the row — a folder's state mark, a session's
    /// state glyph, the fold mark of a run of steps — which the pointer lights in
    /// the accent while the rest of the row goes bright under it.
    fn accent(self, style: Style) -> Style {
        match self {
            Band::Hovered => mouse::hover_accent(),
            _ => self.tint(style),
        }
    }

    /// What the whole row is cleared to before its runs are written, or nothing
    /// when this row wears no band.
    ///
    /// Clearing first is what makes the band one strip across the column: the
    /// runs then write their own tones over it, and every cell no run reached —
    /// the blank cells after a short name, the gap before the rule — is left in
    /// the band's colour rather than in the page's blank.
    fn strip(self) -> Option<Style> {
        match self {
            Band::Plain => None,
            _ => Some(self.tint(ink(SELECT_TEXT))),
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
fn paint(
    buf: &mut Buffer,
    plan: &Plan,
    page: &Page,
    here: Here<'_>,
    now: i64,
    hover: Option<Hover>,
) -> Painted {
    let lang = page.lang();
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
        put(
            buf,
            plan.title_y,
            plan.left,
            plan.width,
            lang::sessions::TITLE.of(lang),
            style,
        );
    }
    if plan.search_y < plan.bottom {
        // The rename field takes the search line while it is open. The two are
        // never typed into at once, and one place for "what I am typing now" is
        // what keeps the reader's eye where their keys went.
        match page.rename_input() {
            Some(text) => draw_rename(buf, plan.search_y, plan.left, plan.width, text),
            None => draw_search(buf, plan.search_y, plan.left, plan.width, page, lang),
        }
    }
    if plan.filter_y < plan.bottom {
        draw_filter(buf, plan.filter_y, plan.left, plan.width, page, lang);
    }

    // The help screen stands in for the three columns rather than sitting on
    // top of them: it is the same page answering a different question, and a
    // popup over a list nobody can act on would only half hide work.
    if page.help() {
        draw_help(buf, plan.body, lang);
        if plan.foot_y >= plan.body.top() && plan.foot_y < plan.bottom {
            draw_foot(buf, plan.foot_y, plan.left, plan.width, page);
        }
        return Painted {
            rows: Vec::new(),
            folders: Vec::new(),
            preview_text: Rect::new(0, 0, 0, 0),
        };
    }

    // The rules run the height of the body only: a rule through the chrome
    // would cut the title and the search field in half.
    for x in &plan.rules {
        for y in plan.body.top()..plan.body.bottom() {
            put(buf, y, *x, 1, "│", ink(RULE));
        }
    }

    let folders = match plan.folders {
        Some(rect) => draw_folders(buf, rect, page, hover),
        None => Vec::new(),
    };
    let rows = draw_list(buf, plan.list, page, here, now, hover);
    let preview_text = match plan.preview {
        Some(rect) => draw_preview(buf, rect, page, here, hover),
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
fn draw_search(buf: &mut Buffer, y: u16, x: u16, width: u16, page: &Page, lang: Lang) {
    // The space after the slash belongs to the field, so the query starts where
    // the placeholder starts and the caret sits right after the last character.
    let (text, style, caret) = if page.query().is_empty() && !page.searching() {
        (
            lang::sessions::SEARCH.of(lang).to_string(),
            ink(NOTE),
            false,
        )
    } else {
        (
            format!(" {}", page.query()),
            ink(USER_TEXT),
            page.searching(),
        )
    };
    draw_field(buf, Rect::new(x, y, width, 1), '/', &text, style, caret);
}

/// The rename field: the `r` that opened it, then the name as it is being
/// edited, with the caret always on. It is the search field's shape on purpose —
/// one line under the title, one key in front of it, one caret at the end — so a
/// reader who has typed in one already knows where they are.
fn draw_rename(buf: &mut Buffer, y: u16, x: u16, width: u16, text: &str) {
    let row = Rect::new(x, y, width, 1);
    draw_field(buf, row, 'r', &format!(" {text}"), ink(USER_TEXT), true);
}

/// A one-line field on `row`, opened by `key`: the key in the prompt's tone,
/// then what was typed, then the caret when the field is live. The caret is a
/// drawn cell rather than a terminal cursor, so the page owns it whether or not
/// the terminal has one to give.
fn draw_field(buf: &mut Buffer, row: Rect, key: char, text: &str, style: Style, caret: bool) {
    put(buf, row.y, row.x, row.width, &key.to_string(), ink(PROMPT));
    let field_x = row.x.saturating_add(1);
    let field_w = row.width.saturating_sub(1);
    let drawn = fit(text, field_w as usize);
    let used = drawn.width() as u16;
    put(buf, row.y, field_x, field_w, &drawn, style);
    if caret {
        let caret_x = field_x.saturating_add(used);
        put(
            buf,
            row.y,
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
fn draw_filter(buf: &mut Buffer, y: u16, x: u16, width: u16, page: &Page, lang: Lang) {
    let filters = page.filters();
    let sort = match filters.sort {
        Sort::Activity => lang::sessions::SORT_ACTIVITY,
        Sort::Name => lang::sessions::SORT_NAME,
    };
    // The sort is always on: the list is always ordered by one thing or the
    // other, so this filter is never drawn as if it were off.
    let pieces = [
        ('s', sort.of(lang), true),
        ('.', lang::sessions::ARCHIVED.of(lang), filters.archived),
        (
            'c',
            lang::sessions::THIS_FOLDER.of(lang),
            filters.this_folder,
        ),
        ('g', lang::sessions::GONE.of(lang), filters.gone),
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
fn draw_folders(
    buf: &mut Buffer,
    rect: Rect,
    page: &Page,
    hover: Option<Hover>,
) -> Vec<(u16, usize)> {
    let mut painted = Vec::new();
    if rect.width == 0 || rect.height == 0 {
        return painted;
    }
    let width = rect.width as usize;
    let lang = page.lang();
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
        // A folder row is a target of its own, so the pointer tints the one row
        // it names and nothing else: the `›` still says which folder the list is
        // filtered to, hovered or not.
        let band = match hover == Some(Hover::Folder(y)) {
            true => Band::Hovered,
            false => Band::Plain,
        };
        if let Some(strip) = band.strip() {
            blank(buf, Rect::new(rect.x, y, rect.width, 1), strip);
        }
        if chosen {
            let marker = if live {
                ink(CYAN)
            } else {
                ink(GROUP).add_modifier(Modifier::DIM)
            };
            put(buf, y, rect.x, 1, "›", band.tint(marker));
        }

        // The count is right-aligned against the rule, so a reader can run down
        // the column of numbers, and the mark sits one blank cell before it, so
        // every folder row ends in the same shape: `aivora-code ◐ 4`.
        let count = folder.count.to_string();
        let count_w = count.width();
        if width <= count_w {
            put(buf, y, rect.x, rect.width, &count, band.tint(ink(GROUP)));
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
            put(buf, y, rect.x, rect.width, &count, band.tint(ink(GROUP)));
            painted.push((y, at));
            continue;
        }

        let label_style = band.tint(if chosen {
            if live {
                ink(SELECT_TEXT)
            } else {
                ink(GROUP)
            }
        } else {
            ink(NOTE)
        });
        // The row that stands for every directory is the page's own word for
        // it; the others are the project's name, which is nobody's to translate.
        let named = match folder.path.is_none() {
            true => lang::sessions::ALL.of(lang),
            false => folder.label.as_str(),
        };
        let label = fit(named, label_w);
        put(buf, y, label_x, label_w as u16, &label, label_style);
        let mark = folder.attention.glyph().to_string();
        put(
            buf,
            y,
            mark_x,
            1,
            &mark,
            band.accent(glyph_ink(folder.attention)),
        );
        put(
            buf,
            y,
            count_x,
            count_w as u16,
            &count,
            band.tint(ink(GROUP)),
        );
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
    hover: Option<Hover>,
) -> Vec<(u16, usize)> {
    let lang = page.lang();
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
            ListLine::Session { at, place, hidden } => {
                let Some(row) = visible.get(*at) else {
                    break;
                };
                let picked = *at == page.selected();
                // The pointer's row is the row drawn at the screen row it names.
                // A hover on a row this frame did not paint — one the scroll
                // pushed away, or the blank line a short list leaves — names
                // nothing here, so it tints nothing.
                let hovered = matches!(hover, Some(Hover::Session(hovered)) if hovered == y);
                let band = Band::of(picked, hovered);
                if let Some(strip) = band.strip() {
                    // The band covers the whole column rather than the words,
                    // so the row does not read as a ragged edge.
                    blank(buf, Rect::new(rect.x, y, rect.width, 1), strip);
                }
                // A child is drawn one level in under the session that started
                // it, and the branch mark leads the row where a top-level row
                // leads with its glyph. The glyph itself keeps its column, so a
                // child's state reads exactly like its parent's.
                // A child's glyph starts one indent and one branch mark in; a
                // top-level row's starts in the column the page's margin gives
                // it.
                let branch = branch_of(*place);
                let mut indent = 0;
                if !branch.is_empty() {
                    let style = band.tint(match picked {
                        true => ink(NOTE).add_modifier(Modifier::DIM),
                        false => ink(NOTE),
                    });
                    let branch_x = rect.x.saturating_add(INDENT);
                    put(buf, y, branch_x, BRANCH_W, branch, style);
                    indent = INDENT + BRANCH_W;
                }
                let glyph_x = rect.x.saturating_add(indent);
                let attention = attention_of(page, row, here);
                let glyph = attention.glyph().to_string();
                // The state glyph is what names the row, so it keeps the accent
                // under the pointer while the rest of the row goes bright.
                let glyph_style = band.accent(glyph_ink(attention));
                put(buf, y, glyph_x, 1, &glyph, glyph_style);
                // The session this process is driving is marked ahead of its
                // name, so the reader knows which row they came from without
                // reading the titles.
                if row.id == here.id {
                    let mark_style = band.tint(ink(CYAN));
                    put(
                        buf,
                        y,
                        glyph_x.saturating_add(LEAD),
                        MARK_W - 1,
                        MARK,
                        mark_style,
                    );
                }

                // Everything to the right of the glyph and the mark.
                let lead = glyph_x.saturating_sub(rect.x).saturating_add(LEAD + MARK_W);
                let room = width.saturating_sub(lead as usize);
                if room == 0 {
                    painted.push((y, *at));
                    continue;
                }
                let (tail, tail_w) =
                    pick_tail(&tail_of(row, now, lang), &time_of(row, now, lang), room);
                let show_tail = tail_w > 0;
                let name_room = if show_tail { room - tail_w - 1 } else { room };
                // A folded group says after its name how many rows it is
                // holding. The count keeps room of its own, but the name is
                // never squeezed out for it: a count with nothing named in
                // front of it tells the reader nothing at all.
                let folded = match hidden {
                    0 => String::new(),
                    count => format!(" +{count}"),
                };
                let folded_w = folded.width();
                let (name_w, folded) = match name_room >= folded_w + MIN_NAME {
                    true => (name_room - folded_w, folded),
                    false => (name_room, String::new()),
                };
                let muted = band.tint(match picked {
                    true => ink(SELECT_TEXT).add_modifier(Modifier::DIM),
                    false => ink(NOTE),
                });
                let text_style = band.tint(match picked {
                    true => ink(SELECT_TEXT),
                    false => ink(USER_TEXT),
                });
                let name = fit(row.name(), name_w);
                let name_used = name.width();
                put(
                    buf,
                    y,
                    rect.x.saturating_add(lead),
                    name_w as u16,
                    &name,
                    text_style,
                );
                if !folded.is_empty() {
                    let folded_x = rect.x.saturating_add(lead).saturating_add(name_used as u16);
                    put(buf, y, folded_x, folded_w as u16, &folded, muted);
                }
                if show_tail {
                    // The folder and the time sit against the rule, so the eye
                    // can run down one column of times instead of hunting for
                    // each row's.
                    let tail_x = rect.x.saturating_add(lead + name_room as u16 + 1);
                    put(buf, y, tail_x, tail_w as u16, &tail, muted);
                }
                painted.push((y, *at));
            }
        }
    }
    painted
}

/// The mark that leads a child row: `├ ` while a sibling still follows it and
/// `└ ` when it is the last of its family. A top-level row is led by nothing,
/// which is why this answers an empty string rather than nothing at all: the
/// caller draws the mark and the indent together, or neither.
fn branch_of(place: Place) -> &'static str {
    match place {
        Place::Root => "",
        Place::Middle => "├ ",
        Place::Last => "└ ",
    }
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
fn draw_preview(
    buf: &mut Buffer,
    rect: Rect,
    page: &Page,
    here: Here<'_>,
    hover: Option<Hover>,
) -> Rect {
    let nothing = Rect::new(0, 0, 0, 0);
    if rect.width == 0 || rect.height == 0 {
        return nothing;
    }
    let lang = page.lang();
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
            let status = status_of(lang, attention_of(page, row, here));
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
        draw_preview_row(buf, at, text.x, text.width, row, hover, lang);
    }
    text
}

/// One row of the conversation, drawn the way what wrote it deserves: the
/// reader's own words behind the prompt's mark, the answer as plain speech, a
/// step and a note indented and muted, and a run of steps as one summary the
/// reader can open.
///
/// Only a row that answers a click takes the pointer's tint: a run of two or
/// more steps folds, and everything else here — a prompt, an answer, a step
/// drawn out in the open — is prose, which the pointer leaves exactly as it was.
fn draw_preview_row(
    buf: &mut Buffer,
    y: u16,
    x: u16,
    width: u16,
    row: &PreviewRow,
    hover: Option<Hover>,
    lang: Lang,
) {
    let band = match row {
        // A one-step run is a summary the reader cannot fold, so it is a fact to
        // read rather than a place to press, and it is not offered as one.
        PreviewRow::Steps { count, .. } if *count >= 2 && hover == Some(Hover::Preview(y)) => {
            Band::Hovered
        }
        _ => Band::Plain,
    };
    if let Some(strip) = band.strip() {
        blank(buf, Rect::new(x, y, width, 1), strip);
    }
    match row {
        PreviewRow::Line { kind, text } => match kind {
            Kind::User => {
                // The mark in the prompt's colour and the words in the tone
                // speech is read in, so a stored prompt is told apart from the
                // answer without reading a word of either.
                let spans = [
                    (USER_MARK, band.tint(ink(PROMPT))),
                    (text.as_str(), band.tint(ink(USER_TEXT))),
                ];
                put_spans(buf, y, x, width, &spans);
            }
            Kind::Steer => {
                // The same treatment as a prompt with the mark the transcript
                // gives it: a line that turned the turn it arrived in is not a
                // new question, and the arrow says where it landed without a
                // word of explanation.
                let spans = [
                    (STEER_MARK, band.tint(ink(PROMPT))),
                    (text.as_str(), band.tint(ink(USER_TEXT))),
                ];
                put_spans(buf, y, x, width, &spans);
            }
            Kind::Agent => put(buf, y, x, width, text, band.tint(ink(ASSIST_TEXT))),
            Kind::Tool | Kind::ToolResult | Kind::Note => {
                // A step, its answer and a harness note are detail: they sit
                // under the turn they belong to, in the muted tones of detail
                // rather than of speech.
                let tone = match kind {
                    Kind::Note => NOTE,
                    _ => TOOL_DETAIL,
                };
                let line = format!("{STEP_INDENT}{text}");
                put(buf, y, x, width, &line, band.tint(ink(tone)));
            }
        },
        PreviewRow::Steps { count, open, .. } => {
            let (mark, hint) = if *open {
                ('▾', lang::sessions::STEPS_OPEN)
            } else {
                ('▸', lang::sessions::STEPS_CLOSED)
            };
            // The mark spelling out that the row opens is the row's own glyph,
            // so it is the one run the pointer leaves in the accent; the count is
            // the one number worth reading, and the rest is the muted summary.
            let lead = lang::sessions::STEPS_LEAD.of(lang);
            let glyph = mark.to_string();
            let number = count.to_string();
            let spans = [
                (glyph.as_str(), band.accent(ink(GROUP))),
                (lead, band.tint(ink(GROUP))),
                (number.as_str(), band.tint(ink(USER_TEXT))),
                (hint.of(lang), band.tint(ink(GROUP))),
            ];
            put_spans(buf, y, x, width, &spans);
        }
    }
}

/// The key help: every key the page answers and what it does, then every mark it
/// draws and what each one says.
///
/// It is drawn into the body the three columns would have filled, on the page's
/// own margin, and it stops at the foot of that body instead of scrolling: a
/// reader opens it to read it whole, and a window too short for the whole of it
/// still shows the beginning of each block in the order the page teaches them.
fn draw_help(buf: &mut Buffer, rect: Rect, lang: Lang) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    // Both blocks line up on one column, the widest key of the list, so the
    // marks under it start where the keys do and the two read as one page
    // rather than as two lists that happen to be near each other.
    let column = lang::sessions::KEY_HELP
        .iter()
        .map(|(key, _)| key.width())
        .chain(std::iter::once(1))
        .max()
        .unwrap_or(1);
    let mut y = rect.y;
    y = match help_title(buf, rect, y, lang::sessions::HELP_KEYS.of(lang)) {
        Some(next) => next,
        None => return,
    };
    for (key, does) in lang::sessions::KEY_HELP {
        y = match help_row(buf, rect, y, column, key, ink(CYAN), does.of(lang)) {
            Some(next) => next,
            None => return,
        };
    }
    // One blank row between the blocks: they are two lists of different things,
    // and running them together would make a mark read as a key.
    y = match help_title(
        buf,
        rect,
        y.saturating_add(1),
        lang::sessions::HELP_MARKS.of(lang),
    ) {
        Some(next) => next,
        None => return,
    };
    for mark in HELP_MARKS {
        y = match help_row(
            buf,
            rect,
            y,
            column,
            &mark.glyph().to_string(),
            glyph_ink(mark),
            status_of(lang, mark),
        ) {
            Some(next) => next,
            None => return,
        };
    }
}

/// The heading of one block of the help, in the page title's own tone. Answers
/// the row below it, or nothing once the block has no room to start in.
fn help_title(buf: &mut Buffer, rect: Rect, y: u16, title: &str) -> Option<u16> {
    if y >= rect.bottom() {
        return None;
    }
    let style = ink(CYAN).add_modifier(Modifier::BOLD);
    put(buf, y, rect.x, rect.width, title, style);
    Some(y.saturating_add(1))
}

/// One line of the help: a key or a mark in its own tone, then what it does.
///
/// Both halves are painted through the same cut, so a line too long for the
/// window ends in one `…` instead of two half-words. Answers the row below it,
/// or nothing when the block has reached the foot of the page.
fn help_row(
    buf: &mut Buffer,
    rect: Rect,
    y: u16,
    column: usize,
    lead: &str,
    lead_style: Style,
    text: &str,
) -> Option<u16> {
    if y >= rect.bottom() {
        return None;
    }
    // The lead is padded to the column and followed by the gutter, so every
    // line's words start in the same cell however long the key is.
    let pad = column
        .saturating_sub(lead.width())
        .saturating_add(HELP_GUTTER as usize);
    let head = format!("  {lead}{}", " ".repeat(pad));
    let used = put_cells(buf, y, rect.x, rect.width, &head, lead_style);
    let text_x = rect.x.saturating_add(used);
    let text_w = rect.width.saturating_sub(used);
    put(buf, y, text_x, text_w, text, ink(USER_TEXT));
    Some(y.saturating_add(1))
}

/// The last row: what went wrong or what the binary answered, then the keys
/// that work right now.
fn draw_foot(buf: &mut Buffer, y: u16, x: u16, width: u16, page: &Page) {
    let lang = page.lang();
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
        pieces.push((lang::sessions::ELSEWHERE_FOOT.of(lang), ink(PROMPT)));
    }
    // The foot names the keys that work in the mode the page is in, and only
    // those: the search field, the rename field and the help screen each have
    // their own, and every other key is asleep behind them. The order is the
    // order the key handler takes the modes in, so the two cannot disagree
    // about which one is up.
    let keys = if page.searching() {
        lang::sessions::KEYS_SEARCH
    } else if page.help() {
        lang::sessions::KEYS_HELP
    } else if page.rename_input().is_some() {
        lang::sessions::KEYS_RENAME
    } else {
        lang::sessions::KEYS
    }
    .of(lang);
    pieces.push((keys, ink(GROUP)));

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

/// What the session is asking of the reader, as this page tells it: the page's
/// own ladder, which knows the one thing only the surface knows — a gate or a
/// question waiting on the reader for the current session — with this process's
/// running turn on top of it.
///
/// A turn running here is the truth about the current session before the store
/// has written anything, so it outranks the store's last word on it (`⊗`, `●`,
/// `○`). It gives way to the two marks this process cannot argue with: a session
/// another live process holds, and a current session that is waiting on the
/// reader for an answer, which outranks a turn the reader has been asked to
/// interrupt. The comparison is the model's own ranking, spelled out in
/// [`Attention`]'s declaration order, so the view adds a mark without inventing
/// a second order.
fn attention_of(page: &Page, row: &Row, here: Here<'_>) -> Attention {
    let said = page.attention(row);
    if row.id == here.id && here.busy && said > Attention::Waiting {
        return Attention::Working;
    }
    said
}

/// What the preview says the session is doing, in the language the page
/// speaks.
///
/// Every session has a line here, including one with nothing to report: the
/// facts below it say what the session is, and the reader should never have to
/// work out whether a missing line means "quiet" or "unknown". The ladder is the
/// one the list's marks use, and the help screen prints the very same words
/// beside its marks, so the page cannot explain a glyph two ways — a lease in
/// another live process outranks a turn here, and the two cannot both be true of
/// a healthy tree anyway, since the process holding the lease is not this one.
fn status_of(lang: Lang, attention: Attention) -> &'static str {
    let words = match attention {
        Attention::OpenElsewhere => lang::sessions::OPEN_ELSEWHERE,
        Attention::Waiting => lang::sessions::WAITING,
        Attention::Working => lang::sessions::WORKING,
        Attention::Failed => lang::sessions::FAILED,
        Attention::Unread => lang::sessions::UNREAD,
        Attention::NothingNew => lang::sessions::NOTHING_NEW,
    };
    words.of(lang)
}

/// The colour of a mark: the state it stands for, in the page's own palette
/// rather than a colour invented for it.
///
/// `◐` and `◎` share the prompt's warm orange because both are the reader's to
/// answer — one from another window, one here. `●` takes the palette's `OK`,
/// the one tone in it that says something good is waiting rather than something
/// is wrong: an unread turn is finished work the reader has not seen, and it
/// must not be coloured like a failure, nor like the cyan of a turn still
/// running, nor like the warm mark that asks them to come and answer something.
fn glyph_ink(attention: Attention) -> Style {
    match attention {
        Attention::Working => ink(CYAN),
        Attention::OpenElsewhere | Attention::Waiting => ink(PROMPT),
        Attention::Failed => ink(ERR),
        Attention::Unread => ink(OK),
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
fn tail_of(row: &Row, now: i64, lang: Lang) -> String {
    [row.folder(), time_of(row, now, lang)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<String>>()
        .join(" · ")
}

/// How long ago the session was last written, or nothing when the store never
/// dated it.
fn time_of(row: &Row, now: i64, lang: Lang) -> String {
    if row.updated > 0 {
        relative(row.updated, now, lang)
    } else {
        String::new()
    }
}

/// How long ago a session was written, in the one unit the list has room for
/// and in the language the page speaks: the count is the same number, but the
/// unit behind it is a word, and each language places it its own way.
fn relative(updated: i64, now: i64, lang: Lang) -> String {
    // A clock behind ours is not a future session; it is the same second seen
    // from two sides.
    let seconds = now.saturating_sub(updated).max(0);
    if seconds < 60 {
        return lang::sessions::NOW.of(lang).to_string();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return lang::sessions::ago(lang, minutes, lang::sessions::MINUTES);
    }
    let hours = minutes / 60;
    if hours < 24 {
        return lang::sessions::ago(lang, hours, lang::sessions::HOURS);
    }
    let days = hours / 24;
    if days < 7 {
        return lang::sessions::ago(lang, days, lang::sessions::DAYS);
    }
    lang::sessions::ago(lang, days / 7, lang::sessions::WEEKS)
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
    use ratatui::style::Color;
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

    /// Four sessions of one project, the first of which started the next two,
    /// plus one whose starter is not in the list: the shape a family reads as
    /// when the page draws it.
    fn family() -> Vec<Row> {
        let mut rows = vec![
            row("p", "chủ nhóm", "/d/Kaiyo/Project/aivora-code", NOW),
            row("c1", "con một", "/d/Kaiyo/Project/aivora-code", NOW - 60),
            row("c2", "con hai", "/d/Kaiyo/Project/aivora-code", NOW - 120),
            row("x", "mồ côi", "/d/Kaiyo/Project/aivora-code", NOW - 180),
        ];
        rows[1].parent = Some("p".to_string());
        rows[2].parent = Some("p".to_string());
        rows[3].parent = Some("không có trong danh sách".to_string());
        rows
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
        render_live_hover(page, width, height, current, busy, now, None)
    }

    /// The page with the pointer over one place: `hover` is what the surface
    /// hands `draw` while the mouse rests on a row it answers a click on.
    fn render_hover(
        page: &mut Page,
        width: u16,
        height: u16,
        current: &str,
        now: i64,
        hover: Option<Hover>,
    ) -> (Terminal<TestBackend>, Layout) {
        render_live_hover(page, width, height, current, false, now, hover)
    }

    /// The frame with both the turn and the pointer said, which is the whole of
    /// what `draw` takes beyond the page itself.
    fn render_live_hover(
        page: &mut Page,
        width: u16,
        height: u16,
        current: &str,
        busy: bool,
        now: i64,
        hover: Option<Hover>,
    ) -> (Terminal<TestBackend>, Layout) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        let mut layout = Layout::empty();
        terminal
            .draw(|frame| {
                let area = frame.area();
                layout = draw(frame, area, page, Here { id: current, busy }, now, hover);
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

    /// The style of every cell of one row of a window, in column order, so two
    /// frames can be compared where only a colour tells them apart.
    fn row_styles(terminal: &Terminal<TestBackend>, x: u16, y: u16, width: u16) -> Vec<Style> {
        let buffer = terminal.backend().buffer();
        let room = width.min(buffer.area.width.saturating_sub(x));
        (x..x.saturating_add(room))
            .map(|x| buffer[(x, y)].style())
            .collect()
    }

    /// The style of every cell of a rect, row by row, for the same reason as
    /// [`row_styles`] — over a whole column rather than one line of it.
    fn area_styles(terminal: &Terminal<TestBackend>, area: Rect) -> Vec<Style> {
        let buffer = terminal.backend().buffer();
        (area.top()..area.bottom())
            .flat_map(|y| (area.left()..area.right()).map(move |x| (x, y)))
            .map(|(x, y)| buffer[(x, y)].style())
            .collect()
    }

    /// The tint the pointer leaves behind it, as every cell of the row it is on
    /// carries it.
    fn tint() -> Option<Color> {
        mouse::hover_style().bg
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
        // The keys are the last row, and the browsing line is longer than a
        // 120-column window: it is cut with `…` rather than wrapped, which is
        // what the help screen is for. A page nobody told a language is drawn
        // in the default one, which is English.
        assert!(
            rows[29].starts_with(" ↑↓ move"),
            "the keys are the last row, in the default language: {rows:?}"
        );
        assert!(
            rows[29].ends_with('…'),
            "a foot too long for the window says so: {rows:?}"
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

    /// The whole frame follows the language the page carries, cell by cell:
    /// the title, the search field, the filter line, the keys and the help
    /// screen are one table read one way, so the same page drawn twice is two
    /// pages a reader of one language can read and no mixture of both.
    #[test]
    fn the_same_page_drawn_in_the_two_languages_does_not_read_alike() {
        let mut english = Page::new(registry(), "s1");
        assert_eq!(
            english.lang(),
            Lang::En,
            "a page nobody told a language speaks the default one"
        );
        let (en, _) = render(&mut english, 120, 30, "s1", NOW);
        let en_rows = screen(&en);

        let mut vietnamese = Page::new(registry(), "s1").with_lang(Lang::Vi);
        let (vi, _) = render(&mut vietnamese, 120, 30, "s1", NOW);
        let vi_rows = screen(&vi);

        // The default frame is English: nothing on it is Vietnamese, and the
        // four lines this page has words on say the English words.
        assert!(
            en_rows[0].trim_start().starts_with("Sessions"),
            "the title: {en_rows:?}"
        );
        assert!(
            en_rows[1].trim_start().starts_with("/ Search sessions"),
            "the search field: {en_rows:?}"
        );
        assert!(
            en_rows[2].contains("s sorted by activity"),
            "the filters: {en_rows:?}"
        );
        assert!(en_rows[29].starts_with(" ↑↓ move"), "the keys: {en_rows:?}");
        for unwanted in ["Phiên", "Tìm phiên", "di chuyển", "sắp theo"] {
            assert!(
                !en_rows
                    .join(
                        "
"
                    )
                    .contains(unwanted),
                "nothing Vietnamese on the default frame: {unwanted}"
            );
        }

        // The same cells in Vietnamese, and the same page underneath: the
        // sessions, their folders and their times are the reader's data and are
        // painted whoever is reading.
        assert!(
            vi_rows[0].trim_start().starts_with("Phiên"),
            "the title: {vi_rows:?}"
        );
        assert!(
            vi_rows[1].trim_start().starts_with("/ Tìm phiên"),
            "the search field: {vi_rows:?}"
        );
        assert!(
            vi_rows[2].contains("s sắp theo hoạt động"),
            "the filters: {vi_rows:?}"
        );
        assert!(
            vi_rows[29].starts_with(" ↑↓ di chuyển"),
            "the keys: {vi_rows:?}"
        );
        assert_ne!(en_rows, vi_rows, "the frame is not the same in both");

        // What is not the page's to word is identical in both frames: a
        // session's name and its folder are the reader's data, and the `All`
        // row that stands for every folder is the page's word.
        for name in ["quét dự án", "aivora-code"] {
            assert!(
                en_rows
                    .join(
                        "
"
                    )
                    .contains(name),
                "{name}: {en_rows:?}"
            );
            assert!(
                vi_rows
                    .join(
                        "
"
                    )
                    .contains(name),
                "{name}: {vi_rows:?}"
            );
        }
        assert!(
            en_rows.iter().any(|row| row.contains(" All ")),
            "the folder column in English: {en_rows:?}"
        );
        assert!(
            vi_rows.iter().any(|row| row.contains(" Tất cả ")),
            "and in Vietnamese: {vi_rows:?}"
        );
        assert!(
            !vi_rows
                .join(
                    "
"
                )
                .contains(" All "),
            "the English word is not left in the Vietnamese frame: {vi_rows:?}"
        );

        // The time is a count and a word, so the same second reads two ways.
        assert!(
            en_rows
                .join(
                    "
"
                )
                .contains("just now"),
            "{en_rows:?}"
        );
        assert!(
            vi_rows
                .join(
                    "
"
                )
                .contains("vừa xong"),
            "{vi_rows:?}"
        );
        assert!(
            en_rows
                .join(
                    "
"
                )
                .contains("5m ago"),
            "{en_rows:?}"
        );
        assert!(
            vi_rows
                .join(
                    "
"
                )
                .contains("5 phút trước"),
            "{vi_rows:?}"
        );

        // The help screen is the same page answering a different question, and
        // its two headings are words like any other.
        for (lang, headings) in [
            (Lang::En, ("Keys", "Marks")),
            (Lang::Vi, ("Phím", "Ký hiệu")),
        ] {
            let mut page = Page::new(registry(), "s1").with_lang(lang);
            page.toggle_help();
            let (terminal, _) = render(&mut page, 200, 40, "s1", NOW);
            let rows = screen(&terminal);
            for heading in [headings.0, headings.1] {
                assert!(
                    rows.iter().any(|row| row.trim() == heading),
                    "{heading} is a heading of the {lang:?} help: {rows:?}"
                );
            }
        }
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

    /// A session another session started is drawn one level in under it, behind
    /// the branch mark that says whether a sibling still follows, and it keeps
    /// its own state glyph one column past the mark so a child's state reads
    /// exactly like its parent's.
    #[test]
    fn a_child_is_drawn_under_its_parent_behind_a_branch_mark() {
        let mut rows = family();
        rows[1].state = State::Working;
        let mut page = Page::new(rows, "p");
        let (terminal, layout) = render(&mut page, 120, 30, "p", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;

        let parent = painted_row(&layout, &page, "p");
        let middle = painted_row(&layout, &page, "c1");
        let last = painted_row(&layout, &page, "c2");
        let orphan = painted_row(&layout, &page, "x");

        // A top-level row leads with its glyph; a child leads with the indent
        // and the branch, and then the glyph, which has not moved out of its
        // place relative to the name that follows it.
        assert_eq!(cells(&terminal, list_x, parent, 2), "○ ", "{parent}");
        assert_eq!(cells(&terminal, list_x, middle, 4), "  ├ ", "{middle}");
        assert_eq!(cells(&terminal, list_x, last, 4), "  └ ", "{last}");
        assert_eq!(
            cells(&terminal, list_x + 4, middle, 1),
            "◉",
            "the child's own glyph, in its own column"
        );
        assert_eq!(
            cells(&terminal, list_x, orphan, 2),
            "○ ",
            "a starter nobody can see leaves its child an ordinary row"
        );

        // The names are one level and one mark in, and the siblings line up, so
        // a family reads as one block.
        let parent_name = column_of(&terminal, parent, (list_x, list_w), "chủ nhóm");
        let middle_name = column_of(&terminal, middle, (list_x, list_w), "con một");
        let last_name = column_of(&terminal, last, (list_x, list_w), "con hai");
        assert_eq!(
            middle_name,
            parent_name + INDENT + BRANCH_W,
            "a child's name is one level in"
        );
        assert_eq!(last_name, middle_name, "siblings line up");

        // The branch is a quiet mark of structure; the tone of the row belongs
        // to the state glyph, which keeps its own.
        let branch_x = column_of(&terminal, middle, (list_x, list_w), "├");
        assert_eq!(
            style_at(&terminal, branch_x, middle).fg,
            Some(NOTE.color()),
            "the branch mark is muted"
        );
        assert_eq!(
            style_at(&terminal, list_x + 4, middle).fg,
            Some(CYAN.color()),
            "and the working child keeps its own tone"
        );
        assert!(cells(&terminal, list_x, middle, list_w).contains("con một"));
    }

    /// A group folded away keeps its parent's row and says on it how many rows
    /// it is holding, after the name and in the row's muted tone; an open group
    /// says nothing, because its children are drawn on lines of their own.
    #[test]
    fn a_folded_group_says_how_many_rows_it_is_holding() {
        let mut page = Page::new(family(), "p");
        page.fold_children();
        // Off the band, so the count can be read in the tone it is drawn in
        // rather than in the tone a selected row paints over it.
        page.step(1);
        let (terminal, layout) = render(&mut page, 120, 30, "p", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;

        let parent = painted_row(&layout, &page, "p");
        let line = cells(&terminal, list_x, parent, list_w);
        assert!(
            line.contains("chủ nhóm +2"),
            "the count follows the name: {line:?}"
        );
        let count_x = column_of(&terminal, parent, (list_x, list_w), "+2");
        assert_eq!(
            style_at(&terminal, count_x, parent).fg,
            Some(NOTE.color()),
            "the count is a note on the name, not a second name"
        );

        // The two children are not painted at all: a folded group is one row.
        let painted: Vec<String> = layout
            .rows
            .iter()
            .map(|(_, at)| page.visible()[*at].id.clone())
            .collect();
        assert_eq!(painted, vec!["p".to_string(), "x".to_string()]);

        // Opening it again puts the children back and takes the count away. The
        // cursor walks back up to the parent first, because `Space` folds the
        // group of the row it is on and an ordinary row has none.
        page.step(-1);
        page.fold_children();
        let (terminal, layout) = render(&mut page, 120, 30, "p", NOW);
        assert_eq!(layout.rows.len(), 4);
        assert!(
            !screen(&terminal).iter().any(|row| row.contains("+2")),
            "an open group hides nothing, so it counts nothing"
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
        let mut page = Page::new(rows.clone(), "s1").with_lang(Lang::Vi);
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
            let mut page = Page::new(rows.clone(), current).with_lang(Lang::Vi);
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
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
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
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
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
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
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
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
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

    /// The foot names the keys of the mode the page is in — browsing,
    /// searching, renaming, or the help screen — and only those, because a key
    /// that is asleep is not a key the page can answer.
    #[test]
    fn the_foot_names_the_keys_of_the_mode_the_page_is_in() {
        // Browsing: every key that works while the list has them, said in full
        // on a window wide enough to hold the whole line.
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
        let (terminal, _) = render(&mut page, 200, 30, "s1", NOW);
        let foot = cells(&terminal, 1, 29, 198);
        assert!(
            foot.contains(
                "↑↓ di chuyển · ← thư mục · Enter mở · n phiên mới · / tìm · a lưu trữ · r đổi tên · u chưa đọc · Space gập · s . c g bộ lọc · ? trợ giúp · Esc đóng"
            ),
            "the archive, rename, unread, fold and help keys are offered now: {foot:?}"
        );

        // Searching: the field's own keys, and none of the list's, which do
        // nothing until the field gives them back.
        page.begin_search();
        let (terminal, _) = render(&mut page, 200, 30, "s1", NOW);
        let foot = cells(&terminal, 1, 29, 198);
        assert!(
            foot.starts_with("↑↓ di chuyển · →/Enter mở · Esc rời ô tìm"),
            "{foot:?}"
        );
        for asleep in ["n phiên mới", "Space gập", "trợ giúp"] {
            assert!(
                !foot.contains(asleep),
                "the list's keys are not offered mid-search: {asleep} in {foot:?}"
            );
        }
        page.end_search();

        // Renaming: one line, saved or dropped.
        assert!(page.begin_rename());
        let (terminal, _) = render(&mut page, 200, 30, "s1", NOW);
        let foot = cells(&terminal, 1, 29, 198);
        assert!(foot.starts_with("Enter lưu · Esc hủy"), "{foot:?}");
        assert!(
            !foot.contains("Space gập"),
            "the list is not being driven while the name is edited: {foot:?}"
        );
        page.cancel_rename();

        // The help screen: the one key that closes it.
        page.toggle_help();
        let (terminal, _) = render(&mut page, 200, 30, "s1", NOW);
        let foot = cells(&terminal, 1, 29, 198);
        assert!(foot.starts_with("? hoặc Esc đóng"), "{foot:?}");
        assert!(
            !foot.contains("Enter lưu"),
            "and no other mode's keys: {foot:?}"
        );
    }

    /// The help screen lists every key the page answers with what it does and
    /// every mark it draws with what each one says, and it stands where the
    /// three columns were: nothing on it is a folder or a session to click.
    #[test]
    fn the_help_screen_lists_every_working_key_and_every_mark() {
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
        page.toggle_help();
        let (terminal, layout) = render(&mut page, 200, 40, "s1", NOW);
        let rows = screen(&terminal);
        let text = rows.join("\n");

        // Every line of the help the page hands over is drawn, key and words.
        assert!(
            text.contains(lang::sessions::HELP_KEYS.of(Lang::Vi)),
            "the keys are headed in the page's language: {rows:?}"
        );
        assert!(
            text.contains(lang::sessions::HELP_MARKS.of(Lang::Vi)),
            "and so are the marks: {rows:?}"
        );
        for (key, does) in lang::sessions::KEY_HELP {
            assert!(text.contains(key), "{key} is missing from {rows:?}");
            let does = does.of(Lang::Vi);
            assert!(text.contains(does), "{key}'s line is missing: {rows:?}");
        }
        // And the keys the page answers are all of them: a key that quietly left
        // the list would otherwise leave this test nothing to fail on.
        for key in [
            "↑ ↓",
            "←",
            "→ Enter",
            "n",
            "/",
            "a",
            "r",
            "u",
            "Space",
            "s . c g",
            "?",
            "Esc",
        ] {
            assert!(
                lang::sessions::KEY_HELP
                    .iter()
                    .any(|(listed, _)| *listed == key),
                "{key} has no line of its own"
            );
        }

        // The marks, in the ladder's order, each with the words the preview's
        // status line uses, so the page explains a glyph one way only.
        let glyphs: String = HELP_MARKS.iter().map(|mark| mark.glyph()).collect();
        assert_eq!(glyphs, "◐◎◉⊗●○", "every mark the list can draw");
        for mark in HELP_MARKS {
            let glyph = mark.glyph().to_string();
            let (y, line) = rows
                .iter()
                .enumerate()
                .find(|(_, line)| line.trim_start().starts_with(&glyph))
                .unwrap_or_else(|| panic!("{mark:?} has no line: {rows:?}"));
            assert!(
                line.contains(status_of(Lang::Vi, mark)),
                "{mark:?} should be explained as {:?}: {line:?}",
                status_of(Lang::Vi, mark)
            );
            let x = column_of(&terminal, y as u16, (0, 200), &glyph);
            assert_eq!(
                style_at(&terminal, x, y as u16).fg,
                glyph_ink(mark).fg,
                "{mark:?} keeps the tone the list paints it in"
            );
        }

        // The columns are gone in the sense that matters: there is no folder to
        // click, no session to click and no rule between them.
        assert!(!text.contains("aivora-code"), "no folder column: {rows:?}");
        assert!(layout.rows.is_empty(), "no row to click while help is up");
        assert!(layout.folders.is_empty(), "and no folder to click");
        assert_eq!(layout.preview.width, 0, "no preview column either");
        assert_eq!(layout.preview_text.width, 0);
        assert!(
            rule_columns(&terminal, 4).is_empty(),
            "a page with no columns has no rules: {:?}",
            rule_columns(&terminal, 4)
        );

        // A window too small for the whole of it is cut, never wrapped or
        // panicked over, and the page keeps its shape.
        for (width, height) in [(1u16, 1u16), (1, 12), (3, 6), (40, 8)] {
            let (terminal, _) = render(&mut page, width, height, "s1", NOW);
            assert_eq!(screen(&terminal).len(), height as usize);
        }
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

    /// The rename field takes the search line's place while it is open: the `r`
    /// that opened it in the prompt's tone, the name being edited, and the caret
    /// — the search field's shape, one line under the title, so a reader who has
    /// typed in one already knows where they are.
    #[test]
    fn the_rename_field_takes_the_search_line_while_it_is_open() {
        let mut page = Page::new(registry(), "s1");
        assert!(page.begin_rename());
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);
        assert_eq!(
            rows[1].trim_start(),
            "r quét dự án▌",
            "the field opens on the name, with the caret after it: {rows:?}"
        );
        assert!(
            !rows[1].contains("Search sessions"),
            "the search placeholder is not behind it: {rows:?}"
        );
        let key_x = column_of(&terminal, 1, (0, 120), "r");
        assert_eq!(
            style_at(&terminal, key_x, 1).fg,
            Some(PROMPT.color()),
            "the key is drawn like the slash of the search field"
        );
        let text_x = column_of(&terminal, 1, (0, 120), "quét dự án");
        assert_eq!(
            style_at(&terminal, text_x, 1).fg,
            Some(USER_TEXT.color()),
            "and the name in the tone of what the reader typed"
        );
        let caret_x = column_of(&terminal, 1, (0, 120), "▌");
        assert_eq!(
            style_at(&terminal, caret_x, 1).fg,
            Some(CYAN.color()),
            "the caret is the accent, and it is always there while editing"
        );
        assert!(
            !layout.rows.is_empty(),
            "the list is still drawn under the field"
        );

        // Typing and backspacing move the caret with the text.
        for character in " mới".chars() {
            page.type_rename(character);
        }
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        assert_eq!(screen(&terminal)[1].trim_start(), "r quét dự án mới▌");
        page.backspace_rename();
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        assert_eq!(screen(&terminal)[1].trim_start(), "r quét dự án mớ▌");

        // `Esc` puts the search line back, and the name the session had.
        page.cancel_rename();
        let (terminal, _) = render(&mut page, 120, 30, "s1", NOW);
        let rows = screen(&terminal);
        assert_eq!(
            rows[1].trim_start(),
            "/ Search sessions",
            "the field is gone: {rows:?}"
        );
        assert!(
            !rows[1].contains('▌'),
            "and it took its caret with it: {rows:?}"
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
        let mut page = Page::new(rows, "s1").with_lang(Lang::Vi);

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
        assert!(
            foot.contains(lang::sessions::ELSEWHERE_FOOT.of(Lang::Vi)),
            "{foot:?}"
        );
        assert!(
            foot.contains("↑↓ di chuyển"),
            "the keys still follow it: {foot:?}"
        );
    }

    /// An unread turn is `●` in the palette's good-news tone and a current
    /// session waiting on the reader is `◎` in the prompt's: two marks that sit
    /// apart from the cyan of a turn still running, and the page says the
    /// waiting one in words under the preview as well.
    #[test]
    fn an_unread_row_is_a_filled_circle_and_a_waiting_one_names_itself() {
        let mut rows = registry();
        rows[1].unread = true;
        let mut page = Page::new(rows, "s1").with_lang(Lang::Vi);
        page.set_waiting(true);
        let (terminal, layout) = render(&mut page, 120, 30, "s1", NOW);
        let rules = rule_columns(&terminal, 4);
        let list_x = rules[0] + 1;

        let unread = painted_row(&layout, &page, "s2");
        assert_eq!(
            cells(&terminal, list_x, unread, 1),
            "●",
            "a finished turn nobody has read"
        );
        assert_eq!(
            style_at(&terminal, list_x, unread).fg,
            Some(OK.color()),
            "unread has a tone of its own, and it is not the tone of a failure"
        );

        let current = painted_row(&layout, &page, "s1");
        assert_eq!(
            cells(&terminal, list_x, current, 1),
            "◎",
            "the current session, while the gate is waiting on the reader"
        );
        assert_eq!(
            style_at(&terminal, list_x, current).fg,
            Some(PROMPT.color()),
            "and it is the prompt's tone, because it is the reader's to answer"
        );

        // The preview says the same thing in words, so the mark and the line
        // under the name cannot disagree.
        let right_x = rules[1] + 1;
        let right_w = 118 - rules[1];
        assert!(
            cells(&terminal, right_x, 4, right_w).starts_with("Chờ bạn trả lời"),
            "the status line: {:?}",
            cells(&terminal, right_x, 4, right_w)
        );

        // A turn running here does not take `◎` back from a reader who owes an
        // answer; once they have answered, `◉` is what a running turn shows.
        let (terminal, layout) = render_live(&mut page, 120, 30, "s1", true, NOW);
        assert_eq!(
            cells(&terminal, list_x, painted_row(&layout, &page, "s1"), 1),
            "◎",
            "waiting outranks a turn running in this process"
        );
        page.set_waiting(false);
        let (terminal, layout) = render_live(&mut page, 120, 30, "s1", true, NOW);
        assert_eq!(
            cells(&terminal, list_x, painted_row(&layout, &page, "s1"), 1),
            "◉",
            "the answer given, the turn is what is left to say"
        );
        assert_eq!(
            cells(&terminal, list_x, painted_row(&layout, &page, "s2"), 1),
            "●",
            "and another row's unread turn is unaffected by any of it"
        );
    }

    /// Every scale the list prints, and the same second reading as now.
    #[test]
    fn the_relative_time_covers_every_scale_the_list_prints() {
        let en = Lang::En;
        assert_eq!(relative(NOW, NOW, en), "just now", "the same second is now");
        assert_eq!(
            relative(NOW - 59, NOW, en),
            "just now",
            "a minute is not up"
        );
        assert_eq!(relative(NOW - 30, NOW, en), "just now");
        assert_eq!(
            relative(NOW + 30, NOW, en),
            "just now",
            "a clock behind ours"
        );
        assert_eq!(relative(NOW - 60, NOW, en), "1m ago");
        assert_eq!(relative(NOW - 5 * 60, NOW, en), "5m ago");
        assert_eq!(relative(NOW - 3600, NOW, en), "1h ago");
        assert_eq!(relative(NOW - 3 * 3600, NOW, en), "3h ago");
        assert_eq!(relative(NOW - 86_400, NOW, en), "1d ago");
        assert_eq!(relative(NOW - 3 * 86_400, NOW, en), "3d ago");
        assert_eq!(relative(NOW - 7 * 86_400, NOW, en), "1w ago");
        assert_eq!(relative(NOW - 15 * 86_400, NOW, en), "2w ago");
        // The count is the same in both; the unit behind it is a word, and
        // Vietnamese keeps it apart from the number.
        assert_eq!(relative(NOW - 5 * 60, NOW, Lang::Vi), "5 phút trước");
        assert_eq!(relative(NOW - 3 * 3600, NOW, Lang::Vi), "3 giờ trước");
        assert_eq!(relative(NOW - 3 * 86_400, NOW, Lang::Vi), "3 ngày trước");
        assert_eq!(relative(NOW - 7 * 86_400, NOW, Lang::Vi), "1 tuần trước");
        assert_eq!(relative(NOW, NOW, Lang::Vi), "vừa xong");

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
    /// preview at 79. That order keeps the facts about each session on a page
    /// that is merely narrow and drops only the way to filter between them, and
    /// whatever room is left never panics.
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

    /// The row the pointer rests on is tinted the whole way across its column,
    /// its state glyph kept in the accent, and no neighbour is touched. A band
    /// four words long would read as highlighted text rather than as the row a
    /// press would land on.
    #[test]
    fn a_hovered_session_row_is_one_strip_and_the_rows_beside_it_are_not() {
        let mut page = Page::new(registry(), "s1");
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        // `s2` is a session of its own, with another session above it and a
        // group header below it: three answers in one check.
        let y = painted_row(&layout, &page, "s2");

        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Session(y)));
        let rules = rule_columns(&terminal, y);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;

        let row = row_styles(&terminal, list_x, y, list_w);
        assert!(
            row.iter().all(|style| style.bg == tint()),
            "the band runs the width of the column, blank cells and all: {row:?}"
        );
        // The glyph that names the row keeps its shape and takes the accent; the
        // text under the band is the hover's own bright tone.
        assert_eq!(
            cells(&terminal, list_x, y, 1),
            "○",
            "the glyph is unchanged"
        );
        assert_eq!(
            style_at(&terminal, list_x, y).fg,
            mouse::hover_accent().fg,
            "the state glyph is the accent"
        );
        assert_eq!(
            style_at(&terminal, list_x + 4, y).fg,
            mouse::hover_style().fg,
            "the name is the band's bright text"
        );
        assert!(
            cells(&terminal, list_x, y, list_w).contains("sửa footer"),
            "and it is still the row it was"
        );

        for other in [y - 1, y + 1] {
            assert_eq!(
                row_styles(&terminal, list_x, other, list_w),
                row_styles(&plain, list_x, other, list_w),
                "row {other} is not the pointer's, so it did not move"
            );
        }
    }

    /// A folder row is a target in its own right: the pointer tints the one it
    /// names, the folder's state mark in the accent, and leaves the `All` above
    /// it and the next project below it exactly as they were.
    #[test]
    fn a_hovered_folder_row_is_tinted_alone_with_its_mark_in_the_accent() {
        let mut page = Page::new(registry(), "s1");
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        let y = layout
            .folders
            .iter()
            .map(|(row, _)| *row)
            .nth(2)
            .expect("a third folder row");

        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Folder(y)));
        let rules = rule_columns(&terminal, y);
        let (x, width) = (1u16, rules[0] - 1);

        let row = row_styles(&terminal, x, y, width);
        assert!(
            row.iter().all(|style| style.bg == tint()),
            "the folder row is one strip up to the rule: {row:?}"
        );
        assert!(
            cells(&terminal, x, y, width).contains("aivora-router"),
            "and it is the folder the pointer named"
        );
        let mark = column_of(&terminal, y, (x, width), "○");
        assert_eq!(
            style_at(&terminal, mark, y).fg,
            mouse::hover_accent().fg,
            "the mark the folder is known by is the accent"
        );

        for other in [y - 1, y + 1] {
            assert_eq!(
                row_styles(&terminal, x, other, width),
                row_styles(&plain, x, other, width),
                "row {other} is another folder, so it did not move"
            );
        }
    }

    /// The preview is a column of prose with one kind of row that answers a
    /// click in it: a run of steps that folds. That row takes the pointer's
    /// tint, with the fold mark in the accent; the prompt and the answer above
    /// and below it keep every cell they had.
    #[test]
    fn only_the_preview_row_that_takes_a_click_takes_the_pointer() {
        /// A prompt, three steps folded into one row, and an answer: three drawn
        /// rows, of which the middle one folds.
        fn steps() -> Preview {
            preview(
                "s1",
                "glm-5",
                &[
                    (Kind::User, "kiểm tra giúp anh"),
                    (Kind::Tool, "read_file src/main.rs"),
                    (Kind::Tool, "shell cargo test"),
                    (Kind::Tool, "shell cargo clippy"),
                    (Kind::Agent, "xong rồi"),
                ],
            )
        }

        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
        page.set_preview(steps());
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        let at = layout.preview_text;
        let (prompt, summary, answer) = (at.y, at.y + 1, at.y + 2);

        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
        page.set_preview(steps());
        let (terminal, _) =
            render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Preview(summary)));
        let row = row_styles(&terminal, at.x, summary, at.width);
        assert!(
            row.iter().all(|style| style.bg == tint()),
            "the summary is tinted across the column: {row:?}"
        );
        assert_eq!(
            cells(&terminal, at.x, summary, 1),
            "▸",
            "the fold mark is still the row's first cell"
        );
        assert_eq!(
            style_at(&terminal, at.x, summary).fg,
            mouse::hover_accent().fg,
            "and the pointer keeps it in the accent"
        );
        assert!(
            cells(&terminal, at.x, summary, at.width).contains("bấm để mở"),
            "the row still says what it does"
        );

        // Prose answers nothing, so a pointer over it changes nothing at all.
        for row in [prompt, answer] {
            let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
            page.set_preview(steps());
            let (terminal, _) =
                render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Preview(row)));
            assert_eq!(
                row_styles(&terminal, at.x, row, at.width),
                row_styles(&plain, at.x, row, at.width),
                "the prose on row {row} is not a click target"
            );
        }

        // Open, the run draws its steps underneath: they are prose too, so only
        // the summary above them — now a `▾` — takes the pointer.
        let mut page = Page::new(registry(), "s1");
        page.set_preview(steps());
        assert!(page.click_preview(1), "the summary row takes the click");
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        let (x, width) = (layout.preview_text.x, layout.preview_text.width);
        let summary = layout.preview_text.y + 1;
        for row in [summary + 1, summary + 2, summary + 3] {
            let mut page = Page::new(registry(), "s1");
            page.set_preview(steps());
            assert!(page.click_preview(1));
            let (terminal, _) =
                render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Preview(row)));
            assert_eq!(
                row_styles(&terminal, x, row, width),
                row_styles(&plain, x, row, width),
                "a step drawn out in the open is detail, not a target: row {row}"
            );
        }
        let mut page = Page::new(registry(), "s1");
        page.set_preview(steps());
        assert!(page.click_preview(1));
        let (terminal, _) =
            render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Preview(summary)));
        assert_eq!(cells(&terminal, x, summary, 1), "▾");
        assert_eq!(
            style_at(&terminal, x, summary).fg,
            mouse::hover_accent().fg,
            "the open run keeps its mark in the accent too"
        );

        // A one-step run cannot fold, so it is a fact to read rather than a place
        // to press, and the pointer leaves it alone.
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "glm-5",
            &[(Kind::Tool, "read_file src/main.rs")],
        ));
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        assert!(cells(&plain, layout.preview_text.x, layout.preview_text.y, 1) == "▾");
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview(
            "s1",
            "glm-5",
            &[(Kind::Tool, "read_file src/main.rs")],
        ));
        let (terminal, _) = render_hover(
            &mut page,
            120,
            30,
            "s1",
            NOW,
            Some(Hover::Preview(layout.preview_text.y)),
        );
        assert_eq!(
            row_styles(
                &terminal,
                layout.preview_text.x,
                layout.preview_text.y,
                layout.preview_text.width
            ),
            row_styles(
                &plain,
                layout.preview_text.x,
                layout.preview_text.y,
                layout.preview_text.width
            ),
            "a run of one step has nothing to open, so it is not offered"
        );
    }

    /// The pointer outranks the cursor on a row both of them are on: the reader
    /// sees where the mouse is, not a band mixing the selection into it.
    #[test]
    fn the_pointer_outranks_the_cursor_when_both_are_on_one_row() {
        let mut page = Page::new(registry(), "s1");
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        let y = painted_row(&layout, &page, "s1");
        assert_eq!(
            style_at(&plain, layout.list.x, y).bg,
            Some(SELECT_BG.color()),
            "the cursor's row wears the selection band"
        );

        let mut page = Page::new(registry(), "s1");
        let (terminal, _) = render_hover(&mut page, 120, 30, "s1", NOW, Some(Hover::Session(y)));
        let rules = rule_columns(&terminal, y);
        let list_x = rules[0] + 1;
        let list_w = rules[1] - rules[0] - 1;
        let row = row_styles(&terminal, list_x, y, list_w);
        assert!(
            row.iter().all(|style| style.bg == tint()),
            "the pointer's tint replaces the band rather than mixing with it: {row:?}"
        );
        // The mark that says "you are here" is part of the row rather than one of
        // the glyphs that name it, so it goes bright with the rest.
        assert_eq!(
            cells(&terminal, list_x, y, 5),
            "○ ▸ q",
            "the tint moved no glyph of the row"
        );
        assert_eq!(
            style_at(&terminal, list_x + 2, y).fg,
            mouse::hover_style().fg,
            "the mark follows the row's own tone"
        );
    }

    /// A frame with no pointer on it is the frame the page always painted: not
    /// one cell of the three columns wears the tint, the cursor keeps its band,
    /// and a hover that names nothing — a header, a row the scroll pushed away,
    /// and the variants this page draws nothing for — changes no style at all.
    #[test]
    fn a_frame_with_nothing_under_the_pointer_paints_what_it_always_did() {
        let mut page = Page::new(registry(), "s1");
        let (plain, layout) = render(&mut page, 120, 30, "s1", NOW);
        let regions = [layout.folders_area, layout.list, layout.preview];
        for area in regions {
            assert!(!area.is_empty(), "the columns are drawn in {area:?}");
            assert!(
                area_styles(&plain, area)
                    .iter()
                    .all(|style| style.bg != tint()),
                "no cell of {area:?} wears the pointer's tint"
            );
        }

        // A hover that names nothing at all. The first row of the list is a group
        // header, which holds no session: a short list's blank rows and the rows
        // a scroll pushed away are the same answer.
        let hoverless = [
            Some(Hover::Session(layout.list.y)),
            Some(Hover::Session(u16::MAX)),
            Some(Hover::Folder(u16::MAX)),
            Some(Hover::Preview(u16::MAX)),
            Some(Hover::SessionsLink),
            Some(Hover::Gauge),
            Some(Hover::Pin),
            None,
        ];
        for hover in hoverless {
            let mut page = Page::new(registry(), "s1");
            let (terminal, _) = render_hover(&mut page, 120, 30, "s1", NOW, hover);
            for area in regions {
                assert_eq!(
                    area_styles(&terminal, area),
                    area_styles(&plain, area),
                    "{hover:?} leaves every cell of {area:?} as it was"
                );
            }
        }
    }
}
