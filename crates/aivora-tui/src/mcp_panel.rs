//! The "MCP" dock: the servers this process configured, whether each one is on,
//! how it is reached and what it is doing — and the two rows under the list that
//! say what the chosen one is for.
//!
//! Two halves, in this order. [`Panel`] is the state machine: it holds the list
//! the caller sent, the chosen row and the row the pointer last pressed, and
//! turns one key at a time into an [`Action`] the caller carries out. Nothing
//! here reads a config file, starts a process or stops one — this is the last
//! crate in the chain, so "connect this" is a request for the caller, never
//! something this file performs. A switch lands in the copy held here first, so
//! the `[x]`/`[ ]` and the count in the title move as the reader watches, and
//! [`Panel::set_servers`] replaces the whole list when the caller answers.
//!
//! The rows are a table in the shape the `/skills` dock uses: `[x]` or `[ ]`,
//! the server's id, its transport and its state, each in a column of its own so
//! a reader can scan down one of them instead of reading across every row. The
//! name takes whatever the other two columns leave, up to [`NAME_MAX`]. A column
//! that does not fit is not drawn at all rather than drawn half: a table whose
//! rows disagree about where a column starts is worse than a table with fewer
//! columns. The state goes last because it is the longest word and the one that
//! changes; the transport gives way first when the dock narrows, because it is
//! the one word about a server that never changes — a reader learns `stdio` once
//! and reads the id and the state for the rest of the session.
//!
//! Under the list, [`PREVIEW_ROWS`] rows say what the chosen server is doing, and
//! the rule is one rule with three answers: a server whose last attempt failed
//! shows the reason, because that is the question the dock was opened to answer;
//! every other server shows how it is reached — the command it runs or the
//! endpoint it posts to — and then, on the second row, what it offers (`tools: a,
//! b, c`) or, when it offers nothing yet, the state in words. The region keeps its
//! height whether the text is two lines, one, or none, which is what stops the list
//! above it from moving as the reader walks down it.
//!
//! The list is taller than its room often enough that [`scroll`] answers where
//! the bar goes: the last column of the dock belongs to it, every row stops one
//! cell short of the frame so the two never collide, and a list that fits draws
//! no bar at all because a bar that has nothing to say is a lie about the size of
//! the list.
//!
//! The `[x]`/`[ ]` is a button of its own, as it is in the skills dock. It stands
//! in the same column on every row ([`MARK_COLUMN`], [`MARK_WIDTH`] cells wide),
//! and the pointer reaches it without the two-step the rest of the row takes: a
//! press there toggles at once, where a press on the row chooses it first and a
//! second press on that same row toggles it. Both answers are the
//! [`Action::Toggle`] the `Space` key returns, so the ways in cannot drift apart.

use crate::lang::{self, Lang};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What the dock calls itself. It is said once, at the top of the panel, in the
/// accent colour, together with what the list adds up to; the frame around the
/// dock says nothing of its own.
pub const TITLE: &str = "MCP";

/// The one line the panel says when the config names no server at all.
pub fn no_servers(lang: Lang) -> &'static str {
    lang::mcp::NO_SERVERS.of(lang)
}

/// The column the `[x]`/`[ ]` stands on, counted from the dock's first column.
///
/// A press on that column toggles the row at once — the mark is a button, not a
/// decoration — so the caller compares the pointer's column with this one before
/// it hands the row to [`Panel::click`]. The column is the same on every row, on
/// the chosen one too: the `›` moves into the gutter beside the mark rather than
/// pushing it aside.
pub const MARK_COLUMN: u16 = 3;

/// How many cells the mark takes: `[x]` and `[ ]` are the same three, so the name
/// column starts on the same cell whether the server is on or off.
pub const MARK_WIDTH: u16 = 3;

/// The column the name starts on, counted from the dock's first column: the
/// gutter, the arrow, the cell after it, the mark and the cell after that.
pub const NAME_COLUMN: u16 = MARK_COLUMN + MARK_WIDTH + 1;

/// The rows the dock keeps under the list for the chosen server's state.
///
/// Two, and always two: the region is a fixed part of the dock rather than
/// something that grows with the text, so walking the list does not move the rows
/// the reader is walking.
pub const PREVIEW_ROWS: usize = 2;

/// The cells the body of a row spends before the name column: the arrow, the gap
/// beside it, the mark and the gap after it. The dock's own gutter is not counted
/// here — [`gutter`] adds that one.
const BODY_LEAD: usize = 6;

/// The narrowest name column worth drawing. A name cut to less than this is an
/// ellipsis with a letter in front of it, and the row reads as broken.
const NAME_MIN: usize = 8;

/// The cells between two columns.
const GAP: usize = 2;

/// The most the transport column takes: `stdio` and `http` are the two words a
/// config can describe, and `stdio` is the longer of them.
const TRANSPORT_MAX: usize = 8;

/// The most the state column takes — `connected · 12 tools` and a cell to spare.
const STATE_MAX: usize = 20;

/// The most the name column takes, however wide the terminal is.
///
/// Past this the name is not the reading any more: a dock an arm wide with an id
/// at its left and a state at its right is two columns with a field of spaces
/// between them, and the eye loses the row on the way across.
const NAME_MAX: usize = 32;

/// What a server is doing, in the terms the panel draws.
///
/// The three words are the client's own — `connected`, `disabled`, `error` — and
/// `idle` is the fourth state a configured server can be in before anything has
/// asked it for a connection. The error's message travels with it because the one
/// thing a reader needs from a failed server is why it failed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum State {
    /// Configured and switched on, with no connection yet.
    Idle,
    /// The handshake is done, and the server's tools are offered.
    Connected,
    /// Switched off, in the file or for this session: never started.
    Disabled,
    /// The last attempt failed, and this is the reason the transport gave.
    Error(String),
}

impl State {
    /// The state column's word: `connected · 3 tools`, `disabled`, `error`.
    ///
    /// The count rides with the state rather than in a column of its own because
    /// it only means anything while the server is connected: a `0` beside a
    /// disabled server would read as a server that offers no tools, which is a
    /// different and much worse fact.
    pub fn label(&self, tools: usize) -> String {
        match self {
            State::Connected if tools == 1 => "connected · 1 tool".to_string(),
            State::Connected => format!("connected · {tools} tools"),
            State::Idle => "idle".to_string(),
            State::Disabled => "disabled".to_string(),
            State::Error(_) => "error".to_string(),
        }
    }

    /// Whether the server is in use, which is what the mark and the title count.
    pub fn is_on(&self) -> bool {
        !matches!(self, State::Disabled)
    }
}

/// One configured server, as the caller sends it in: what the panel needs to list
/// it, preview it and remember what the reader switched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Server {
    /// The id the config keys its `[mcp.servers.<id>]` table under, and the key
    /// every answer names it by.
    pub id: String,
    /// How it is reached, in one word: `stdio` or `http`.
    pub transport: String,
    /// The command it runs or the endpoint it posts to, already flattened by the
    /// caller to the one line the preview has room for.
    pub target: String,
    /// What it is doing right now.
    pub state: State,
    /// The tools it offers, by the name a call has to use. Empty for a server that
    /// is not connected, and honestly empty for one that offers none.
    pub tools: Vec<String>,
}

/// What the reader just asked for. The caller turns it into a connection, a stop
/// or a config write, and answers with [`Panel::set_servers`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// `Space`, a second click on the chosen row, a press on a row's mark, or the
    /// foot's `Space`: this server changed sides. The panel has already flipped
    /// its own copy, so the mark and the title are telling the truth as they are
    /// drawn.
    Toggle { id: String },
    /// `r`: list this server's tools again, which for one that is not connected is
    /// a connection with a different name.
    Reload { id: String },
    /// `Enter`: write the switches down and apply them.
    Save,
    /// `Esc`: the dock goes away.
    Close,
}

/// What one row of the frame is, for the caller's click and hover targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// A server row, by index into [`View::rows`], which is the one the frame drew.
    Row(usize),
    /// A button of the foot, by index into [`footer_acts`] and [`foot_columns`],
    /// which are index aligned with each other and with this.
    Foot(u8),
}

/// What a press on the dock asks for.
///
/// A foot button carries the key it names — [`Panel::press`] hands it straight to
/// [`Panel::key`] — while the mark of a row carries the row it stands on, because
/// that press names a server the keyboard would have had to walk to first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Exactly the key the button names, so the press and the keystroke reach the
    /// same branch of the state machine.
    Key(KeyCode),
    /// The `[x]`/`[ ]` of a row ([`MARK_COLUMN`]): flip that server now, without
    /// the choosing click a press elsewhere on the row needs.
    Toggle { row: usize },
}

/// One key of a foot: the glyphs to press, what it does, and what the dock does
/// when the pointer presses the button instead.
struct Key {
    glyph: &'static str,
    what: lang::Words,
    act: Act,
}

/// The foot, in the order it is drawn and in the order [`footer_acts`] lists it,
/// so a button's index is its position here either way.
///
/// `↑↓/jk` is one button and two directions, so a press on it is `↓`, the way a
/// reader who reached for the mouse means "the next row". The three after it are
/// the keys that change a server, and `Esc` is the way out.
const KEYS: [Key; 5] = [
    Key {
        glyph: "↑↓/jk",
        what: lang::mcp::MOVE,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "Space",
        what: lang::mcp::TOGGLE,
        act: Act::Key(KeyCode::Char(' ')),
    },
    Key {
        glyph: "r",
        what: lang::mcp::RELOAD,
        act: Act::Key(KeyCode::Char('r')),
    },
    Key {
        glyph: "Enter",
        what: lang::mcp::SAVE,
        act: Act::Key(KeyCode::Enter),
    },
    Key {
        glyph: "Esc",
        what: lang::mcp::CLOSE,
        act: Act::Key(KeyCode::Esc),
    },
];

/// The panel as the frame sees it: everything [`lines`] and [`hits`] need, and
/// nothing that can change under the borrow.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    /// The list, in the caller's order — the config's, which is by id.
    pub rows: Vec<Server>,
    /// The chosen row, an index into [`View::rows`].
    pub selected: usize,
    /// The one line the panel says back: a refusal from the caller, or the reason
    /// the list is empty.
    pub note: Option<String>,
    /// How many servers are on, out of [`View::total`].
    pub enabled: usize,
    /// How many servers the caller sent.
    pub total: usize,
    /// How many tools the servers offer between them, summed here so the title and
    /// the rows cannot disagree about it.
    pub tools: usize,
    /// The language the dock's own words are drawn in.
    pub lang: Lang,
}

/// The dock's state machine.
pub struct Panel {
    servers: Vec<Server>,
    selected: usize,
    /// The one line the panel says back to the caller that asked for something.
    /// The panel reads no config and starts no server, so whether a switch landed
    /// is the caller's news: it arrives here and is drawn on the note row.
    note: Option<String>,
    /// The row the last click landed on, while it is still the same click.
    ///
    /// A click on a row chooses it and a second click on the *same* row toggles it,
    /// which is the pair the other two docks make. Keeping the row the last click
    /// named — rather than asking whether the row was already chosen — is what
    /// stops the first click on the row the panel opened with from toggling it: a
    /// keyboard move clears this, so the pair has to be a pair.
    clicked: Option<usize>,
    /// The language the dock's own words are drawn in: the hand that opened it
    /// knows, and a dock is a view over the same run.
    lang: Lang,
}

impl Panel {
    /// A panel over `servers`, with the first row chosen.
    ///
    /// The first row rather than none: a list with no selection is a list `Space`,
    /// `r` and `Enter` cannot act on, and a reader who opened the dock to connect
    /// one server is one row away from it.
    pub fn new(servers: Vec<Server>, lang: Lang) -> Panel {
        Panel {
            servers,
            selected: 0,
            note: None,
            clicked: None,
            lang,
        }
    }

    /// Draw this dock in `lang` from the next frame on: `/lang` changes the words
    /// of a dock that is already open, without closing it.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    /// Take the list the caller answered with.
    ///
    /// The chosen row is kept by id when it survives: a write can add or drop a
    /// server, and jumping to the top then would look like the switch did not land.
    /// An answer also clears the pending note and the click pair, which described
    /// the state it replaced.
    pub fn set_servers(&mut self, servers: Vec<Server>) {
        let chosen = self.rows().get(self.selected).map(|row| row.id.clone());
        self.servers = servers;
        let rows = self.rows();
        self.selected = chosen
            .and_then(|id| rows.iter().position(|row| row.id == id))
            .unwrap_or(0);
        self.note = None;
        self.clicked = None;
    }

    /// The one line the panel says back to the caller that asked for something.
    pub fn set_note(&mut self, note: Option<String>) {
        self.note = note;
    }

    /// The panel as the frame draws it.
    pub fn view(&self) -> View {
        let rows = self.rows();
        let selected = if rows.is_empty() {
            0
        } else {
            self.selected.min(rows.len() - 1)
        };
        // An empty list says why it is empty; a note the caller wrote outranks
        // that, because the caller knows something this file does not.
        let empty = rows.is_empty().then(|| no_servers(self.lang).to_string());
        let note = self.note.clone().or(empty);
        let mut enabled = 0usize;
        let mut tools = 0usize;
        for server in &rows {
            if server.state.is_on() {
                enabled += 1;
            }
            tools = tools.saturating_add(server.tools.len());
        }
        View {
            rows,
            selected,
            note,
            enabled,
            total: self.servers.len(),
            tools,
            lang: self.lang,
        }
    }

    /// One key while the dock is open.
    ///
    /// Returns an [`Action`] once the reader has finished deciding something; a key
    /// that only moves the panel returns `None`.
    pub fn key(&mut self, code: KeyCode) -> Option<Action> {
        // A key breaks the pair a click was waiting for: two clicks are two clicks,
        // and a move in between is the reader changing their mind.
        self.clicked = None;
        match code {
            KeyCode::Esc => Some(Action::Close),
            KeyCode::Up | KeyCode::Char('k') => {
                self.step(false);
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.step(true);
                None
            }
            KeyCode::Char(' ') => self.toggle_chosen(),
            KeyCode::Enter => Some(Action::Save),
            KeyCode::Char('r') => self.reload_chosen(),
            _ => None,
        }
    }

    /// A press on one of the places [`hits`] names, carried out as the action it
    /// stands for: a foot button is the key it names, and a mark is the toggle of
    /// the row it sits on.
    pub fn press(&mut self, act: Act) -> Option<Action> {
        match act {
            Act::Key(code) => self.key(code),
            Act::Toggle { row } => self.press_mark(row),
        }
    }

    /// A click on screen row `y`, with the frame's own target list.
    ///
    /// `hits` is the list [`hits`] built for the frame on screen, so the panel
    /// answers about exactly the row the pointer landed on: a click on the title or
    /// the note is not a click on a server. One click chooses, and a second click on
    /// the same row toggles it — and spends the pair, so a third click starts over
    /// rather than toggling twice from a double click nobody meant.
    ///
    /// The foot is the one row this cannot answer, and it says so rather than guess:
    /// its five buttons share a row and a row carries no column, so the caller
    /// resolves the pointer's column with [`foot_columns`] and hands the button it
    /// found to [`Panel::press`].
    pub fn click(&mut self, y: u16, hits: &[(u16, Hit)]) -> Option<Action> {
        let hit = hits
            .iter()
            .find(|(row, _)| *row == y)
            .map(|(_, hit)| *hit)?;
        let index = match hit {
            Hit::Foot(_) => {
                self.clicked = None;
                return None;
            }
            Hit::Row(index) => index,
        };
        if index >= self.rows().len() {
            self.clicked = None;
            return None;
        }
        let again = self.clicked == Some(index);
        self.selected = index;
        self.clicked = Some(index);
        if !again {
            return None;
        }
        // The pair is spent: a third click on the same row is a fresh pair rather
        // than another toggle.
        let action = self.toggle_chosen();
        self.clicked = None;
        action
    }

    /// The list as the caller sent it, which is the list the frame draws.
    fn rows(&self) -> Vec<Server> {
        self.servers.clone()
    }

    /// ↑/↓ and `k`/`j`: one row, stopping at both ends rather than wrapping.
    /// Wrapping in a list of two is a coin toss for which way the reader meant.
    fn step(&mut self, down: bool) {
        let len = self.servers.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = if down {
            (self.selected + 1).min(len - 1)
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// `Space`: the chosen server changes sides.
    fn toggle_chosen(&mut self) -> Option<Action> {
        let id = self.rows().get(self.selected)?.id.clone();
        self.toggle(&id)
    }

    /// `r`: the chosen server lists its tools again.
    ///
    /// The panel changes nothing here: a reload either brings the server back the way
    /// it was — connected, with a tool list that may have moved — or puts it in
    /// `error` with a reason, and only the caller knows which. Flipping anything here
    /// would be a guess drawn in the mark's own column.
    fn reload_chosen(&mut self) -> Option<Action> {
        self.clicked = None;
        let id = self.rows().get(self.selected)?.id.clone();
        Some(Action::Reload { id })
    }

    /// The mark of row `row`, pressed: choose it and toggle it in one gesture.
    ///
    /// Choosing it as well is what the eye already did — the pointer is on that row
    /// — and it keeps `Space`, `r` and `Enter` pointing at the server the reader just
    /// turned on or off.
    fn press_mark(&mut self, row: usize) -> Option<Action> {
        self.clicked = None;
        let id = self.rows().get(row)?.id.clone();
        self.selected = row;
        self.toggle(&id)
    }

    /// Flip `id` in the list held here, so the mark and the title are already the
    /// new ones when the caller draws the frame.
    ///
    /// A server that is off becomes `idle` rather than `connected`: this file knows
    /// that the switch moved and nothing about whether the connection will answer,
    /// and a row claiming a connection nobody opened is the one lie that would send a
    /// reader looking for a tool that is not there.
    fn toggle(&mut self, id: &str) -> Option<Action> {
        let at = self.servers.iter().position(|server| server.id == id)?;
        let server = &mut self.servers[at];
        server.state = if server.state.is_on() {
            State::Disabled
        } else {
            State::Idle
        };
        server.tools.clear();
        self.note = None;
        Some(Action::Toggle { id: id.to_string() })
    }
}

/// How the rows of the dock divide.
///
/// [`draw`] fills from it and [`hits`] reads [`draw`], so the two cannot disagree
/// about which frame row is which server. `head` is the title, `gap` the blank line
/// that separates it from the list, `body` the rows of the list, `preview` the rows
/// the chosen server keeps under it, `note` the line that says something back,
/// `key_gap` the blank line above the foot, and `keys` whether the foot survived
/// the height.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Plan {
    head: usize,
    gap: bool,
    body: usize,
    preview: usize,
    note: bool,
    key_gap: bool,
    keys: usize,
}

/// The split for a dock `height` rows tall.
///
/// The title always survives, then the foot, then the three things the reader opened
/// the dock for, in the order they are worth a row: one row of the list, the
/// preview's two, then the note. The two blank lines are decoration and are the
/// first thing a short dock gives up, because a blank row only earns its height when
/// there are rows to separate. The list is what the reader opened, so a dock between
/// three and six rows tall spends one row on the foot and the rest on the list
/// rather than the other way round.
///
/// The preview is reserved whole or not at all. Half of it would move the list above
/// it whenever the text got shorter, which is the one thing a fixed region exists to
/// prevent — and a list with no rows has nothing to describe, so an empty list spends
/// the rows on the note instead.
fn plan(height: usize, has_note: bool, has_rows: bool) -> Plan {
    let mut plan = Plan {
        head: height.min(1),
        gap: false,
        body: 0,
        preview: 0,
        note: false,
        key_gap: false,
        keys: 0,
    };
    if height == 0 {
        return plan;
    }
    let rest = height - plan.head;
    plan.keys = usize::from(rest >= 3);
    let mut spare = rest - plan.keys;
    let first_row = usize::from(has_rows);
    if has_rows && spare >= first_row + PREVIEW_ROWS {
        plan.preview = PREVIEW_ROWS;
        spare -= PREVIEW_ROWS;
    }
    // A note costs a row, and it is worth one only when the list keeps a row of its
    // own beside it: a refusal that hides the thing it is about is worse than no
    // refusal.
    plan.note = has_note && spare > first_row;
    spare -= usize::from(plan.note);
    if spare >= 4 {
        plan.gap = true;
        plan.key_gap = true;
        plan.body = spare - 2;
    } else if spare >= 3 {
        plan.gap = true;
        plan.body = spare - 1;
    } else {
        plan.body = spare;
    }
    plan
}

/// Whether the note is drawn above the list rather than below it.
///
/// It is, for the one list that has no rows: the line that says why the list is
/// empty belongs above the foot, rather than under a list that is not there.
fn note_first(view: &View, plan: Plan) -> bool {
    plan.note && view.rows.is_empty()
}

/// The first row of the list on screen, given how many rows fit.
///
/// The chosen row is kept on screen and the list scrolls as little as it can, which
/// is what a reader watches for: rows move one at a time under a marker that stays in
/// place, rather than the page jumping a screen at a time.
fn first_visible(view: &View, room: usize) -> usize {
    if room == 0 {
        return 0;
    }
    let len = view.rows.len();
    if len <= room {
        return 0;
    }
    let selected = view.selected.min(len - 1);
    selected.saturating_sub(room - 1).min(len - room)
}

/// The cells a line occupies: display width, so a wide glyph is charged the two
/// columns it is painted in.
fn width_of(spans: &[Span<'static>]) -> usize {
    spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum()
}

/// Fit a line into `width` columns, ending a cut line with `…`.
///
/// The mark matters: a row that stops mid-name against the edge of the dock reads as
/// a rendering bug, while an ellipsis reads as a narrow terminal.
fn clip(line: Line<'static>, width: usize) -> Line<'static> {
    if width_of(&line.spans) <= width {
        return line;
    }
    if width == 0 {
        return Line::default();
    }
    let budget = width - 1;
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for span in line.spans {
        let cells = UnicodeWidthStr::width(span.content.as_ref());
        if used + cells <= budget {
            used += cells;
            out.push(span);
            continue;
        }
        let mut kept = String::new();
        for ch in span.content.chars() {
            let cells = ch.width().unwrap_or_default();
            if used + cells > budget {
                break;
            }
            used += cells;
            kept.push(ch);
        }
        out.push(Span::styled(format!("{kept}…"), span.style));
        return Line::from(out);
    }
    Line::from(out)
}

/// The dock's one column of gutter, and the fill that carries a row out to the right
/// edge of the frame.
///
/// A row is drawn as `│ › [x] docs  http  connected · 3 tools │` with the gutter as
/// the single space after the frame, and every row of the panel is filled out to
/// `width` so the chosen row's background is a band across the dock instead of a
/// highlight behind its own letters. `band` is that background, and it is applied to
/// the gutter and to the fill as well as to the words — a band with a gap in it is a
/// band nobody believes.
fn gutter(line: Line<'static>, width: usize, band: Option<Color>) -> Line<'static> {
    let fill = match band {
        Some(color) => Style::default().bg(color),
        None => Style::default(),
    };
    let body = clip(line, width.saturating_sub(1));
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(body.spans.len() + 2);
    spans.push(Span::styled(" ", fill));
    let mut used = 1;
    for span in body.spans {
        used += UnicodeWidthStr::width(span.content.as_ref());
        let style = match band {
            Some(color) => span.style.bg(color),
            None => span.style,
        };
        spans.push(Span::styled(span.content, style));
    }
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), fill));
    }
    Line::from(spans)
}

/// A blank row of the dock: the gutter and nothing else, so the frame's own
/// background shows through.
fn blank_line(width: usize) -> Line<'static> {
    Line::from(Span::styled(" ".repeat(width), Style::default()))
}

/// The title row: the name, what the list adds up to, and how many tools the servers
/// that are on offer between them.
///
/// `MCP · 2/3 bật · 5 tool` — how many servers are on, out of how many there are, and
/// the size of the surface they add to the request. The count is the whole list and
/// never part of it: a narrower dock drops columns, not servers.
fn title_line(view: &View) -> Line<'static> {
    Line::from(Span::styled(
        lang::mcp::title(view.lang, view.enabled, view.total, view.tools),
        Style::default()
            .fg(crate::CYAN.color())
            .add_modifier(Modifier::BOLD),
    ))
}

/// How the table divides, in cells, for one dock width.
///
/// A zero is a column the dock was too narrow to draw: the row says nothing there
/// rather than saying it somewhere else.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Columns {
    name: usize,
    transport: usize,
    state: usize,
}

/// What the columns are wide for a dock `width` columns wide.
///
/// The name takes whatever the other two leave, up to [`NAME_MAX`], and the two give
/// way to it in the order they are worth: the transport goes first, because it is the
/// one word about a server that never changes, then the state. The widths are read
/// off the whole list rather than off the rows on screen, so scrolling cannot make a
/// column jump sideways under the reader.
fn columns(view: &View, width: usize) -> Columns {
    // The gutter the band starts in and the last column, which belongs to the bar.
    let mut left = width.saturating_sub(BODY_LEAD + 2);
    let widest = |text: &str| UnicodeWidthStr::width(text);
    let state = view
        .rows
        .iter()
        .map(|server| widest(server.state.label(server.tools.len()).as_str()))
        .max()
        .unwrap_or(0)
        .min(STATE_MAX);
    let transport = view
        .rows
        .iter()
        .map(|server| widest(server.transport.as_str()))
        .max()
        .unwrap_or(0)
        .min(TRANSPORT_MAX);
    let mut cols = Columns::default();
    if state > 0 && left >= NAME_MIN + GAP + state {
        cols.state = state;
        left -= state + GAP;
    }
    if transport > 0 && left >= NAME_MIN + GAP + transport {
        cols.transport = transport;
        left -= transport + GAP;
    }
    cols.name = left.min(NAME_MAX);
    cols
}

/// The longest prefix of `text` that fits in `width` cells, with no mark of the
/// cut: [`fit`] adds one, and the preview builds its own.
fn cut(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let wide = ch.width().unwrap_or_default();
        if used + wide > width {
            break;
        }
        used += wide;
        out.push(ch);
    }
    out
}

/// `text` in exactly `width` cells: cut with `…` when it is longer, padded with
/// spaces when it is shorter.
///
/// The columns line up because every cell of them is written, not because the
/// terminal happens to pad — a name one cell short would otherwise pull the columns
/// after it one cell left.
fn fit(text: &str, width: usize) -> String {
    let cells = UnicodeWidthStr::width(text);
    if cells == width {
        return text.to_string();
    }
    if cells < width {
        return format!("{text}{}", " ".repeat(width - cells));
    }
    if width == 0 {
        return String::new();
    }
    format!("{}…", cut(text, width - 1))
}

/// One server row: `› [x] docs  http  connected · 3 tools`.
///
/// Every row says the same four things in the same order and in the same columns —
/// whether it is on, its id, how it is reached, what it is doing — so the column a
/// reader is looking for is in the same place on every line. A server that is off
/// keeps its id in the quiet grey rather than losing it: the row is how it is turned
/// back on.
fn row_line(server: &Server, selected: bool, cols: Columns) -> Line<'static> {
    let arrow = if selected {
        Span::styled(
            "›",
            Style::default()
                .fg(crate::CYAN.color())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(" ", Style::default())
    };
    // The mark is the row's button, so it keeps its own colour on the band too:
    // green for on, the quiet grey for off.
    let mark = if server.state.is_on() {
        Span::styled("[x]", Style::default().fg(crate::OK.color()))
    } else {
        Span::styled("[ ]", Style::default().fg(crate::NOTE.color()))
    };
    let mut spans = vec![
        arrow,
        Span::styled(" ", Style::default()),
        mark,
        Span::styled(" ", Style::default()),
    ];
    if cols.name > 0 {
        spans.push(Span::styled(
            fit(&server.id, cols.name),
            Style::default()
                .fg(if server.state.is_on() {
                    crate::ASSIST_TEXT.color()
                } else {
                    crate::NOTE.color()
                })
                .add_modifier(if selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ));
    }
    if cols.transport > 0 {
        spans.push(Span::styled(" ".repeat(GAP), Style::default()));
        spans.push(Span::styled(
            fit(&server.transport, cols.transport),
            Style::default().fg(crate::NOTE.color()),
        ));
    }
    if cols.state > 0 {
        spans.push(Span::styled(" ".repeat(GAP), Style::default()));
        spans.push(Span::styled(
            fit(&server.state.label(server.tools.len()), cols.state),
            // A failed server is the one state worth a colour of its own: it is the
            // row a reader opens the dock to find.
            Style::default().fg(match server.state {
                State::Error(_) => crate::ERR.color(),
                State::Connected => crate::OK.color(),
                _ => crate::NOTE.color(),
            }),
        ));
    }
    Line::from(spans)
}

/// `text` broken into lines of at most `width` cells, on the spaces.
///
/// Words are kept whole wherever a whole one fits: a message cut mid-word reads as a
/// rendering fault, and the dock has the width to avoid it almost always. A single
/// word wider than the row is the one case with nowhere else to go, and it is cut
/// where it stands rather than pushed onto a line that would spill.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0usize;
    for word in text.split_whitespace() {
        let cells = UnicodeWidthStr::width(word);
        if cells > width {
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
                used = 0;
            }
            out.push(cut(word, width));
            continue;
        }
        if !line.is_empty() {
            if used + 1 + cells > width {
                out.push(std::mem::take(&mut line));
                used = 0;
            } else {
                line.push(' ');
                used += 1;
            }
        }
        line.push_str(word);
        used += cells;
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// `text` on one row of `width` cells, with `…` where it was cut.
///
/// A single row rather than a wrap: the preview has two rows and one of them is
/// always the state, so a command long enough to need two rows of its own would push
/// the state off the panel. The mark says there is more, which is the whole job of a
/// one-row field.
fn one_row(text: &str, width: usize) -> String {
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    format!("{}…", cut(text, width - 1))
}

/// What the second preview row says for a server that has not failed.
///
/// A connected server lists the tools it offers — that is what a reader opening the
/// dock on a working server is looking for, and the one thing about it the table
/// cannot say. A server that is not connected says what its state means for the two
/// keys that can change it, because "disabled" on its own leaves the reader wondering
/// whether the dock can turn it back on.
fn second_row(server: &Server, lang: Lang) -> String {
    match &server.state {
        State::Connected if server.tools.is_empty() => lang::mcp::NO_TOOLS.of(lang).to_string(),
        State::Connected => format!("tools: {}", server.tools.join(", ")),
        State::Disabled => lang::mcp::OFF.of(lang).to_string(),
        // A server that is on and not connected is one the last attempt has not
        // reached yet, which `r` is the answer to.
        State::Idle => lang::mcp::IDLE.of(lang).to_string(),
        // The failed server never reaches here: its message takes both rows.
        State::Error(message) => message.clone(),
    }
}

/// The preview under the list: exactly [`PREVIEW_ROWS`] lines of at most `width`
/// cells, worked out from the chosen server's state.
///
/// The rule, in the order it is applied:
///
/// 1. a server whose last attempt failed shows the transport's own message, wrapped
///    over both rows and cut with `…` — why it failed is the question the dock was
///    opened to answer, and it is worth both rows;
/// 2. every other server shows how it is reached on the first row: the command it
///    runs or the endpoint it posts to, which is the line a reader would go and edit;
/// 3. and on the second row what it offers, which is its tool list when it is
///    connected and a sentence about the state when it is not.
///
/// Exactly two rows, and not "up to": a region that shrank to one line would pull
/// everything under it up by a row, and the reader would see the dock twitch every
/// time they pressed `j`.
fn preview_lines(view: &View, width: usize) -> Vec<String> {
    let room = width.saturating_sub(2).max(1);
    let Some(server) = view.rows.get(view.selected) else {
        return vec![String::new(); PREVIEW_ROWS];
    };
    if let State::Error(message) = &server.state {
        let wrapped = wrap(message, room);
        let mut out: Vec<String> = (0..PREVIEW_ROWS)
            .map(|at| wrapped.get(at).cloned().unwrap_or_default())
            .collect();
        if wrapped.len() > PREVIEW_ROWS {
            // The row that says it kept going spends its last cell on the mark.
            let kept = cut(&wrapped[PREVIEW_ROWS - 1], room.saturating_sub(1));
            out[PREVIEW_ROWS - 1] = format!("{}…", kept.trim_end());
        }
        return out;
    }
    vec![
        one_row(&server.target, room),
        one_row(&second_row(server, view.lang), room),
    ]
}

/// The note row. The "nothing configured" line is information and takes the muted
/// grey; every other note this panel writes came from the caller and is about
/// something that did not land, so it takes the error colour.
fn note_line(text: &str, lang: Lang) -> Line<'static> {
    let color = if text == no_servers(lang) {
        crate::NOTE.color()
    } else {
        crate::ERR.color()
    };
    Line::from(Span::styled(text.to_string(), Style::default().fg(color)))
}

/// One button of the foot, as it was drawn and as the pointer sees it.
///
/// `row` and `column` count from the dock's first row and column, and `index` is the
/// button's place in [`KEYS`], which is the place [`footer_acts`] and
/// [`foot_columns`] answer in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Press {
    row: u16,
    column: u16,
    width: u16,
    index: u8,
}

/// A foot line: the buttons it draws and where each of them sits.
///
/// A button is its key and the words beside it — the space between the two belongs to
/// the button — while the ` · ` separators between buttons belong to neither. That is
/// what a hover covers: the buttons, and nothing else.
fn foot_line(row: u16, hovered: Option<usize>, lang: Lang) -> (Line<'static>, Vec<Press>) {
    let quiet = Style::default().fg(crate::NOTE.color());
    let keyed = Style::default()
        .fg(crate::CYAN.color())
        .add_modifier(Modifier::BOLD);
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(KEYS.len() * 3);
    let mut presses: Vec<Press> = Vec::with_capacity(KEYS.len());
    let mut used = 0usize;
    for (at, key) in KEYS.iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(" · ", quiet));
            used += 3;
        }
        let (key_style, what_style) = if hovered == Some(at) {
            (crate::mouse::hover_accent(), crate::mouse::hover_style())
        } else {
            (keyed, quiet)
        };
        let what = format!(" {}", key.what.of(lang));
        let wide = UnicodeWidthStr::width(key.glyph) + UnicodeWidthStr::width(what.as_str());
        spans.push(Span::styled(key.glyph.to_string(), key_style));
        spans.push(Span::styled(what, what_style));
        presses.push(Press {
            row,
            column: used as u16,
            width: wide as u16,
            index: at as u8,
        });
        used += wide;
    }
    (Line::from(spans), presses)
}

/// The foot's row as the frame draws it: the panel's one column of gutter, the
/// buttons, and the fill that carries the row out to the right edge.
///
/// The presses come back in the frame's own columns — the gutter's column is counted
/// in — and a button the frame cut off is shortened to what it drew, or dropped when
/// nothing of it is left. A target is never pointed at a column the row does not
/// have.
fn foot_row(
    row: u16,
    hovered: Option<usize>,
    width: usize,
    lang: Lang,
) -> (Line<'static>, Vec<Press>) {
    let (line, presses) = foot_line(row, hovered, lang);
    // The gutter takes the first column, and the body is cut to what is left of the
    // row: the same arithmetic `gutter` runs, read once more for the targets. A row
    // that had to be cut spends its last cell on the ellipsis, so the cells a button
    // can still be pressed on end one column earlier than the cut itself.
    let room = width.saturating_sub(1);
    let budget = if width_of(&line.spans) > room {
        room.saturating_sub(1)
    } else {
        room
    };
    let presses = presses
        .into_iter()
        .filter_map(|press| {
            let start = press.column as usize;
            let wide = (press.width as usize).min(budget.saturating_sub(start));
            (wide > 0).then(|| Press {
                column: (start + 1) as u16,
                width: wide as u16,
                ..press
            })
        })
        .collect();
    (gutter(line, width, None), presses)
}

/// What one frame of the dock is: the rows it drew, the list rows among them, and the
/// foot buttons, all counted from the dock's first row.
///
/// The drawing and the geography are two readings of this one value, which is what
/// keeps a click target on the row the frame drew.
struct Drawn {
    lines: Vec<Line<'static>>,
    /// `(dock row, index into View::rows)`, for every row of the list on screen.
    rows: Vec<(u16, usize)>,
    foot: Vec<Press>,
}

/// The dock's rows, its list rows and its foot, built once so they cannot disagree.
fn draw(view: &View, width: u16, height: u16, hovered: Option<usize>) -> Drawn {
    let mut drawn = Drawn {
        lines: Vec::new(),
        rows: Vec::new(),
        foot: Vec::new(),
    };
    if width == 0 || height == 0 {
        return drawn;
    }
    let width = width as usize;
    let height = height as usize;
    let plan = plan(height, view.note.is_some(), !view.rows.is_empty());
    if plan.head >= 1 {
        drawn.lines.push(gutter(title_line(view), width, None));
    }
    if plan.gap {
        drawn.lines.push(blank_line(width));
    }
    let mut noted = false;
    // An empty list has no rows for a line to stand under, so the line that says why
    // it is empty goes above the foot rather than under a list that is not there.
    if note_first(view, plan) {
        if let Some(note) = view.note.as_ref() {
            drawn
                .lines
                .push(gutter(note_line(note, view.lang), width, None));
            noted = true;
        }
    }
    let cols = columns(view, width);
    let first = first_visible(view, plan.body);
    for (at, server) in view.rows.iter().enumerate().skip(first).take(plan.body) {
        let selected = at == view.selected;
        let band = selected.then(|| crate::SELECT_BG.color());
        drawn.rows.push((drawn.lines.len() as u16, at));
        drawn
            .lines
            .push(gutter(row_line(server, selected, cols), width, band));
    }
    // The chosen server's two rows, under the list and always the same two rows: the
    // rows above it are the ones the reader is walking.
    for text in preview_lines(view, width).into_iter().take(plan.preview) {
        let line = Line::from(Span::styled(
            text,
            Style::default()
                .fg(crate::NOTE.color())
                .add_modifier(Modifier::ITALIC),
        ));
        drawn.lines.push(gutter(line, width, None));
    }
    if let Some(note) = view.note.as_ref().filter(|_| plan.note && !noted) {
        drawn
            .lines
            .push(gutter(note_line(note, view.lang), width, None));
    }
    if plan.key_gap {
        drawn.lines.push(blank_line(width));
    }
    if plan.keys > 0 {
        let (line, presses) = foot_row(drawn.lines.len() as u16, hovered, width, view.lang);
        drawn.foot = presses;
        drawn.lines.push(line);
    }
    drawn.lines.truncate(height);
    // A target on a row the height cut off would be a click into nothing.
    let kept = drawn.lines.len() as u16;
    drawn.rows.retain(|(row, _)| *row < kept);
    drawn.foot.retain(|press| press.row < kept);
    drawn
}

/// Where the bar goes when the list is taller than the room it was given, and where
/// inside the list the rows on screen start.
///
/// Nothing here draws: the frame owns the widget, this module owns the arithmetic
/// that says how tall the track is and where the thumb belongs, and they are one
/// reading of the same [`draw`] that filled the rows above.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Scroll {
    /// The column of the dock the bar stands in: the last one, which every row of
    /// the table leaves free.
    pub column: u16,
    /// The first row of the list on screen, counted from the dock's first row.
    pub row: u16,
    /// How many rows the list was drawn in: the length of the track.
    pub height: u16,
    /// How many rows the list has, in all.
    pub content: usize,
    /// Which of them is the first on screen.
    pub position: usize,
    /// How many of them fit — the height, kept as a number the widget reads.
    pub viewport: usize,
}

/// The bar for a dock `width` by `height`, or nothing when the list fits.
///
/// A list that fits gets no bar: a track with no travel on it is a claim that there is
/// more to see, and the dock is small enough already without a column of punctuation
/// that means nothing.
pub fn scroll(view: &View, width: u16, height: u16) -> Option<Scroll> {
    let drawn = draw(view, width, height, None);
    let shown = drawn.rows.len();
    if shown == 0 || view.rows.len() <= shown {
        return None;
    }
    Some(Scroll {
        column: width.saturating_sub(1),
        row: drawn.rows.first().map(|(row, _)| *row)?,
        height: shown as u16,
        content: view.rows.len(),
        position: first_visible(view, shown),
        viewport: shown,
    })
}

/// The dock's rows, clipped to `width` and cut to `height`.
///
/// Nothing here indexes into a buffer or assumes a size: a one-column dock draws
/// ellipses, a dock one row tall draws only its title, and a dock with no room at all
/// draws nothing. The width here is the dock's inside — the frame is the caller's
/// business and the gutter is this module's — and every row comes out exactly `width`
/// columns wide, so the inside of the frame is one rectangle.
pub fn lines(view: &View, width: u16, height: u16) -> Vec<Line<'static>> {
    draw(view, width, height, None).lines
}

/// The same rows with the pointer on one of the five buttons of the foot, by index
/// into [`footer_acts`] and [`foot_columns`], or on nothing.
///
/// Only the button under the pointer changes: it takes the tint every click target
/// takes and keeps the accent on the key it names. Everything else in the dock is a
/// reading and looks the same either way.
pub fn lines_hovered(
    view: &View,
    width: u16,
    height: u16,
    hovered: Option<usize>,
) -> Vec<Line<'static>> {
    draw(view, width, height, hovered).lines
}

/// The foot's buttons, in the order they are drawn, so a caller that resolved the
/// pointer's column to a button knows what the button asks for.
///
/// The five are the same five in every state of the dock — an empty list has nothing
/// to toggle, but hiding the key that would toggle it is how a reader concludes the
/// key does not exist — so the view is not consulted here; the argument is carried
/// because the frame has one, and the answer stays a function of the frame rather than
/// of a constant at the call site.
pub fn footer_acts(_view: &View) -> Vec<Act> {
    KEYS.iter().map(|key| key.act).collect()
}

/// Where each button of the foot sits inside the dock: `(column, width)`, index
/// aligned with [`footer_acts`].
///
/// This is the half a click target cannot carry on its own: the foot is five buttons
/// on one row, so the caller turns the pointer's column into a button with this list
/// and the row into a [`Hit::Foot`] with [`hits`]. A button the dock was too narrow to
/// draw is shortened to the cells it kept, or left out when none of it was drawn.
pub fn foot_columns(view: &View, width: u16, height: u16) -> Vec<(u16, u16)> {
    draw(view, width, height, None)
        .foot
        .iter()
        .map(|press| (press.column, press.width))
        .collect()
}

/// Which frame row is which row of the list, and which carries the foot, for the
/// caller's click and hover targets: `(screen_row, hit)`.
///
/// `top` is the frame row the dock starts on, and the width and height are the dock's
/// inside, the same ones [`lines`] was handed, so a target can only name a row the
/// frame drew. Every button of the foot names its own row and its own index, and a
/// button the height cut off is not here at all.
pub fn hits(view: &View, width: u16, height: u16, top: u16) -> Vec<(u16, Hit)> {
    let drawn = draw(view, width, height, None);
    let mut out: Vec<(u16, Hit)> = drawn
        .rows
        .iter()
        .map(|(row, at)| (top.saturating_add(*row), Hit::Row(*at)))
        .collect();
    out.extend(
        drawn
            .foot
            .iter()
            .map(|press| (top.saturating_add(press.row), Hit::Foot(press.index))),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::widgets::Paragraph;

    /// A dock over `servers`, drawn in Vietnamese: these assertions are the
    /// Vietnamese words, and a translation that lost them should fail here.
    fn panel(servers: Vec<Server>) -> Panel {
        Panel::new(servers, Lang::Vi)
    }

    /// One server: an id, how it is reached, what it is doing, and the tools it
    /// offers.
    fn server(id: &str, transport: &str, state: State, tools: &[&str]) -> Server {
        Server {
            id: id.to_string(),
            transport: transport.to_string(),
            target: format!("{id}-target"),
            state,
            tools: tools.iter().map(|tool| (*tool).to_string()).collect(),
        }
    }

    /// Three servers: one connected with three tools, one switched off, and one whose
    /// last attempt failed.
    fn sample() -> Panel {
        panel(vec![
            server(
                "docs",
                "http",
                State::Connected,
                &["search", "read", "list"],
            ),
            server("local", "stdio", State::Disabled, &[]),
            server(
                "wiki",
                "stdio",
                State::Error("initialize failed: no such program".to_string()),
                &[],
            ),
        ])
    }

    fn text_of(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// What a row of the frame says: the gutter the panel reserves on the left and
    /// the fill that carries the row to the right edge are both taken back off, so an
    /// assertion reads the words and not the band.
    fn shown(line: &Line<'_>) -> String {
        let text = text_of(line);
        let text = text.strip_prefix(' ').unwrap_or(&text).to_string();
        text.trim_end().to_string()
    }

    fn width_of_line(line: &Line<'_>) -> usize {
        line.spans
            .iter()
            .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
            .sum()
    }

    /// The cells of a row from `column` for `width`, in display columns: what the
    /// pointer would be looking at.
    fn cells(line: &Line<'_>, column: u16, width: u16) -> String {
        let mut out = String::new();
        let mut at = 0u16;
        for span in &line.spans {
            for ch in span.content.chars() {
                if at >= column && at < column.saturating_add(width) {
                    out.push(ch);
                }
                at += 1;
            }
        }
        out
    }

    /// Where a row's one background run starts and how wide it is.
    fn tinted(line: &Line<'_>, color: Color) -> (u16, u16) {
        let mut at = 0u16;
        let mut start = None;
        let mut count = 0u16;
        for span in &line.spans {
            let wide = UnicodeWidthStr::width(span.content.as_ref()) as u16;
            if span.style.bg == Some(color) {
                start.get_or_insert(at);
                count += wide;
            }
            at += wide;
        }
        (start.unwrap_or(at), count)
    }

    /// The row of the frame a set of words was drawn on.
    fn row_saying(drawn: &[Line<'static>], text: &str) -> Option<usize> {
        drawn.iter().position(|line| shown(line).contains(text))
    }

    /// The dock as a terminal holds it: the assertions below read the frame the
    /// reader would see rather than the lines that built it, because "the columns
    /// line up" is a question about cells.
    fn painted(view: &View, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("test terminal");
        terminal
            .draw(|frame| {
                let area = frame.area();
                frame.render_widget(Paragraph::new(lines(view, width, height)), area);
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    /// One row of a painted frame, its trailing spaces taken back off.
    fn painted_row(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
        let row: String = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        row.trim_end().to_string()
    }

    /// The cells of a painted frame from `column` for `width`.
    fn painted_cells(buffer: &ratatui::buffer::Buffer, x: u16, y: u16, width: u16) -> String {
        (x..x + width).map(|at| buffer[(at, y)].symbol()).collect()
    }

    /// The row of a painted frame a set of words is drawn on.
    fn painted_line(buffer: &ratatui::buffer::Buffer, text: &str) -> u16 {
        (0..buffer.area.height)
            .find(|y| painted_row(buffer, *y).contains(text))
            .unwrap_or_else(|| panic!("{text} is on screen"))
    }

    /// (1) The table's four columns stand in the same cells on every row: the mark
    /// says on or off in its own column, the ids all start on one cell, the transports
    /// on another and the states on a third — whatever the lengths of the words above
    /// and below.
    #[test]
    fn the_table_lines_up_its_four_columns() {
        let view = sample().view();
        let frame = painted(&view, 72, 12);
        let rows: Vec<u16> = ["docs", "local", "wiki"]
            .iter()
            .map(|id| painted_line(&frame, id))
            .collect();

        // The mark: three cells of its own, `[x]` on and `[ ]` off, in the same
        // column on all three rows.
        assert_eq!(
            painted_cells(&frame, MARK_COLUMN, rows[0], MARK_WIDTH),
            "[x]"
        );
        assert_eq!(
            painted_cells(&frame, MARK_COLUMN, rows[1], MARK_WIDTH),
            "[ ]"
        );
        assert_eq!(
            painted_cells(&frame, MARK_COLUMN, rows[2], MARK_WIDTH),
            "[x]",
            "a server that failed is still switched on"
        );

        // The id, the transport and the state: one column each, read off the cells
        // rather than off the builder that meant to put them there.
        let mut ids = Vec::new();
        let mut transports = Vec::new();
        let mut states = Vec::new();
        // `find` answers in bytes and a column is a cell, so the arrow's three bytes
        // are counted back to the one cell it is painted in.
        let column = |text: &str, at: usize| text[..at].chars().count();
        for (at, row) in rows.iter().enumerate() {
            let text = painted_row(&frame, *row);
            let id = view.rows[at].id.clone();
            let starts: Vec<usize> = text.match_indices(id.as_str()).map(|(at, _)| at).collect();
            assert_eq!(starts.len(), 1, "`{id}` is on one row, once: {text:?}");
            ids.push(column(&text, starts[0]));
            transports.push(
                text.find(&view.rows[at].transport)
                    .map(|at| column(&text, at))
                    .unwrap_or_else(|| panic!("the transport is on the row: {text:?}")),
            );
            states.push(
                text.find(&view.rows[at].state.label(view.rows[at].tools.len()))
                    .map(|at| column(&text, at))
                    .unwrap_or_else(|| panic!("the state is on the row: {text:?}")),
            );
        }
        assert!(
            ids.iter().all(|at| *at as u16 == NAME_COLUMN),
            "the ids all start on one cell: {ids:?}"
        );
        assert!(
            transports.iter().all(|at| *at == transports[0]),
            "the transports all start on one cell: {transports:?}"
        );
        assert!(
            states.iter().all(|at| *at == states[0]),
            "the states all start on one cell: {states:?}"
        );
        assert!(
            transports[0] > ids[0] + "local".len(),
            "a gap between the columns: {ids:?} {transports:?}"
        );

        // A dock too narrow for everything drops the transport first and the state
        // after it, and still writes every row no wider than it was handed.
        for width in [40u16, 32, 26, 20] {
            let narrow = painted(&view, width, 12);
            for at in 0..narrow.area.height {
                assert!(
                    painted_row(&narrow, at).chars().count() <= width as usize,
                    "row {at} spilled past {width}"
                );
            }
            assert!(
                painted_row(&narrow, rows[0]).contains("docs"),
                "{width} kept the id: {:?}",
                painted_row(&narrow, rows[0])
            );
        }
        // At a sliver the mark and a cut id are still what a row is for.
        let sliver = painted(&view, 16, 12);
        assert_eq!(
            painted_cells(&sliver, MARK_COLUMN, rows[0], MARK_WIDTH),
            "[x]",
            "the mark survives the narrowest dock"
        );
        assert!(
            painted_row(&sliver, rows[0]).contains("do"),
            "{:?}",
            painted_row(&sliver, rows[0])
        );
    }

    /// (2) The state column says the three words the client uses, and a connected
    /// server carries the size of the surface it adds — the count in the title is the
    /// same number added up.
    #[test]
    fn the_three_states_read_as_the_client_names_them() {
        let view = sample().view();
        let drawn = lines(&view, 72, 12);
        let said: Vec<String> = drawn.iter().map(shown).collect();
        assert!(
            said.iter().any(|line| line.contains("connected · 3 tools")),
            "{said:?}"
        );
        assert!(
            said.iter().any(|line| line.contains("disabled")),
            "{said:?}"
        );
        assert!(said.iter().any(|line| line.contains("error")), "{said:?}");
        assert_eq!(
            shown(&drawn[0]),
            "MCP · 2/3 bật · 3 tool",
            "two servers on, one of them with three tools"
        );

        // A connected server that offers exactly one tool says `tool`, not `tools`.
        let one = self::panel(vec![server("solo", "stdio", State::Connected, &["only"])]);
        let drawn = lines(&one.view(), 72, 12);
        assert_eq!(
            shown(drawn.first().expect("a title")),
            "MCP · 1/1 bật · 1 tool"
        );
        assert!(
            shown(&drawn[2]).contains("connected · 1 tool"),
            "the column counts one tool as one tool: {:?}",
            shown(&drawn[2])
        );
    }

    /// (3) The preview answers the three cases with one rule: a failed server shows
    /// its message, every other one shows how it is reached and what it offers.
    #[test]
    fn the_preview_shows_the_failure_or_the_target_and_the_tools() {
        let mut panel = sample();
        // The two rows under the last row of the list: the region is always there.
        let under = |view: &View| {
            let drawn = lines(view, 60, 12);
            let last = hits(view, 60, 12, 0)
                .iter()
                .filter_map(|(row, hit)| matches!(hit, Hit::Row(_)).then_some(*row))
                .max()
                .expect("the list has rows");
            let preview = (last + 1) as usize;
            (
                drawn.clone(),
                shown(&drawn[preview]),
                shown(&drawn[preview + 1]),
            )
        };

        // Connected: the endpoint, then the tools it offers.
        let (_, first, second) = under(&panel.view());
        assert_eq!(first, "docs-target", "how it is reached");
        assert_eq!(second, "tools: search, read, list", "what it offers");

        // Switched off: the command, then what the state means for the keys.
        panel.key(KeyCode::Char('j'));
        let (_, first, second) = under(&panel.view());
        assert_eq!(first, "local-target");
        assert_eq!(second, "đang tắt — Space để bật lại");

        // Failed: the message takes the first row, and the second is empty when the
        // message fits — the region keeps its height either way.
        panel.key(KeyCode::Char('j'));
        let (_, first, second) = under(&panel.view());
        assert_eq!(first, "initialize failed: no such program");
        assert_eq!(second, "", "the second row stays empty rather than moving");

        let long = self::panel(vec![server(
            "long",
            "stdio",
            State::Error(
                "initialize failed: the program answered with a page of text worth reading \
                 and then some more of it still, and the rest of the page after that"
                    .to_string(),
            ),
            &[],
        )]);
        let (drawn, first, second) = under(&long.view());
        assert!(first.starts_with("initialize failed:"), "{first:?}");
        assert!(second.ends_with('…'), "the cut is marked: {second:?}");
        assert!(
            UnicodeWidthStr::width(second.as_str()) <= 58,
            "the mark fits inside the row: {second:?}"
        );
        // The region is two rows whatever it holds, and the foot is under it.
        assert!(
            drawn.iter().map(shown).any(|line| line.contains("Esc")),
            "the foot is still drawn: {drawn:?}"
        );

        // A server that is on and not connected says what `r` is for; a connected one
        // with no tools says that instead of an empty list.
        let idle = self::panel(vec![server("cold", "http", State::Idle, &[])]);
        assert_eq!(under(&idle.view()).2, "chưa kết nối — r để thử lại");
        let empty = self::panel(vec![server("bare", "http", State::Connected, &[])]);
        assert_eq!(under(&empty.view()).2, "chưa công bố tool nào");
    }

    /// (4) A list taller than its room gets a bar on the last column, and a list that
    /// fits gets none: a track with no travel on it claims there is more to see.
    #[test]
    fn a_long_list_gets_a_bar_and_a_short_one_does_not() {
        assert_eq!(scroll(&sample().view(), 60, 12), None, "three rows fit");
        assert_eq!(scroll(&panel(Vec::new()).view(), 60, 12), None);

        let servers: Vec<Server> = (0..40)
            .map(|at| {
                let id = format!("server-{at:02}");
                server(&id, "stdio", State::Connected, &["a", "b"])
            })
            .collect();
        let mut panel = panel(servers);
        for _ in 0..30 {
            panel.key(KeyCode::Char('j'));
        }
        let view = panel.view();
        let bar = scroll(&view, 60, 12).expect("the list is taller than the room");
        assert_eq!(
            bar.column, 59,
            "the last column, which every row leaves free"
        );
        assert_eq!(bar.content, 40, "the list's own length");
        assert_eq!(
            bar.height as usize, bar.viewport,
            "the track is the rows drawn"
        );

        // The bar covers exactly the rows the list was drawn in.
        let list: Vec<u16> = hits(&view, 60, 12, 0)
            .iter()
            .filter_map(|(row, hit)| matches!(hit, Hit::Row(_)).then_some(*row))
            .collect();
        assert_eq!(bar.row, *list.iter().min().expect("rows"));
        assert_eq!(bar.height as usize, list.len());
        assert!(bar.position > 0, "it scrolled: {bar:?}");
        assert!(
            bar.position <= view.selected && view.selected < bar.position + bar.viewport,
            "the chosen row is on screen: {bar:?}"
        );

        // Every row of the list leaves the bar its column, so the two never collide.
        let drawn = lines(&view, 60, 12);
        for (row, hit) in hits(&view, 60, 12, 0) {
            if matches!(hit, Hit::Row(_)) {
                assert_eq!(
                    cells(&drawn[row as usize], bar.column, 1),
                    " ",
                    "row {row} is free for the bar"
                );
            }
        }
        // And the chosen row is the one on screen: the list moved, the choice stayed.
        let said: Vec<String> = drawn.iter().map(shown).collect();
        assert!(
            said.iter().any(|line| line.contains("server-30")),
            "the chosen row is on screen: {said:?}"
        );
        assert!(
            !said.iter().any(|line| line.contains("server-00")),
            "and the top of the list scrolled away: {said:?}"
        );
    }

    /// (5) One click chooses and a second click on the same row toggles — and a move
    /// in between breaks the pair, so the first click on a row is never the toggle.
    #[test]
    fn a_second_click_on_the_same_row_toggles_and_the_first_only_chooses() {
        let mut panel = sample();
        let targets = hits(&panel.view(), 72, 12, 5);
        let second = targets
            .iter()
            .find(|(_, hit)| *hit == Hit::Row(1))
            .expect("the second row is a target")
            .0;

        assert_eq!(
            panel.click(second, &targets),
            None,
            "the first click chooses"
        );
        assert_eq!(panel.view().selected, 1);
        assert!(!panel.view().rows[1].state.is_on());

        assert_eq!(
            panel.click(second, &targets),
            Some(Action::Toggle {
                id: "local".to_string()
            }),
            "the second click toggles"
        );
        let view = panel.view();
        assert!(
            view.rows[1].state.is_on(),
            "the mark flipped here, before the caller answered"
        );
        assert_eq!(view.rows[1].state, State::Idle, "on, and not yet connected");
        assert_eq!(view.enabled, 3, "the title counts it already");

        // A key between two clicks is the reader changing their mind.
        let targets = hits(&panel.view(), 72, 12, 5);
        assert_eq!(panel.click(second, &targets), None, "chooses row 1 again");
        panel.key(KeyCode::Char('k'));
        assert_eq!(panel.click(second, &targets), None, "a pair was broken");
        assert!(panel.view().rows[1].state.is_on(), "so nothing was toggled");

        // A click on the title or on the dark below the dock names no row, and a
        // target past the end of the list is refused rather than indexed.
        let targets = hits(&panel.view(), 72, 12, 5);
        assert_eq!(panel.click(5, &targets), None, "the title is not a row");
        assert_eq!(panel.click(200, &targets), None, "nor is the dark below it");
        assert_eq!(panel.click(9, &[(9, Hit::Row(99))]), None);
        assert_eq!(panel.view().selected, 1, "and nothing moved");
    }

    /// (6) `r` asks for the chosen server to be listed again, and `Enter` asks for the
    /// switches to be written; neither flips anything here, because a reload either
    /// works or puts the server in `error` and only the caller knows which.
    #[test]
    fn r_asks_for_a_reload_and_enter_for_a_save() {
        let mut panel = sample();
        assert_eq!(
            panel.key(KeyCode::Char('r')),
            Some(Action::Reload {
                id: "docs".to_string()
            })
        );
        assert_eq!(
            panel.view().rows[0].state,
            State::Connected,
            "a reload the caller has not answered yet is not a state change"
        );

        let before = panel.view().selected;
        panel.key(KeyCode::Char('j'));
        assert_eq!(
            panel.key(KeyCode::Char('r')),
            Some(Action::Reload {
                id: "local".to_string()
            }),
            "`r` names the row the walk stopped on"
        );
        assert_eq!(
            panel.view().selected,
            before + 1,
            "`r` is a letter and not a row down"
        );
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::Save));
        assert_eq!(panel.key(KeyCode::Esc), Some(Action::Close));

        // The foot says what each of the five does, and each answers its own key.
        let view = sample().view();
        let acts = footer_acts(&view);
        assert_eq!(acts.len(), KEYS.len(), "the five the foot draws");
        assert_eq!(foot_columns(&view, 80, 12).len(), acts.len());
        let answers: Vec<Option<Action>> = acts.iter().map(|act| sample().press(*act)).collect();
        assert_eq!(answers[0], None, "`↑↓/jk` only moves");
        assert_eq!(
            answers[1],
            Some(Action::Toggle {
                id: "docs".to_string()
            }),
            "Space switches"
        );
        assert_eq!(
            answers[2],
            Some(Action::Reload {
                id: "docs".to_string()
            }),
            "`r` reloads"
        );
        assert_eq!(answers[3], Some(Action::Save), "Enter lưu");
        assert_eq!(answers[4], Some(Action::Close), "Esc đóng");

        // A press on the foot's row names the button, not the list.
        let mut panel = sample();
        let foot = hits(&panel.view(), 80, 12, 0)
            .iter()
            .find(|(_, hit)| matches!(hit, Hit::Foot(_)))
            .map(|(row, _)| *row)
            .expect("the foot is on screen");
        assert_eq!(panel.click(foot, &hits(&panel.view(), 80, 12, 0)), None);
        assert_eq!(panel.view().selected, 0, "and nothing moved");
    }

    /// (7) The mark is a button of its own: a press on it toggles at once, with no
    /// choosing click first, and it takes the selection with it so the keys follow the
    /// reader's eye.
    #[test]
    fn a_press_on_the_mark_toggles_at_once() {
        let mut panel = sample();
        assert_eq!(
            panel.press(Act::Toggle { row: 2 }),
            Some(Action::Toggle {
                id: "wiki".to_string()
            })
        );
        let view = panel.view();
        assert_eq!(view.rows[2].state, State::Disabled, "off, in one gesture");
        assert_eq!(view.selected, 2, "and chosen");
        assert_eq!(view.enabled, 1);
        // The mark stands in the same column on every row, chosen or not, and says
        // what the list holds. The rows are read off the frame's own targets, so the
        // preview under the list cannot be mistaken for one of them.
        let drawn = lines(&view, 48, 12);
        let targets = hits(&view, 48, 12, 0);
        let row = |index: usize| {
            let at = targets
                .iter()
                .find(|(_, hit)| *hit == Hit::Row(index))
                .map(|(row, _)| *row)
                .unwrap_or_else(|| panic!("row {index} is on screen"));
            &drawn[at as usize]
        };
        assert_eq!(cells(row(2), MARK_COLUMN, MARK_WIDTH), "[ ]", "off");
        assert_eq!(cells(row(0), MARK_COLUMN, MARK_WIDTH), "[x]", "on");
        assert_eq!(cells(row(1), MARK_COLUMN, MARK_WIDTH), "[ ]");

        // The mark of the row that is already chosen still toggles: it is a button,
        // not half of the click pair.
        assert_eq!(
            panel.press(Act::Toggle { row: 2 }),
            Some(Action::Toggle {
                id: "wiki".to_string()
            })
        );
        assert_eq!(panel.view().rows[2].state, State::Idle);

        // A row index past the end of the list is refused rather than indexed.
        assert_eq!(panel.press(Act::Toggle { row: 99 }), None);
        assert_eq!(panel.view().selected, 2, "and nothing moved");
    }

    /// (8) An empty list says why it is empty, offers the keys anyway, and counts from
    /// zero rather than leaving the title half-written.
    #[test]
    fn an_empty_list_says_so_and_draws_no_rows() {
        let view = self::panel(Vec::new()).view();
        assert!(view.rows.is_empty());
        assert_eq!(view.note.as_deref(), Some(no_servers(Lang::Vi)));
        assert_eq!((view.enabled, view.total, view.tools), (0, 0, 0));

        let drawn = lines(&view, 60, 12);
        assert_eq!(shown(&drawn[0]), "MCP · 0/0 bật · 0 tool");
        assert!(
            drawn
                .iter()
                .map(shown)
                .any(|line| line == no_servers(Lang::Vi)),
            "the reason is on screen: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );
        // The foot survives an empty list: a dock with no rows still says how it is
        // driven, and its buttons are still targets.
        let targets = hits(&view, 60, 12, 0);
        assert!(targets.iter().all(|(_, hit)| matches!(hit, Hit::Foot(_))));
        assert!(
            drawn
                .last()
                .is_some_and(|line| shown(line).contains("Space")),
            "the foot is the last row: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );
        // Nothing to act on: the keys that would need a row answer nothing rather
        // than indexing into an empty list.
        let mut panel = self::panel(Vec::new());
        assert_eq!(panel.press(Act::Key(KeyCode::Char(' '))), None);
        assert_eq!(panel.press(Act::Key(KeyCode::Char('r'))), None);
        assert_eq!(panel.press(Act::Toggle { row: 0 }), None);
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::Save));
        assert_eq!(panel.key(KeyCode::Esc), Some(Action::Close));
    }

    /// (9) An answer from the caller replaces the list, keeps the chosen row by id,
    /// and clears the note that described the state it replaced.
    #[test]
    fn set_servers_keeps_the_chosen_row_by_id() {
        let mut panel = sample();
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.view().rows[panel.view().selected].id, "local");
        panel.set_note(Some("đã lưu".to_string()));
        assert_eq!(panel.view().note.as_deref(), Some("đã lưu"));

        // The same three servers, renumbered and answered: the choice follows the id,
        // and the note that described the old list is gone.
        panel.set_servers(vec![
            server("wiki", "stdio", State::Connected, &["ask"]),
            server("docs", "http", State::Connected, &["search"]),
            server("local", "stdio", State::Connected, &["now", "two"]),
        ]);
        let view = panel.view();
        assert_eq!(view.selected, 2, "local, wherever it moved to");
        assert_eq!(view.rows[2].id, "local");
        assert_eq!(view.rows[2].tools.len(), 2, "the answer carries the tools");
        assert_eq!(view.note, None, "the old answer is gone");

        // A server that disappears leaves the first row chosen rather than none.
        panel.set_servers(vec![server("docs", "http", State::Connected, &[])]);
        assert_eq!(panel.view().selected, 0);
        assert_eq!(panel.view().total, 1);

        // An empty answer is an empty list, with the line that says so.
        panel.set_servers(Vec::new());
        assert_eq!(panel.view().note.as_deref(), Some(no_servers(Lang::Vi)));
    }

    /// (10) The caller's note is the one that is drawn — a refusal in the error colour,
    /// the empty-list line in the quiet grey — and it wins over the line about the empty
    /// list, because the caller knows what happened and this file does not.
    #[test]
    fn the_note_row_says_what_the_caller_said() {
        let mut panel = sample();
        panel.set_note(Some("chưa ghi được config".to_string()));
        let view = panel.view();
        let drawn = lines(&view, 60, 14);
        let at = row_saying(&drawn, "chưa ghi được config").expect("the note is on screen");
        let colours: Vec<Option<Color>> =
            drawn[at].spans.iter().map(|span| span.style.fg).collect();
        assert!(
            colours.contains(&Some(crate::ERR.color())),
            "a refusal takes the error colour: {colours:?}"
        );

        let empty = self::panel(Vec::new()).view();
        let drawn = lines(&empty, 60, 14);
        let at = row_saying(&drawn, no_servers(Lang::Vi)).expect("the line is on screen");
        let colours: Vec<Option<Color>> =
            drawn[at].spans.iter().map(|span| span.style.fg).collect();
        assert!(
            colours.contains(&Some(crate::NOTE.color())),
            "the empty-list line stays quiet: {colours:?}"
        );

        let mut panel = self::panel(Vec::new());
        panel.set_note(Some("nối lại xong".to_string()));
        assert_eq!(panel.view().note.as_deref(), Some("nối lại xong"));
        panel.set_note(None);
        assert_eq!(panel.view().note.as_deref(), Some(no_servers(Lang::Vi)));
    }

    /// (11) At a sliver, a narrow dock and a wide one, at six rows and at twelve and at
    /// twenty-four: every row is exactly the width it was handed, the chosen row is one
    /// band across the dock, and every target lies on a row inside the frame.
    #[test]
    fn every_row_fills_the_width_and_every_target_stays_inside() {
        for width in [20u16, 40, 80] {
            for height in [6u16, 12, 24] {
                for note in [false, true] {
                    let mut panel = sample();
                    if note {
                        panel.set_note(Some("không nối được".to_string()));
                    }
                    let view = panel.view();
                    let drawn = lines(&view, width, height);
                    assert!(
                        drawn.len() <= height as usize,
                        "the dock is no taller than it was handed"
                    );
                    for (at, line) in drawn.iter().enumerate() {
                        assert_eq!(
                            width_of_line(line),
                            width as usize,
                            "row {at} at {width}x{height} is exactly wide"
                        );
                    }
                    let top = 7u16;
                    let targets = hits(&view, width, height, top);
                    assert!(!targets.is_empty(), "the foot answers at {width}x{height}");
                    for (row, hit) in &targets {
                        assert!(
                            *row >= top && *row < top + drawn.len() as u16,
                            "{hit:?} at row {row} is inside the {} rows drawn",
                            drawn.len()
                        );
                        match hit {
                            Hit::Row(at) => assert!(
                                *at < view.rows.len(),
                                "row {at} names a row of the {} on screen",
                                view.rows.len()
                            ),
                            Hit::Foot(at) => {
                                assert!((*at as usize) < footer_acts(&view).len(), "a button")
                            }
                        }
                    }
                    // The chosen row is a band across the dock, and nothing else is.
                    let tint = crate::SELECT_BG.color();
                    let banded: Vec<usize> = (0..drawn.len())
                        .filter(|at| tinted(&drawn[*at], tint).1 > 0)
                        .collect();
                    assert_eq!(banded.len(), 1, "one band, one row at {width}x{height}");
                    assert_eq!(
                        tinted(&drawn[banded[0]], tint),
                        (0, width),
                        "the band starts at the frame and ends at it"
                    );
                    // A dock with no room at all draws nothing and answers nothing.
                    assert!(lines(&view, 0, 12).is_empty());
                    assert!(hits(&view, 0, 12, 0).is_empty());
                    assert!(lines(&view, 40, 0).is_empty());
                    assert!(hits(&view, 40, 0, 0).is_empty());
                }
            }
        }
    }

    /// (12) A hovered foot button is tinted on its own words and not on the ` · `
    /// beside it, and a pointer over nothing leaves every row exactly as it was.
    #[test]
    fn a_hovered_button_is_tinted_without_its_separators() {
        let view = sample().view();
        let drawn = lines(&view, 80, 14);
        assert_eq!(
            lines_hovered(&view, 80, 14, None),
            drawn,
            "no pointer, no tint"
        );

        let tint = crate::mouse::hover_style()
            .bg
            .expect("the tint is a background");
        let (column, wide) = foot_columns(&view, 80, 14)[1];
        let lit = lines_hovered(&view, 80, 14, Some(1));
        let foot = row_saying(&drawn, "đóng").expect("the foot is drawn");
        for (at, (before, after)) in drawn.iter().zip(&lit).enumerate() {
            if at != foot {
                assert_eq!(before, after, "row {at} moved under the pointer");
            }
        }
        assert_eq!(
            tinted(&lit[foot], tint),
            (column, wide),
            "the button is one run, and the dots are not in it"
        );
        assert_eq!(
            cells(&lit[foot], column, wide),
            "Space bật/tắt",
            "the tinted cells are the words"
        );
        assert_eq!(cells(&lit[foot], column - 2, 1), "·", "the dot is outside");
    }
}
