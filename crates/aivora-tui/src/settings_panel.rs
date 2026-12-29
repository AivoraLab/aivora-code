//! The "Settings" dock: the five choices this run keeps in its config file, each
//! on a row of its own with the value it holds, and a keypress away from the next.
//!
//! Two halves, in this order. [`Panel`] is the state machine: it holds the five
//! values the caller sent, the chosen row and the row the pointer last pressed,
//! and turns one key at a time into an [`Action`] the caller carries out. Nothing
//! here reads a config file or moves a gate — this is the last crate in the chain,
//! so "write this down" is a request for the caller, never something this file
//! performs. A change lands in the copy held here first, so the value on the row
//! moves as the reader watches, and [`Panel::set_settings`] replaces all five when
//! the caller answers with what the file and the gate really hold.
//!
//! The rows are a table in the shape the `/mcp` and `/skills` docks use: the name
//! of the setting on the left and its value on the right, each in a column of its
//! own so a reader can scan down the values instead of reading across every row.
//! The name takes whatever the value leaves, up to [`NAME_MAX`]; the value is
//! right-aligned against the last cell the table may use, so the four values end
//! on one column whatever their lengths, and the row is filled out to the frame's
//! edge so the chosen row's background is a band across the dock. A column that
//! does not fit is not drawn at all rather than drawn half: a table whose rows
//! disagree about where a column starts is worse than a table with fewer columns.
//!
//! Under the list, [`PREVIEW_ROWS`] rows say what the chosen setting decides. The
//! region keeps its height whether the sentence is short, long or clipped, which
//! is what stops the four rows above it from moving as the reader walks down them.
//!
//! Four rows are usually shorter than the room they are given, but not always: a
//! terminal eight rows tall still gets a dock, and a dock that could not scroll
//! would hide two settings rather than compress them. [`scroll`] is the answer —
//! the last column belongs to the bar, every row stops one cell short of the frame
//! so the two never collide, and a list that fits draws no bar at all, because a
//! bar with nothing to say is a lie about the size of the list.
//!
//! A press on a row chooses it, and a second press on the row already chosen
//! changes its value: the same pair the other two docks make, so the pointer and
//! the keyboard cannot drift apart. `Space` and `Enter` change the chosen row the
//! way the second press does, `←`/`→` walk it backwards and forwards, and `Esc` is
//! the way out.

use crate::lang::{self, Lang};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The five postures a gate can be in, spelled the way the config file spells them,
/// in the order a step walks them.
///
/// The binary asserts this list is the config crate's own before it writes one of
/// these words down: this crate depends on no other crate in the workspace, so the
/// list is written here and pinned there, rather than the surface learning the
/// config crate's vocabulary.
pub const MODES: [&str; 5] = ["read-only", "ask", "accept-edits", "full-access", "plan"];

/// The rows the dock draws, in the order it draws them.
pub const ROWS: usize = 5;

/// The column the name of a setting starts on, counted from the dock's first
/// column: the gutter, the arrow and the cell after it.
///
/// The arrow moves into the gutter beside the name rather than pushing it aside, so
/// the names stand in one column on every row, chosen or not.
pub const NAME_COLUMN: u16 = 3;

/// The rows the dock keeps under the list for the chosen setting's sentence.
///
/// One, and always one: the region is a fixed part of the dock rather than something
/// that grows with the text, so walking the list does not move the rows the reader is
/// walking.
pub const PREVIEW_ROWS: usize = 1;

/// The cells the body of a row spends before the name column: the arrow and the gap
/// beside it. The dock's own gutter is not counted here — [`gutter`] adds that one.
const BODY_LEAD: usize = 2;

/// The narrowest name column worth drawing. A name cut to less than this is an
/// ellipsis with a letter in front of it, and the row reads as broken.
const NAME_MIN: usize = 8;

/// The most the name column takes, however wide the terminal is.
///
/// Past this the name is not the reading any more: a dock an arm wide with a name at
/// its left and a value at its right is two columns with a field of spaces between
/// them, and the eye loses the row on the way across.
const NAME_MAX: usize = 28;

/// The most the value column takes — `accept-edits` and a cell to spare.
const VALUE_MAX: usize = 14;

/// The cells between two columns.
const GAP: usize = 2;

/// The word a switch is written and read as, in the config file and in the request
/// that asks the binary to write it.
///
/// `on` and `off` rather than `true` and `false`: the same two keys the panel draws,
/// so a reader reading the request and a reader reading the row are reading the same
/// thing.
pub fn switch_word(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

/// The one setting a row stands for.
///
/// The words are the config file's: [`Item::key`] is the key a request names, and
/// [`Item::from_key`] is the same key read back, so the binary and the surface cannot
/// disagree about which row a question is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    /// The language every frame and every line is drawn in.
    Language,
    /// Whether a run looks for a newer release when it starts.
    AutoUpdate,
    /// Whether the commits a run writes carry the co-author trailer.
    CoAuthor,
    /// Whether a finished turn is closed with the line that says what it cost.
    TurnLine,
    /// What the gate lets through without asking.
    Mode,
}

impl Item {
    /// The five, in the order the panel draws them and in the order a walk down the
    /// list visits them.
    pub const ALL: [Item; ROWS] = [
        Item::Language,
        Item::AutoUpdate,
        Item::CoAuthor,
        Item::TurnLine,
        Item::Mode,
    ];

    /// The key this row is asked about by, which is the name the config file keeps
    /// the choice under.
    pub fn key(self) -> &'static str {
        match self {
            Item::Language => "language",
            Item::AutoUpdate => "auto_update",
            Item::CoAuthor => "co_author",
            Item::TurnLine => "turn_line",
            Item::Mode => "mode",
        }
    }

    /// The row a key names, or `None` for a key this build does not answer.
    ///
    /// A key nobody here recognises is `None` rather than a guess, so the binary can
    /// say "that is not a setting" instead of moving one the reader never pointed at.
    pub fn from_key(word: &str) -> Option<Item> {
        Item::ALL.into_iter().find(|item| item.key() == word.trim())
    }

    /// This row's place in [`Item::ALL`], which is its place in [`View::rows`].
    pub fn index(self) -> usize {
        Item::ALL
            .iter()
            .position(|item| *item == self)
            .unwrap_or_default()
    }

    /// What the row calls the setting, in `lang`.
    pub fn name(self, lang: Lang) -> &'static str {
        match self {
            Item::Language => lang::settings::LANGUAGE.of(lang),
            Item::AutoUpdate => lang::settings::AUTO_UPDATE.of(lang),
            Item::CoAuthor => lang::settings::CO_AUTHOR.of(lang),
            Item::TurnLine => lang::settings::TURN_LINE.of(lang),
            Item::Mode => lang::settings::MODE.of(lang),
        }
    }

    /// The one sentence under the list about what this setting decides.
    pub fn hint(self, lang: Lang) -> &'static str {
        match self {
            Item::Language => lang::settings::LANGUAGE_HINT.of(lang),
            Item::AutoUpdate => lang::settings::AUTO_UPDATE_HINT.of(lang),
            Item::CoAuthor => lang::settings::CO_AUTHOR_HINT.of(lang),
            Item::TurnLine => lang::settings::TURN_LINE_HINT.of(lang),
            Item::Mode => lang::settings::MODE_HINT.of(lang),
        }
    }
}

/// The five values the panel draws, as the config file and the gate hold them.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Settings {
    /// The language the interface speaks.
    pub language: Lang,
    /// Whether a run looks for a newer release when it starts.
    pub auto_update: bool,
    /// Whether the commits a run writes carry the co-author trailer.
    pub co_author: bool,
    /// Whether a finished turn is closed with the line that says what it cost.
    pub turn_line: bool,
    /// The posture the gate decides the next tool call under, in the words
    /// [`MODES`] lists.
    pub mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        // What an installation that has configured nothing holds: English, the
        // three switches on — the documented defaults — and the gate's default
        // posture.
        Settings {
            language: Lang::default(),
            auto_update: true,
            co_author: true,
            turn_line: true,
            mode: MODES[1].to_string(),
        }
    }
}

impl Settings {
    /// What the row for `item` says, in `lang`.
    ///
    /// A switch says `on` or `off` in the language the dock speaks; the language and
    /// the posture say the word the config file spells, because those two are keys
    /// rather than sentences and a reader compares them with the file.
    pub fn value(&self, item: Item, lang: Lang) -> String {
        match item {
            Item::Language => self.language.as_str().to_string(),
            Item::AutoUpdate => lang::settings::on_off(lang, self.auto_update).to_string(),
            Item::CoAuthor => lang::settings::on_off(lang, self.co_author).to_string(),
            Item::TurnLine => lang::settings::on_off(lang, self.turn_line).to_string(),
            Item::Mode => self.mode.clone(),
        }
    }
}

/// What the reader just asked for. The caller turns it into a write, and answers with
/// [`Panel::set_settings`].
///
/// Each variant carries the value the row was just moved to, because the panel has
/// already moved its own copy: the frame is telling the truth about the row while the
/// write is still on its way.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// The language changed: every frame after this one is drawn in it.
    Language(Lang),
    /// The self-update switch moved.
    AutoUpdate(bool),
    /// The commit trailer switch moved.
    CoAuthor(bool),
    /// The turn line's switch moved.
    TurnLine(bool),
    /// The gate's posture moved. The word is one of [`MODES`].
    Mode(String),
    /// `Esc`: the dock goes away.
    Close,
}

/// What one row of the frame is, for the caller's click and hover targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// A setting row, by index into [`View::rows`], which is the one the frame drew.
    Row(usize),
    /// A button of the foot, by index into [`footer_acts`] and [`foot_columns`],
    /// which are index aligned with each other and with this.
    Foot(u8),
}

/// What a press on the dock asks for.
///
/// A foot button carries the key it names — [`Panel::press`] hands it straight to
/// [`Panel::key`] — so a press there and a keystroke reach the same branch of the
/// state machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Exactly the key the button names.
    Key(KeyCode),
}

/// One key of a foot: the glyphs to press, what it does, and what the dock does when
/// the pointer presses the button instead.
struct Key {
    glyph: &'static str,
    what: lang::Words,
    act: Act,
}

/// The foot, in the order it is drawn and in the order [`footer_acts`] lists it, so a
/// button's index is its position here either way.
///
/// `↑↓/jk` is one button and two directions, so a press on it is `↓`, the way a reader
/// who reached for the mouse means "the next row"; `←→` is the same bargain and
/// answers `→`, the value ahead. `Space/Enter` is one button because the two keys do
/// one thing, and `Esc` is the way out. There is no `save` button: every change is
/// written down as it is made, so a key that wrote them all again would be a key with
/// nothing left to write.
const KEYS: [Key; 4] = [
    Key {
        glyph: "↑↓/jk",
        what: lang::settings::MOVE,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "←→",
        what: lang::settings::VALUE,
        act: Act::Key(KeyCode::Right),
    },
    Key {
        glyph: "Space/Enter",
        what: lang::settings::CHANGE,
        act: Act::Key(KeyCode::Char(' ')),
    },
    Key {
        glyph: "Esc",
        what: lang::settings::CLOSE,
        act: Act::Key(KeyCode::Esc),
    },
];

/// One setting as the frame draws it: which one it is, what it is called, what it
/// holds and what it decides.
///
/// The words are resolved when the view is built, so a frame drawn in Vietnamese and a
/// frame drawn in English differ in the cells themselves — which is the only thing a
/// test can compare, and the only thing a reader sees.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    /// The setting this row stands for.
    pub item: Item,
    /// What the row calls it, in the dock's language.
    pub name: String,
    /// The value it holds, in the terms [`Settings::value`] describes.
    pub value: String,
    /// The sentence under the list, about what this setting decides.
    pub hint: String,
}

/// The panel as the frame sees it: everything [`lines`] and [`hits`] need, and
/// nothing that can change under the borrow.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    /// The four rows, in [`Item::ALL`] order.
    pub rows: Vec<Row>,
    /// The chosen row, an index into [`View::rows`].
    pub selected: usize,
    /// The one line the panel says back: the reason a write did not land, or the wait
    /// a change is on.
    pub note: Option<String>,
    /// The language the dock's own words are drawn in.
    pub lang: Lang,
}

/// The dock's state machine.
pub struct Panel {
    settings: Settings,
    selected: usize,
    /// The one line the panel says back to the caller that asked for something. The
    /// panel writes no file and moves no gate, so whether a change landed is the
    /// caller's news: it arrives here and is drawn on the note row.
    note: Option<String>,
    /// The row the last click landed on, while it is still the same click.
    ///
    /// A click on a row chooses it and a second click on the *same* row changes it,
    /// which is the pair the other two docks make. Keeping the row the last click
    /// named — rather than asking whether the row was already chosen — is what stops
    /// the first click on the row the panel opened with from changing it: a keyboard
    /// move clears this, so the pair has to be a pair.
    clicked: Option<usize>,
    /// The language the dock's own words are drawn in: the hand that opened it knows,
    /// and a dock is a view over the same run.
    lang: Lang,
}

impl Panel {
    /// A panel over `settings`, with the first row chosen.
    ///
    /// The first row rather than none: a list with no selection is a list `Space`, `←`
    /// and `→` cannot act on, and a reader who opened the dock to change the language
    /// is one row away from it.
    pub fn new(settings: Settings, lang: Lang) -> Panel {
        Panel {
            settings,
            selected: 0,
            note: None,
            clicked: None,
            lang,
        }
    }

    /// Draw this dock in `lang` from the next frame on: `/lang` and this dock's own
    /// language row change the words of a dock that is already open, without closing
    /// it.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    /// Take the four values the caller answered with.
    ///
    /// The chosen row is kept: the four rows are the same four in the same order
    /// whatever the values say, so an answer that snapped the selection back to the
    /// top would move the reader's eye for nothing. An answer also clears the note and
    /// the click pair, which described the state it replaced.
    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
        self.selected = self.selected.min(ROWS - 1);
        self.note = None;
        self.clicked = None;
    }

    /// The one line the panel says back to the caller that asked for something.
    pub fn set_note(&mut self, note: Option<String>) {
        self.note = note;
    }

    /// The values this panel is showing, which is what the caller's next frame is
    /// built from.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The panel as the frame draws it.
    pub fn view(&self) -> View {
        View {
            rows: Item::ALL
                .iter()
                .map(|item| Row {
                    item: *item,
                    name: item.name(self.lang).to_string(),
                    value: self.settings.value(*item, self.lang),
                    hint: item.hint(self.lang).to_string(),
                })
                .collect(),
            selected: self.selected.min(ROWS - 1),
            note: self.note.clone(),
            lang: self.lang,
        }
    }

    /// One key while the dock is open.
    ///
    /// Returns an [`Action`] once the reader has changed something or asked to leave;
    /// a key that only moves the panel returns `None`.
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
            KeyCode::Left => self.change(false),
            // `Space` and `Enter` are the same key here: both change the chosen row to
            // its next value, which for a switch is the other side.
            KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => self.change(true),
            _ => None,
        }
    }

    /// A press on one of the places [`hits`] names, carried out as the action it stands
    /// for: a foot button is the key it names.
    pub fn press(&mut self, act: Act) -> Option<Action> {
        match act {
            Act::Key(code) => self.key(code),
        }
    }

    /// A click on screen row `y`, with the frame's own target list.
    ///
    /// `hits` is the list [`hits`] built for the frame on screen, so the panel answers
    /// about exactly the row the pointer landed on: a click on the title or the
    /// sentence under the list is not a click on a setting. One click chooses, and a
    /// second click on the same row changes it — and spends the pair, so a third click
    /// starts over rather than changing twice from a double click nobody meant.
    ///
    /// The foot is the one row this cannot answer, and it says so rather than guess:
    /// its buttons share a row and a row carries no column, so the caller resolves the
    /// pointer's column with [`foot_columns`] and hands the button it found to
    /// [`Panel::press`].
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
        if index >= ROWS {
            self.clicked = None;
            return None;
        }
        let again = self.clicked == Some(index);
        self.selected = index;
        self.clicked = Some(index);
        if !again {
            return None;
        }
        // The pair is spent: a third click on the same row is a fresh pair rather than
        // another change.
        let action = self.change(true);
        self.clicked = None;
        action
    }

    /// ↑/↓ and `k`/`j`: one row, stopping at both ends rather than wrapping. Wrapping
    /// in a list of four is a coin toss for which way the reader meant.
    fn step(&mut self, down: bool) {
        self.selected = if down {
            (self.selected + 1).min(ROWS - 1)
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// The chosen row's value, one step on (`forward`) or back: the one door `Space`,
    /// `Enter`, `←`, `→` and a second click all leave by.
    ///
    /// The two rings — the languages and the postures — walk and wrap; the two
    /// switches have two values and turn over, in both directions. A posture this
    /// build does not know is not a reason to stay put: the row has to answer the key
    /// with something, and the first mode of the ring is the answer that widens
    /// nothing.
    fn change(&mut self, forward: bool) -> Option<Action> {
        let item = Item::ALL[self.selected.min(ROWS - 1)];
        let action = match item {
            Item::Language => {
                let next = step_lang(self.settings.language, forward);
                self.settings.language = next;
                Action::Language(next)
            }
            Item::AutoUpdate => {
                let next = !self.settings.auto_update;
                self.settings.auto_update = next;
                Action::AutoUpdate(next)
            }
            Item::CoAuthor => {
                let next = !self.settings.co_author;
                self.settings.co_author = next;
                Action::CoAuthor(next)
            }
            Item::TurnLine => {
                let next = !self.settings.turn_line;
                self.settings.turn_line = next;
                Action::TurnLine(next)
            }
            Item::Mode => {
                let next = step_mode(&self.settings.mode, forward);
                self.settings.mode = next.clone();
                Action::Mode(next)
            }
        };
        // The row the reader just moved is the answer to whatever the last write said,
        // so the line about that write goes.
        self.note = None;
        Some(action)
    }
}

/// The language after one step, wrapping: `en → vi → en`.
fn step_lang(lang: Lang, forward: bool) -> Lang {
    let all = Lang::all();
    let at = all
        .iter()
        .position(|word| *word == lang)
        .unwrap_or_default();
    let len = all.len();
    let next = if forward {
        (at + 1) % len
    } else {
        (at + len - 1) % len
    };
    all[next]
}

/// The posture after one step through [`MODES`], wrapping at both ends.
fn step_mode(mode: &str, forward: bool) -> String {
    let len = MODES.len();
    let next = match MODES.iter().position(|word| *word == mode.trim()) {
        Some(at) if forward => (at + 1) % len,
        Some(at) => (at + len - 1) % len,
        // A word nobody here recognises starts the ring again rather than staying where
        // it is: the row is drawn with that word, and a key that moved nothing would
        // read as a key that does not work.
        None => 0,
    };
    MODES[next].to_string()
}

/// How the rows of the dock divide.
///
/// [`draw`] fills from it and [`hits`] reads [`draw`], so the two cannot disagree
/// about which frame row is which setting. `head` is the title, `gap` the blank line
/// that separates it from the list, `body` the rows of the list, `preview` the row the
/// chosen setting keeps under it, `note` the line that says something back, `key_gap`
/// the blank line above the foot, and `keys` whether the foot survived the height.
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
/// the dock for, in the order they are worth a row: one row of the list, the sentence
/// under it, then the note. The two blank lines are decoration and are the first thing
/// a short dock gives up, because a blank row only earns its height when there are
/// rows to separate. A dock between three and six rows tall spends one row on the foot
/// and the rest on the list rather than the other way round: the list is what the
/// reader opened.
fn plan(height: usize, has_note: bool) -> Plan {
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
    // A sentence about a row with no row above it is a sentence about nothing, so the
    // first row of the list is kept before the sentence is.
    if spare > PREVIEW_ROWS {
        plan.preview = PREVIEW_ROWS;
        spare -= PREVIEW_ROWS;
    }
    plan.note = has_note && spare > 1;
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

/// The first row of the list on screen, given how many rows fit.
///
/// The chosen row is kept on screen and the list scrolls as little as it can, which is
/// what a reader watches for: rows move one at a time under a marker that stays in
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
/// The mark matters: a row that stops mid-name against the edge of the dock reads as a
/// rendering bug, while an ellipsis reads as a narrow terminal.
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
/// A row is drawn as `│ › Language  en │` with the gutter as the single space after
/// the frame, and every row of the panel is filled out to `width` so the chosen row's
/// background is a band across the dock instead of a highlight behind its own letters.
/// `band` is that background, and it is applied to the gutter and to the fill as well
/// as to the words — a band with a gap in it is a band nobody believes.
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

/// A blank row of the dock: the gutter and nothing else, so the frame's own background
/// shows through.
fn blank_line(width: usize) -> Line<'static> {
    Line::from(Span::styled(" ".repeat(width), Style::default()))
}

/// The title row: what the dock calls itself, in the accent colour.
fn title_line(view: &View) -> Line<'static> {
    Line::from(Span::styled(
        lang::settings::TITLE.of(view.lang),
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
    value: usize,
}

/// What the columns are wide for a dock `width` columns wide.
///
/// The name takes whatever the value leaves, up to [`NAME_MAX`], and the value gives
/// way to it when the dock is too narrow for both: a name cut to nothing is a row a
/// reader cannot tell from the one above it, while a value alone still says what the
/// setting holds. The widths are read off the whole list rather than off the rows on
/// screen, so scrolling cannot make a column jump sideways under the reader.
fn columns(view: &View, width: usize) -> Columns {
    // The gutter the band starts in and the last column, which belongs to the bar.
    let mut left = width.saturating_sub(BODY_LEAD + 2);
    let widest = |text: &str| UnicodeWidthStr::width(text);
    let value = view
        .rows
        .iter()
        .map(|row| widest(row.value.as_str()))
        .max()
        .unwrap_or(0)
        .min(VALUE_MAX);
    let mut cols = Columns::default();
    if value > 0 && left >= NAME_MIN + GAP + value {
        cols.value = value;
        left -= value + GAP;
    }
    cols.name = left.min(NAME_MAX);
    cols
}

/// The longest prefix of `text` that fits in `width` cells, with no mark of the cut.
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

/// `text` in exactly `width` cells, against the left edge: cut with `…` when it is
/// longer, padded with spaces when it is shorter.
///
/// The columns line up because every cell of them is written, not because the terminal
/// happens to pad — a name one cell short would otherwise pull the value after it one
/// cell left.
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

/// `text` in exactly `width` cells, against the right edge: the same cells a value
/// needs to stand in one column whatever its length.
fn right(text: &str, width: usize) -> String {
    let cells = UnicodeWidthStr::width(text);
    if cells >= width {
        return fit(text, width);
    }
    format!("{}{text}", " ".repeat(width - cells))
}

/// `text` on one row of `width` cells, with `…` where it was cut.
///
/// A single row rather than a wrap: the sentence under the list has one row, and one
/// that grew to two would push the list above it off the dock. The mark says there is
/// more, which is the whole job of a one-row field.
fn one_row(text: &str, width: usize) -> String {
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    format!("{}…", cut(text, width - 1))
}

/// One setting row: `› Language  en`.
///
/// Every row says the same two things in the same order and in the same columns — what
/// the setting is called and what it holds — so the value a reader is comparing is in
/// the same place on every line.
fn row_line(row: &Row, selected: bool, cols: Columns) -> Line<'static> {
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
    let mut spans = vec![arrow, Span::styled(" ", Style::default())];
    if cols.name > 0 {
        spans.push(Span::styled(
            fit(&row.name, cols.name),
            Style::default()
                .fg(crate::ASSIST_TEXT.color())
                .add_modifier(if selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ));
    }
    if cols.value > 0 {
        spans.push(Span::styled(" ".repeat(GAP), Style::default()));
        // The value is the accent of its own row: it is the thing that changes, and the
        // one cell a reader presses the dock to look at.
        spans.push(Span::styled(
            right(&row.value, cols.value),
            Style::default().fg(crate::CYAN.color()),
        ));
    }
    Line::from(spans)
}

/// The sentence under the list about the chosen setting: one row, and always the same
/// row, so walking the list does not move the four rows above it.
fn preview_line(view: &View, width: usize) -> Line<'static> {
    let room = width.saturating_sub(2).max(1);
    let text = view
        .rows
        .get(view.selected)
        .map(|row| one_row(&row.hint, room))
        .unwrap_or_default();
    Line::from(Span::styled(
        text,
        Style::default()
            .fg(crate::NOTE.color())
            .add_modifier(Modifier::ITALIC),
    ))
}

/// The note row: the one line the caller sent back about a change that did not land.
///
/// It takes the error colour because that is what it is about: the panel writes nothing
/// itself, so a note here is a write that failed or a posture the gate kept for the
/// turn in hand — the two things a reader has to know before pressing the same key
/// again.
fn note_line(text: &str) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::default().fg(crate::ERR.color()),
    ))
}

/// One button of the foot, as it was drawn and as the pointer sees it.
///
/// `row` and `column` count from the dock's first row and column, and `index` is the
/// button's place in [`KEYS`], which is the place [`footer_acts`] and [`foot_columns`]
/// answer in.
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

/// The foot's row as the frame draws it: the panel's one column of gutter, the buttons,
/// and the fill that carries the row out to the right edge.
///
/// The presses come back in the frame's own columns — the gutter's column is counted in
/// — and a button the frame cut off is shortened to what it drew, or dropped when
/// nothing of it is left. A target is never pointed at a column the row does not have.
fn foot_row(
    row: u16,
    hovered: Option<usize>,
    width: usize,
    lang: Lang,
) -> (Line<'static>, Vec<Press>) {
    let (line, presses) = foot_line(row, hovered, lang);
    // The gutter takes the first column, and the body is cut to what is left of the
    // row: the same arithmetic `gutter` runs, read once more for the targets. A row that
    // had to be cut spends its last cell on the ellipsis, so the cells a button can
    // still be pressed on end one column earlier than the cut itself.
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
    let plan = plan(height, view.note.is_some());
    if plan.head >= 1 {
        drawn.lines.push(gutter(title_line(view), width, None));
    }
    if plan.gap {
        drawn.lines.push(blank_line(width));
    }
    let cols = columns(view, width);
    let first = first_visible(view, plan.body);
    for (at, row) in view.rows.iter().enumerate().skip(first).take(plan.body) {
        let selected = at == view.selected;
        let band = selected.then(|| crate::SELECT_BG.color());
        drawn.rows.push((drawn.lines.len() as u16, at));
        drawn
            .lines
            .push(gutter(row_line(row, selected, cols), width, band));
    }
    // The chosen setting's sentence, under the list and always the same row: the rows
    // above it are the ones the reader is walking.
    if plan.preview > 0 {
        drawn
            .lines
            .push(gutter(preview_line(view, width), width, None));
    }
    if let Some(note) = view.note.as_ref().filter(|_| plan.note) {
        drawn.lines.push(gutter(note_line(note), width, None));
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
/// Nothing here draws: the frame owns the widget, this module owns the arithmetic that
/// says how tall the track is and where the thumb belongs, and they are one reading of
/// the same [`draw`] that filled the rows above.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Scroll {
    /// The column of the dock the bar stands in: the last one, which every row of the
    /// table leaves free.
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

/// The same rows with the pointer on one of the four buttons of the foot, by index into
/// [`footer_acts`] and [`foot_columns`], or on nothing.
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
/// The four are the same four in every state of the dock — a setting always has a value
/// to change — so the view is not consulted here; the argument is carried because the
/// frame has one, and the answer stays a function of the frame rather than of a
/// constant at the call site.
pub fn footer_acts(_view: &View) -> Vec<Act> {
    KEYS.iter().map(|key| key.act).collect()
}

/// Where each button of the foot sits inside the dock: `(column, width)`, index aligned
/// with [`footer_acts`].
///
/// This is the half a click target cannot carry on its own: the foot is four buttons on
/// one row, so the caller turns the pointer's column into a button with this list and
/// the row into a [`Hit::Foot`] with [`hits`]. A button the dock was too narrow to draw
/// is shortened to the cells it kept, or left out when none of it was drawn.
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
/// inside, the same ones [`lines`] was handed, so a target can only name a row the frame
/// drew. Every button of the foot names its own row and its own index, and a button the
/// height cut off is not here at all.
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

    /// A dock over values that differ from an installation that configured nothing,
    /// drawn in Vietnamese: these assertions are the Vietnamese words, and a
    /// translation that lost them should fail here.
    fn panel() -> Panel {
        Panel::new(
            Settings {
                language: Lang::En,
                auto_update: true,
                co_author: false,
                turn_line: true,
                mode: "accept-edits".to_string(),
            },
            Lang::Vi,
        )
    }

    fn text_of(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// What a row of the frame says: the gutter the panel reserves on the left and the
    /// fill that carries the row to the right edge are both taken back off, so an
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

    /// The dock as a terminal holds it: the assertions below read the frame the reader
    /// would see rather than the lines that built it, because "the values line up in
    /// one column" is a question about cells.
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

    /// The row of a painted frame a set of words is drawn on.
    fn painted_line(buffer: &ratatui::buffer::Buffer, text: &str) -> u16 {
        (0..buffer.area.height)
            .find(|y| painted_row(buffer, *y).contains(text))
            .unwrap_or_else(|| panic!("{text} is on screen"))
    }

    /// The column a set of words starts on, in cells: `find` answers in bytes and a
    /// column is a cell, so the arrow's three bytes are counted back to the one cell it
    /// is painted in.
    fn column_of(text: &str, at: usize) -> usize {
        text[..at].chars().count()
    }

    /// (1) The table draws four rows — the four settings, by name — and each of them
    /// carries the value it holds, the four values ending on one column whatever the
    /// lengths of the words above and below.
    #[test]
    fn the_table_draws_five_rows_with_their_values() {
        let view = panel().view();
        assert_eq!(view.rows.len(), ROWS, "five settings, one row each");
        let names: Vec<&str> = [
            lang::settings::LANGUAGE.of(Lang::Vi),
            lang::settings::AUTO_UPDATE.of(Lang::Vi),
            lang::settings::CO_AUTHOR.of(Lang::Vi),
            lang::settings::TURN_LINE.of(Lang::Vi),
            lang::settings::MODE.of(Lang::Vi),
        ]
        .to_vec();
        assert_eq!(
            view.rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            names,
            "the rows are the five, in the order the dock lists them"
        );
        assert_eq!(
            view.rows
                .iter()
                .map(|row| row.value.as_str())
                .collect::<Vec<_>>(),
            vec!["en", "bật", "tắt", "bật", "accept-edits"],
            "and each says what it holds"
        );

        let frame = painted(&view, 64, 10);
        let rows: Vec<u16> = names
            .iter()
            .map(|name| painted_line(&frame, name))
            .collect();
        // The values end on one column: they are right-aligned against the same cell,
        // which is what makes a column of them readable at a glance.
        let ends: Vec<usize> = view
            .rows
            .iter()
            .zip(&rows)
            .map(|(row, y)| {
                let text = painted_row(&frame, *y);
                let at = text
                    .find(row.value.as_str())
                    .unwrap_or_else(|| panic!("{} is on the row: {text:?}", row.value));
                column_of(&text, at) + row.value.chars().count()
            })
            .collect();
        assert!(
            ends.iter().all(|at| *at == ends[0]),
            "the values all end on one column: {ends:?}"
        );
        assert!(
            ends[0] > NAME_COLUMN as usize,
            "and after the name beside them: {ends:?}"
        );

        // The name of every row starts on the same cell, arrow and all: the marker sits
        // in the gutter beside it rather than pushing it aside.
        for (at, y) in rows.iter().enumerate() {
            let text = painted_row(&frame, *y);
            let found = text.find(names[at]).expect("the name is on its own row");
            assert_eq!(
                column_of(&text, found),
                NAME_COLUMN as usize,
                "row {at} starts its name on the name column"
            );
        }
        // Every row is exactly as wide as the dock, so the band is a rectangle.
        for (at, line) in lines(&view, 64, 10).iter().enumerate() {
            assert_eq!(width_of_line(line), 64, "row {at} fills the dock");
        }
    }

    /// (2) The chosen row is the only row wearing the select tint, and the band runs
    /// from the frame's first cell to its last — whichever row is chosen.
    #[test]
    fn the_chosen_row_is_one_band_across_the_dock() {
        let mut panel = panel();
        for chosen in 0..ROWS {
            let view = panel.view();
            assert_eq!(view.selected, chosen);
            let drawn = lines(&view, 60, 9);
            let tint = crate::SELECT_BG.color();
            let banded: Vec<usize> = (0..drawn.len())
                .filter(|at| tinted(&drawn[*at], tint).1 > 0)
                .collect();
            assert_eq!(banded.len(), 1, "one band for one chosen row: {banded:?}");
            assert_eq!(
                tinted(&drawn[banded[0]], tint),
                (0, 60),
                "the band starts at the frame and ends at it"
            );
            let arrow = shown(&drawn[banded[0]]);
            assert!(
                arrow.starts_with('›'),
                "the chosen row is marked: {arrow:?}"
            );
            panel.key(KeyCode::Down);
        }
    }

    /// (3) `↑`/`↓` and `k`/`j` walk the five rows and stop at both ends: the row under
    /// the marker is the row every other key acts on.
    #[test]
    fn the_arrows_and_jk_walk_the_five_rows() {
        let mut panel = panel();
        assert_eq!(panel.view().selected, 0, "the dock opens on the first row");
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().selected, 1);
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.view().selected, 2);
        panel.key(KeyCode::Char('j'));
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().selected, 4, "and stops at the last row");
        panel.key(KeyCode::Up);
        assert_eq!(panel.view().selected, 3);
        panel.key(KeyCode::Char('k'));
        panel.key(KeyCode::Char('k'));
        panel.key(KeyCode::Char('k'));
        panel.key(KeyCode::Up);
        assert_eq!(panel.view().selected, 0, "and at the first");
    }

    /// (4) `Space` and `Enter` change the chosen row: the two switches turn over, the
    /// language and the posture step one place and come back, and each key hands the
    /// caller the value the row was moved to.
    #[test]
    fn space_and_enter_change_the_chosen_row() {
        let mut panel = panel();
        // Language: en -> vi, and the second press brings it back.
        assert_eq!(
            panel.key(KeyCode::Char(' ')),
            Some(Action::Language(Lang::Vi))
        );
        assert_eq!(panel.view().rows[0].value, "vi");
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::Language(Lang::En)));
        assert_eq!(panel.view().rows[0].value, "en");

        // Auto-update: on -> off -> on.
        panel.key(KeyCode::Down);
        assert_eq!(
            panel.key(KeyCode::Char(' ')),
            Some(Action::AutoUpdate(false))
        );
        assert_eq!(panel.view().rows[1].value, "tắt");
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::AutoUpdate(true)));
        assert_eq!(panel.view().rows[1].value, "bật");

        // Co-author, which opened off.
        panel.key(KeyCode::Down);
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::CoAuthor(true)));
        assert_eq!(panel.view().rows[2].value, "bật");

        // The turn line, which opened on: one press takes it away, and the second
        // brings it back — the news a finished turn is closed with is a switch like
        // the other two.
        panel.key(KeyCode::Down);
        assert_eq!(panel.key(KeyCode::Char(' ')), Some(Action::TurnLine(false)));
        assert_eq!(panel.view().rows[3].value, "tắt");
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::TurnLine(true)));
        assert_eq!(panel.view().rows[3].value, "bật");

        // The posture walks the ring rather than turning over.
        panel.key(KeyCode::Down);
        assert_eq!(
            panel.key(KeyCode::Char(' ')),
            Some(Action::Mode("full-access".to_string()))
        );
        assert_eq!(panel.view().rows[4].value, "full-access");

        // A key that only looks is not an action.
        assert_eq!(panel.key(KeyCode::Char('z')), None);
    }

    /// (5) `←` and `→` walk the languages and the postures in the ring of the words the
    /// config file spells, and turn the two switches over: `en -> vi -> en` one way,
    /// `vi -> en -> vi` the other, and all five modes in the order the config crate
    /// lists them.
    #[test]
    fn the_sideways_keys_walk_their_rings() {
        let mut dock = panel();
        assert_eq!(dock.key(KeyCode::Right), Some(Action::Language(Lang::Vi)));
        assert_eq!(dock.key(KeyCode::Right), Some(Action::Language(Lang::En)));
        assert_eq!(dock.key(KeyCode::Left), Some(Action::Language(Lang::Vi)));
        assert_eq!(dock.key(KeyCode::Left), Some(Action::Language(Lang::En)));

        // The two switches turn over in both directions, because two values are a ring
        // of two.
        dock.key(KeyCode::Down);
        assert_eq!(dock.key(KeyCode::Left), Some(Action::AutoUpdate(false)));
        assert_eq!(dock.key(KeyCode::Left), Some(Action::AutoUpdate(true)));
        assert_eq!(dock.key(KeyCode::Right), Some(Action::AutoUpdate(false)));

        // The posture walks all five, forwards and back, and wraps at both ends: the
        // ring opens on `read-only` and ends on `plan`, in the config's own order.
        let mut ring = panel();
        ring.key(KeyCode::Down);
        ring.key(KeyCode::Down);
        ring.key(KeyCode::Down);
        ring.key(KeyCode::Down);
        assert_eq!(
            ring.key(KeyCode::Right),
            Some(Action::Mode("full-access".to_string()))
        );
        assert_eq!(
            ring.key(KeyCode::Right),
            Some(Action::Mode("plan".to_string()))
        );
        assert_eq!(
            ring.key(KeyCode::Right),
            Some(Action::Mode("read-only".to_string())),
            "the ring starts again after the last word"
        );
        assert_eq!(
            ring.key(KeyCode::Left),
            Some(Action::Mode("plan".to_string())),
            "and back past the first"
        );
        // A word this build does not know lands on the one that widens nothing.
        let mut unknown = Panel::new(
            Settings {
                mode: "yolo".to_string(),
                ..Settings::default()
            },
            Lang::En,
        );
        unknown.key(KeyCode::Down);
        unknown.key(KeyCode::Down);
        unknown.key(KeyCode::Down);
        unknown.key(KeyCode::Down);
        assert_eq!(
            unknown.key(KeyCode::Right),
            Some(Action::Mode(MODES[0].to_string()))
        );
    }

    /// (6) A click chooses a row and a second click on the same row changes it, while a
    /// click on another row only chooses that one: the pair the other docks make, which
    /// is what stops the row the dock opened on from changing under the first press.
    #[test]
    fn a_click_chooses_and_a_second_click_changes() {
        let mut panel = panel();
        let view = panel.view();
        let targets = hits(&view, 60, 9, 0);
        let second = targets
            .iter()
            .find(|(_, hit)| *hit == Hit::Row(1))
            .map(|(row, _)| *row)
            .expect("the second row is on screen");

        // The first press chooses and changes nothing.
        assert_eq!(panel.click(second, &targets), None);
        assert_eq!(
            panel.view().selected,
            1,
            "the row under the pointer is chosen"
        );
        // The second press on the same row changes it.
        assert_eq!(
            panel.click(second, &targets),
            Some(Action::AutoUpdate(false))
        );
        // The pair is spent, so a third press only chooses again.
        assert_eq!(panel.click(second, &targets), None);
        assert_eq!(
            panel.click(second, &targets),
            Some(Action::AutoUpdate(true))
        );

        // A press on the foot is the caller's to resolve, and the panel says so.
        let foot = targets
            .iter()
            .find(|(_, hit)| matches!(hit, Hit::Foot(_)))
            .map(|(row, _)| *row)
            .expect("the foot is on screen");
        assert_eq!(panel.click(foot, &targets), None);
        // A press on the title or the sentence under the list is not a setting.
        assert_eq!(panel.click(0, &targets), None);
        assert_eq!(panel.view().selected, 1, "and moves nothing");
    }

    /// (7) `Esc` closes the dock, and it is the only key that does: the panel never
    /// closes itself on a change.
    #[test]
    fn esc_closes_the_dock() {
        let mut panel = panel();
        assert_eq!(panel.key(KeyCode::Esc), Some(Action::Close));
        for code in [
            KeyCode::Down,
            KeyCode::Up,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Char(' '),
            KeyCode::Enter,
            KeyCode::Char('q'),
            KeyCode::Tab,
        ] {
            assert_ne!(
                panel.key(code),
                Some(Action::Close),
                "{code:?} is not the way out"
            );
        }
    }

    /// (8) The same dock in English and in Vietnamese draws two different frames, cell
    /// for cell: a reader who switched the language reads the names, the two switches
    /// and the sentence under the list in the language they chose.
    #[test]
    fn the_same_panel_speaks_both_languages() {
        let values = Settings {
            language: Lang::En,
            auto_update: true,
            co_author: false,
            turn_line: true,
            mode: "ask".to_string(),
        };
        let english = Panel::new(values.clone(), Lang::En).view();
        let vietnamese = Panel::new(values, Lang::Vi).view();
        let left = lines(&english, 64, 10);
        let right = lines(&vietnamese, 64, 10);
        assert_eq!(left.len(), right.len(), "the two frames are one shape");
        assert_ne!(left, right, "and two different readings");
        assert_eq!(shown(&left[0]), "Settings");
        assert_eq!(shown(&right[0]), "Cài đặt");
        for (at, line) in left.iter().enumerate() {
            assert_eq!(
                width_of_line(line),
                64,
                "row {at} of the English frame fills the dock"
            );
        }
        for (at, line) in right.iter().enumerate() {
            assert_eq!(
                width_of_line(line),
                64,
                "row {at} of the Vietnamese frame fills the dock"
            );
        }
        // The names, and the words a switch is written with, are the two halves that
        // really move; the two keys — `en` and the posture — do not.
        let names = |view: &View| {
            view.rows
                .iter()
                .map(|row| row.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&english)[1], "Auto-update");
        assert_eq!(names(&vietnamese)[1], "Tự cập nhật");
        assert_eq!(english.rows[1].value, "on");
        assert_eq!(vietnamese.rows[1].value, "bật");
        assert_eq!(
            english.rows[0].value, vietnamese.rows[0].value,
            "`en` is `en` in both"
        );
        assert_eq!(
            english.rows[4].value, vietnamese.rows[4].value,
            "`ask` is `ask` in both"
        );
        // The sentence under the list moved with them.
        assert!(row_saying(&left, lang::settings::LANGUAGE_HINT.of(Lang::En)).is_some());
        assert!(row_saying(&right, lang::settings::LANGUAGE_HINT.of(Lang::Vi)).is_some());
    }

    /// (9) The dock is drawn in the room it was given and no more: a short terminal
    /// keeps the title, a row and the foot, a dock that fits draws no bar, and every row
    /// comes out exactly as wide as the dock was handed.
    #[test]
    fn a_short_dock_keeps_its_title_its_rows_and_its_foot() {
        let dock = panel();
        let view = dock.view();
        for (width, height) in [(64u16, 10u16), (40, 7), (30, 5), (20, 4), (12, 3)] {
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
            let top = 4u16;
            let targets = hits(&view, width, height, top);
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
        }
        // A dock with no room at all draws nothing and answers nothing.
        assert!(lines(&view, 0, 12).is_empty());
        assert!(hits(&view, 0, 12, 0).is_empty());
        assert!(lines(&view, 40, 0).is_empty());
        assert!(hits(&view, 40, 0, 0).is_empty());
        // A dock taller than its five rows draws no bar; one shorter does, and the thumb
        // is the row the walk stopped on.
        assert!(scroll(&view, 64, 10).is_none(), "five rows fit");
        let tight = scroll(&view, 30, 5).expect("the list is taller than its room");
        assert_eq!(tight.content, ROWS);
        assert!(tight.viewport < ROWS, "not all five rows fit");
        assert_eq!(tight.column, 29, "the bar takes the last column");
        // The row the walk stopped on is the row the list scrolled to.
        let mut walked = panel();
        walked.key(KeyCode::Down);
        walked.key(KeyCode::Down);
        walked.key(KeyCode::Down);
        walked.key(KeyCode::Down);
        let view = walked.view();
        let tight = scroll(&view, 30, 5).expect("still two rows short");
        assert_eq!(
            tight.position,
            ROWS - tight.viewport,
            "the chosen row is shown"
        );
    }

    /// (10) A hovered foot button is tinted on its own words and not on the ` · `
    /// beside it, and a pointer over nothing leaves every row exactly as it was.
    #[test]
    fn a_hovered_button_is_tinted_without_its_separators() {
        let view = panel().view();
        let drawn = lines(&view, 80, 10);
        assert_eq!(
            lines_hovered(&view, 80, 10, None),
            drawn,
            "no pointer, no tint"
        );

        let tint = crate::mouse::hover_style()
            .bg
            .expect("the tint is a background");
        let (column, wide) = foot_columns(&view, 80, 10)[1];
        let lit = lines_hovered(&view, 80, 10, Some(1));
        let foot = row_saying(&drawn, lang::settings::CLOSE.of(Lang::Vi)).expect("the foot");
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
            format!("←→ {}", lang::settings::VALUE.of(Lang::Vi)),
            "the tinted cells are the words"
        );
        assert_eq!(cells(&lit[foot], column - 2, 1), "·", "the dot is outside");
    }

    /// (11) The note the caller sends back is drawn under the list, in the error colour,
    /// and the answer that follows clears it: the note described the state it replaced.
    #[test]
    fn a_refused_write_says_so_under_the_list() {
        let mut panel = panel();
        assert_eq!(lines(&panel.view(), 60, 9).len(), 9, "the whole dock");
        panel.set_note(Some("could not write the config file".to_string()));
        let view = panel.view();
        let drawn = lines(&view, 60, 9);
        assert_eq!(drawn.len(), 9, "the note took a row of its own");
        let at = row_saying(&drawn, "could not write the config file").expect("the note is drawn");
        let words = drawn[at]
            .spans
            .iter()
            .find(|span| span.content.contains("config"))
            .expect("the words are one span");
        assert_eq!(
            words.style.fg,
            Some(crate::ERR.color()),
            "a refusal takes the error colour"
        );
        panel.set_settings(Settings::default());
        assert!(panel.view().note.is_none(), "an answer clears the note");
    }

    /// (12) The four keys a request is named by are read back by the binary, so the two
    /// sides cannot disagree about which row a question is about, and the word a switch
    /// is asked for is the word the row draws.
    #[test]
    fn every_row_is_named_by_a_key_that_reads_back() {
        for item in Item::ALL {
            assert_eq!(Item::from_key(item.key()), Some(item));
            assert_eq!(Item::ALL[item.index()], item, "the index is its place");
        }
        assert_eq!(Item::from_key("theme"), None, "and a key nobody here knows");
        assert_eq!(switch_word(true), "on");
        assert_eq!(switch_word(false), "off");
        assert_eq!(
            Settings::default(),
            Settings {
                language: Lang::En,
                auto_update: true,
                co_author: true,
                turn_line: true,
                mode: "ask".to_string(),
            },
            "an installation that configured nothing holds the documented defaults"
        );
        // The ring the panel walks is five distinct words: a duplicate would be a key
        // that sometimes moves nothing.
        let mut words = MODES.to_vec();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), MODES.len());
    }
}
