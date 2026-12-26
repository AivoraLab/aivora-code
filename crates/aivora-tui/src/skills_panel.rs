//! The "Skills" dock: the packs the binary discovered, whether each one rides in
//! the system prompt, and what the ones that are on cost it.
//!
//! Two halves, in this order. [`Panel`] is the state machine: it holds the list
//! the caller sent, the filter, the chosen row and the row the pointer last
//! pressed, and turns one key at a time into an [`Action`] the caller carries
//! out. Nothing here reads a skill directory or writes a config — this is the
//! last crate in the chain, so "save this" is a request for the caller, never
//! something this file performs. A toggle lands in the copy held here first, so
//! the count in the title moves as the reader watches, and [`Panel::set_skills`]
//! replaces the whole list when the caller answers.
//!
//! [`lines`] and [`hits`] are the drawing and the geography, and they are two
//! readings of one [`draw`]: the same arithmetic decides how much of the frame
//! belongs to the title, the filter line, the list, the note and the key line, so
//! a click target can never name a row the frame does not draw. Every row is
//! clipped to the width it was handed and then filled out to it, which is what
//! makes the chosen row read as a band across the dock instead of a highlight
//! behind its own letters; the one column of gutter on the left is drawn here for
//! the same reason, so the band starts and ends where the frame does. A dock too
//! small to hold everything drops the key line first and then the list from the
//! bottom, because the list is what the reader opened.
//!
//! The title counts the whole list, never the filtered one: a reader who typed a
//! filter is looking at part of a library, and a count that changed with the
//! filter would be answering a question nobody asked. The tokens beside it are the
//! ones the enabled skills cost, so turning a pack off is visible in the total
//! before the caller has written anything.
//!
//! The rows are a table: `[x]` or `[ ]`, the name, where the skill came from and
//! what its line costs, each in a column of its own so a reader can scan down one
//! of them instead of reading across every row. The name takes whatever the other
//! two columns leave, up to [`NAME_MAX`] — past that the columns drift apart and
//! the eye loses the row between them. A column that does not fit is not drawn at
//! all rather than drawn half: a table whose rows disagree about where a column
//! starts is worse than a table with fewer columns, and a row that spilled past
//! the frame would be worse than both. The cost goes first when the dock narrows
//! and the root after it, because a reader who is deciding what to switch off is
//! reading the name.
//!
//! Under the list, [`PREVIEW_ROWS`] rows hold the chosen skill's description. The
//! region keeps its height whether the text is two lines, one, or none, which is
//! what stops the list above it from moving as the reader walks down it. The text
//! is wrapped to the width the frame hands over — no word is cut in half where a
//! whole one would do — and the second row ends in `…` when the description runs
//! past it.
//!
//! The list is taller than its room often enough that [`scroll`] answers where the
//! bar goes: the last column of the dock belongs to it, every row stops one cell
//! short of the frame so the two never collide, and a list that fits draws no bar
//! at all because a bar that has nothing to say is a lie about the size of the
//! list.
//!
//! The `[x]`/`[ ]` is a button of its own. It stands in the same column on every
//! row ([`MARK_COLUMN`], [`MARK_WIDTH`] cells wide), and the pointer reaches it
//! without the two-step the rest of the row takes: a press there toggles at once,
//! where a press on the row chooses it first and a second press on that same row
//! toggles it. All three answers are the [`Action::Toggle`] the `Space` key
//! returns, so the ways in cannot drift apart.
//!
//! One limitation is worth stating where it is enforced: the foot is six buttons
//! on one row, and a row of [`hits`] carries no column — so a click that names
//! only its row cannot say which of the six it landed on. [`foot_columns`] is that
//! missing half: the caller resolves the pointer's column against it and hands the
//! button it found to [`Panel::press`], which is what makes every button answer its
//! own key. [`Panel::click`] therefore answers the rows, and answers nothing at all
//! for the foot rather than guessing at the leading button.

use crate::context_panel::tokens_text;
use crate::lang::{self, Lang};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What the dock calls itself. It is said once, at the top of the panel, in the
/// accent colour, together with what the list adds up to; the frame around the
/// dock says nothing of its own.
pub const TITLE: &str = "Skills";

/// The one line the panel says when the list it would draw is empty.
pub fn no_match(lang: Lang) -> &'static str {
    lang::skills::NO_MATCH.of(lang)
}

/// The column the `[x]`/`[ ]` stands on, counted from the dock's first column.
///
/// A press on that column toggles the row at once — the mark is a button, not a
/// decoration — so the caller compares the pointer's column with this one before it
/// hands the row to [`Panel::click`]. The column is the same on every row, on the
/// chosen one too: the `›` moves into the gutter beside the mark rather than
/// pushing it aside, so the mark never slides out from under the pointer.
pub const MARK_COLUMN: u16 = 3;

/// How many cells the mark takes: `[x]` and `[ ]` are the same three, so the name
/// column starts on the same cell whether the skill is on or off.
pub const MARK_WIDTH: u16 = 3;

/// The column the name starts on, counted from the dock's first column: the mark,
/// the cell after it, and the arrow and the space [`gutter`] and [`BODY_LEAD`] spend
/// before them.
pub const NAME_COLUMN: u16 = MARK_COLUMN + MARK_WIDTH + 1;

/// The rows the dock keeps under the list for the chosen skill's description.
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
/// ellipsis with a letter in front of it, and the row reads as broken; the columns
/// beside the name give way before it goes below this.
const NAME_MIN: usize = 8;

/// The cells between two columns.
const GAP: usize = 2;

/// The most the source column takes. `project` fills it; a caller that sends a
/// longer word gets it shortened rather than a table with no room for names.
const SOURCE_MAX: usize = 8;

/// The most the cost column takes — `~123.4k tok` and a cell to spare. A count
/// longer than this is rounded into it, not allowed to push the name aside.
const TOKENS_MAX: usize = 11;

/// The most the name column takes, however wide the terminal is.
///
/// Past this the name is not the reading any more: a dock an arm wide with a name
/// at its left and a cost at its right is two columns with a field of spaces
/// between them, and the eye loses the row on the way across. The cells the name
/// leaves are the band's own fill, so the four columns stay together and the row
/// ends where its last word does.
const NAME_MAX: usize = 32;

/// One key of a foot: the glyphs to press, what it does, and what the dock does
/// when the pointer presses the button instead — the same [`Act`] the keyboard
/// reaches, so the two ways in cannot drift apart.
struct Key {
    glyph: &'static str,
    what: lang::Words,
    act: Act,
}

/// The foot, in the order it is drawn and in the order [`footer_acts`] lists it,
/// so a button's index is its position here either way.
///
/// `↑↓/jk` is one button and two directions, so a press on it is `↓`, the way a
/// reader who reached for the mouse means "the next row". The four buttons after it
/// are the four keys the list answers to, and `Esc` is the way out.
const KEYS: [Key; 6] = [
    Key {
        glyph: "↑↓/jk",
        what: lang::skills::MOVE,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "Space",
        what: lang::skills::TOGGLE,
        act: Act::Key(KeyCode::Char(' ')),
    },
    Key {
        glyph: "/",
        what: lang::skills::FILTER,
        act: Act::Key(KeyCode::Char('/')),
    },
    Key {
        glyph: "Enter",
        what: lang::skills::SAVE,
        act: Act::Key(KeyCode::Enter),
    },
    Key {
        glyph: "s",
        what: lang::skills::THIS_SESSION,
        act: Act::Key(KeyCode::Char('s')),
    },
    Key {
        glyph: "Esc",
        what: lang::skills::CLOSE,
        act: Act::Key(KeyCode::Esc),
    },
];

/// One discovered skill, as the caller sends it in: what the panel needs to list it
/// and to remember what it turned on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Skill {
    /// The name the model sees, and the key every answer names it by.
    pub name: String,
    /// Where it came from, already shortened by the caller to the one word the
    /// column has room for: `global` for the roots outside this project, `project`
    /// for the ones inside it.
    pub source: String,
    /// The one-paragraph description the skill file writes for itself: what the
    /// preview under the list says about the chosen row. Empty is honest for a
    /// skill whose frontmatter names none, and reads as a row with nothing to add.
    pub description: String,
    /// What it costs the prompt when it is on. Zero is honest for a pack nobody
    /// has measured yet, and reads as free rather than as unknown.
    pub tokens: u64,
    /// Whether it is in the system prompt right now.
    pub enabled: bool,
}

/// What the reader just asked for. The caller turns it into a config or prompt
/// change and, where the answer changes what the list shows, answers with
/// [`Panel::set_skills`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// `Space`, a second click on the chosen row, a press on a row's mark, or the
    /// foot's `Space`: this skill changed sides. The panel has already flipped its
    /// own copy, so the title is telling the truth as it is drawn.
    Toggle { name: String },
    /// `Enter`: write the whole set of decisions down.
    Save,
    /// `s`: apply them to this session and leave the file alone.
    SessionOnly,
    /// `Esc`: the dock goes away. `Esc` in the filter line puts the filter down
    /// first, the way the model dock does: a reader who searched by mistake keeps
    /// what they were about to press.
    Close,
}

/// What one row of the frame is, for the caller's click and hover targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// A skill row, by index into [`View::rows`] — the filtered list, which is the
    /// one the frame drew.
    Row(usize),
    /// A button of the foot, by index into [`footer_acts`] and [`foot_columns`],
    /// which are index aligned with each other and with this.
    Foot(u8),
}

/// What a press on the dock asks for.
///
/// A foot button carries the key it names — [`Panel::press`] hands it straight to
/// [`Panel::key`] — while the mark of a row carries the row it stands on, because
/// that press names a skill the keyboard would have had to walk to first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Exactly the key the button names, so the press and the keystroke reach the
    /// same branch of the state machine.
    Key(KeyCode),
    /// The `[x]`/`[ ]` of a row ([`MARK_COLUMN`]): flip that skill now, without the
    /// choosing click a press elsewhere on the row needs.
    Toggle { row: usize },
}

/// The panel as the frame sees it: everything [`lines`] and [`hits`] need, and
/// nothing that can change under the borrow.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    pub filter: String,
    pub searching: bool,
    /// The list as filtered, in the caller's order.
    pub rows: Vec<Skill>,
    /// The chosen row, an index into [`View::rows`].
    pub selected: usize,
    /// The one line the panel says back: a refusal from the caller, or the reason
    /// the list is empty.
    pub note: Option<String>,
    /// How many skills are on, out of [`View::total`] — counted over the whole
    /// list, not over the rows the filter left standing.
    pub enabled: usize,
    /// How many skills the caller sent, filter or no filter.
    pub total: usize,
    /// What the enabled skills cost the prompt, summed here so the title and the
    /// rows cannot disagree about it.
    pub tokens: u64,
    /// The language the dock's own words are drawn in.
    pub lang: Lang,
}

/// The dock's state machine.
pub struct Panel {
    skills: Vec<Skill>,
    filter: String,
    /// Whether the filter line has the keys. `j` is a row down outside it and a
    /// letter inside it, and only this flag knows the difference.
    searching: bool,
    selected: usize,
    /// The one line the panel says back to the caller that asked for something.
    /// The panel reads no config and writes none, so whether a save landed is the
    /// caller's news: it arrives here and is drawn on the note row.
    note: Option<String>,
    /// The row the last click landed on, while it is still the same click.
    ///
    /// A click on a row chooses it and a second click on the *same* row toggles it,
    /// which is the pair the model dock makes. Keeping the row the last click named
    /// — rather than asking whether the row was already chosen — is what stops the
    /// first click on the row the panel opened with from toggling it: a keyboard
    /// move clears this, so the pair has to be a pair.
    clicked: Option<usize>,
    /// The language the dock's own words are drawn in.
    lang: Lang,
}

impl Panel {
    /// A panel over `skills`, with the first row chosen.
    ///
    /// The first row rather than none: a list with no selection is a list `Space`
    /// and `Enter` cannot act on, and a reader who opened the dock to turn one thing
    /// off is one key away from it.
    pub fn new(skills: Vec<Skill>, lang: Lang) -> Panel {
        Panel {
            skills,
            filter: String::new(),
            searching: false,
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

    /// Take the list the binary answered with.
    ///
    /// The chosen row is kept by name when it survives: a write may renumber
    /// nothing, but a discovery run can add a pack above the chosen one, and jumping
    /// to the top then would look like the toggle did not land. An answer also
    /// clears the pending note and the click pair, which described the state the
    /// answer just replaced.
    pub fn set_skills(&mut self, skills: Vec<Skill>) {
        let chosen = self
            .rows()
            .get(self.selected)
            .map(|skill| skill.name.clone());
        self.skills = skills;
        let rows = self.rows();
        self.selected = chosen
            .and_then(|name| rows.iter().position(|row| row.name == name))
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
        let empty = rows.is_empty().then(|| no_match(self.lang).to_string());
        let note = self.note.clone().or(empty);
        let mut enabled = 0usize;
        let mut tokens = 0u64;
        for skill in self.skills.iter().filter(|skill| skill.enabled) {
            enabled += 1;
            tokens = tokens.saturating_add(skill.tokens);
        }
        View {
            filter: self.filter.clone(),
            searching: self.searching,
            rows,
            selected,
            note,
            enabled,
            total: self.skills.len(),
            tokens,
            lang: self.lang,
        }
    }

    /// One key while the dock is open.
    ///
    /// Returns an [`Action`] once the reader has finished deciding something; a key
    /// that only moves the panel or edits the filter returns `None`.
    pub fn key(&mut self, code: KeyCode) -> Option<Action> {
        // A key breaks the pair a click was waiting for: two clicks are two clicks,
        // and a move in between is the reader changing their mind.
        self.clicked = None;
        if self.searching {
            self.key_search(code)
        } else {
            self.key_list(code)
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
    /// answers about exactly the row the pointer landed on: a click on the title, the
    /// filter line or the note is not a click on a skill. One click chooses, and a
    /// second click on the same row toggles it — and spends the pair, so a third click
    /// starts over rather than toggling twice from a double click nobody meant.
    ///
    /// The foot is the one row this cannot answer, and it says so rather than guess:
    /// its six buttons share a row and a row carries no column, so the caller
    /// resolves the pointer's column with [`foot_columns`] and hands the button it
    /// found to [`Panel::press`]. A press on a row's mark does not come through here
    /// either — it is [`Act::Toggle`], because the mark owns a column
    /// ([`MARK_COLUMN`]).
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
        // The pair is spent: a third click on the same row is a fresh pair rather than
        // another toggle, which is what a reader who clicked twice by accident needs.
        let action = self.toggle_chosen();
        self.clicked = None;
        action
    }

    /// The list as filtered, in the caller's order.
    fn rows(&self) -> Vec<Skill> {
        let needle = self.filter.trim().to_lowercase();
        self.skills
            .iter()
            .filter(|skill| needle.is_empty() || skill.name.to_lowercase().contains(&needle))
            .cloned()
            .collect()
    }

    /// Keep the selection inside the list the filter left behind. A filter that
    /// hides the chosen row leaves the first one chosen.
    fn clamp(&mut self) {
        let len = self.rows().len();
        self.selected = if len == 0 {
            0
        } else {
            self.selected.min(len - 1)
        };
    }

    /// ↑/↓ and `k`/`j`: one row, stopping at both ends rather than wrapping.
    /// Wrapping in a list of two is a coin toss for which way the reader meant.
    fn step(&mut self, down: bool) {
        let len = self.rows().len();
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

    /// `Space`: the chosen skill changes sides.
    fn toggle_chosen(&mut self) -> Option<Action> {
        let name = self.rows().get(self.selected)?.name.clone();
        self.toggle(&name)
    }

    /// The mark of row `row`, pressed: choose it and toggle it in one gesture.
    ///
    /// Choosing it as well is what the eye already did — the pointer is on that row
    /// — and it keeps `Space` and `Enter` pointing at the skill the reader just
    /// turned on or off.
    fn press_mark(&mut self, row: usize) -> Option<Action> {
        self.clicked = None;
        let name = self.rows().get(row)?.name.clone();
        self.selected = row;
        self.toggle(&name)
    }

    /// Flip `name` in the list held here, so the title's count and tokens are
    /// already the new ones when the caller draws the frame.
    fn toggle(&mut self, name: &str) -> Option<Action> {
        let at = self.skills.iter().position(|skill| skill.name == name)?;
        self.skills[at].enabled = !self.skills[at].enabled;
        self.note = None;
        Some(Action::Toggle {
            name: name.to_string(),
        })
    }

    /// The list's own keys: the six the foot names, and nothing else.
    fn key_list(&mut self, code: KeyCode) -> Option<Action> {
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
            KeyCode::Char('s') => Some(Action::SessionOnly),
            KeyCode::Char('/') => {
                self.searching = true;
                None
            }
            _ => None,
        }
    }

    /// The filter line's own keys.
    ///
    /// `Esc` puts the filter down and keeps it standing, and the `Esc` after that
    /// closes the dock: a reader who filtered by mistake keeps the row they were
    /// about to turn off. `Enter` still answers while the line is open, because
    /// filtering is how a reader finds the pack they want to keep; `s` does not, and
    /// types instead, because `slop-audit` is a name a reader may want to search for.
    fn key_search(&mut self, code: KeyCode) -> Option<Action> {
        match code {
            KeyCode::Esc => {
                self.searching = false;
                None
            }
            KeyCode::Enter => Some(Action::Save),
            KeyCode::Backspace => {
                self.filter.pop();
                self.clamp();
                None
            }
            KeyCode::Up => {
                self.step(false);
                None
            }
            KeyCode::Down => {
                self.step(true);
                None
            }
            // While the filter line is open every letter is a letter: `j` is a
            // character in "juice", not a row down. `Space` is the one key that gives
            // up its meaning here, because a name can hold one.
            KeyCode::Char(ch) if !ch.is_control() => {
                self.filter.push(ch);
                self.clamp();
                None
            }
            _ => None,
        }
    }
}

/// How the rows of the dock divide.
///
/// [`draw`] fills from it and [`hits`] reads [`draw`], so the two cannot disagree
/// about which frame row is which skill. `head` is the title and the filter line,
/// `gap` the blank line that separates them from the list, `body` the rows of the
/// list, `preview` the rows the chosen skill's description keeps under it, `note`
/// the line that says something back, `key_gap` the blank line above the foot, and
/// `keys` whether the foot survived the height.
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
/// The title always survives, then the foot, then the three things the reader
/// opened the dock for, in the order they are worth a row: one row of the list,
/// the preview's two, then the note. The two blank lines are decoration and are
/// the first thing a short dock gives up, because a blank row only earns its height
/// when there are rows to separate. The list is what the reader opened, so a dock
/// between three and six rows tall spends one row on the foot and the rest on the
/// list rather than the other way round — and a dock with room for two rows is a
/// title and nothing else, which is a dock still opening rather than one that lost
/// its keys.
///
/// The preview is reserved whole or not at all. Half of it would move the list
/// above it whenever the description got shorter, which is the one thing a fixed
/// region exists to prevent — and a list with no rows has nothing to describe, so
/// an empty list spends the rows on the note instead.
fn plan(height: usize, has_note: bool, has_rows: bool) -> Plan {
    let mut plan = Plan {
        head: height.min(2),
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
/// is what a reader watches for: rows move one at a time under a marker that stays
/// in place, rather than the page jumping a screen at a time.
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
/// A row is drawn as `│ › ● graphify  repo  ~400 tok │` with the gutter as the single
/// space after the frame, and every row of the panel is filled out to `width` so the
/// chosen row's background is a band across the dock instead of a highlight behind
/// its own letters. `band` is that background, and it is applied to the gutter and to
/// the fill as well as to the words — a band with a gap in it is a band nobody
/// believes.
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

/// The title row: the name, then what the whole list adds up to.
///
/// `Skills · 12/47 bật (~380 tok)` — how many are on, out of how many there are, and
/// what the ones that are on cost. The count is the whole list and never the filtered
/// one: a filter narrows what the reader is looking at, not what they have.
fn title_line(view: &View) -> Line<'static> {
    Line::from(Span::styled(
        lang::skills::title(
            view.lang,
            view.enabled,
            view.total,
            &tokens_text(view.tokens),
        ),
        Style::default()
            .fg(crate::CYAN.color())
            .add_modifier(Modifier::BOLD),
    ))
}

/// The row under the title: the filter line, which is the only thing on screen that
/// says how the list got short.
fn filter_line(view: &View) -> Line<'static> {
    let mut spans = vec![Span::styled("/", Style::default().fg(crate::CYAN.color()))];
    if view.searching || !view.filter.is_empty() {
        spans.push(Span::styled(
            format!(" {}", view.filter),
            Style::default().fg(crate::ASSIST_TEXT.color()),
        ));
        if view.searching {
            spans.push(Span::styled("▏", Style::default().fg(crate::CYAN.color())));
        }
    } else {
        spans.push(Span::styled(
            " Search skills",
            Style::default()
                .fg(crate::NOTE.color())
                .add_modifier(Modifier::DIM),
        ));
    }
    Line::from(spans)
}

/// What a row costs, as the last column says it.
fn token_label(tokens: u64) -> String {
    format!("~{} tok", tokens_text(tokens))
}

/// How the table divides, in cells, for one dock width.
///
/// A zero is a column the dock was too narrow to draw: the row says nothing there
/// rather than saying it somewhere else.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Columns {
    name: usize,
    source: usize,
    tokens: usize,
}

/// What the columns are wide for a dock `width` columns wide.
///
/// The name takes whatever the other two leave, up to [`NAME_MAX`], and the two
/// give way to it in the order they are worth: the cost of a row goes first, then
/// the root it came from. The widths are read off the whole filtered list rather
/// than off the rows on screen, so scrolling cannot make a column jump sideways
/// under the reader.
fn columns(view: &View, width: usize) -> Columns {
    // The gutter the band starts in and the last column, which belongs to the bar.
    let mut left = width.saturating_sub(BODY_LEAD + 2);
    let widest = |text: &str| UnicodeWidthStr::width(text);
    let tokens = view
        .rows
        .iter()
        .map(|skill| widest(token_label(skill.tokens).as_str()))
        .max()
        .unwrap_or(0)
        .min(TOKENS_MAX);
    let source = view
        .rows
        .iter()
        .map(|skill| widest(skill.source.as_str()))
        .max()
        .unwrap_or(0)
        .min(SOURCE_MAX);
    let mut cols = Columns::default();
    if tokens > 0 && left >= NAME_MIN + GAP + tokens {
        cols.tokens = tokens;
        left -= tokens + GAP;
    }
    if source > 0 && left >= NAME_MIN + GAP + source {
        cols.source = source;
        left -= source + GAP;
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

/// `text` at the right edge of a column `width` cells wide, so the costs line up on
/// their last digit rather than on their first.
fn right(text: &str, width: usize) -> String {
    let cells = UnicodeWidthStr::width(text);
    if cells >= width {
        return fit(text, width);
    }
    format!("{}{text}", " ".repeat(width - cells))
}

/// One skill row: `› [x] graphify  project  ~400 tok`.
///
/// Every row says the same four things in the same order and in the same columns —
/// whether it is on, its name, where it came from, what it costs — so the column a
/// reader is looking for is in the same place on every line. A skill that is off
/// keeps its name in the quiet grey rather than losing it: the row is how it is
/// turned back on.
fn row_line(skill: &Skill, selected: bool, cols: Columns) -> Line<'static> {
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
    let mark = if skill.enabled {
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
            fit(&skill.name, cols.name),
            Style::default()
                .fg(if skill.enabled {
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
    if cols.source > 0 {
        spans.push(Span::styled(" ".repeat(GAP), Style::default()));
        spans.push(Span::styled(
            fit(&skill.source, cols.source),
            Style::default().fg(crate::NOTE.color()),
        ));
    }
    if cols.tokens > 0 {
        spans.push(Span::styled(" ".repeat(GAP), Style::default()));
        spans.push(Span::styled(
            right(&token_label(skill.tokens), cols.tokens),
            Style::default().fg(crate::CYAN.color()),
        ));
    }
    Line::from(spans)
}

/// `text` broken into lines of at most `width` cells, on the spaces.
///
/// Words are kept whole wherever a whole one fits: a description cut mid-word reads
/// as a rendering fault, and the dock has the width to avoid it almost always. A
/// single word wider than the row is the one case with nowhere else to go, and it
/// is cut where it stands rather than pushed onto a line that would spill.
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

/// The preview under the list: exactly [`PREVIEW_ROWS`] lines of at most `width`
/// cells, wrapped from the chosen skill's description.
///
/// Exactly, and not "up to": a region that shrank to one line for a one-line
/// description would pull everything under it up by a row, and the reader would see
/// the dock twitch every time they pressed `j`. The last row says `…` when there is
/// more text than there are rows, because a description that simply stopped would
/// read as a description that ended.
fn preview_lines(view: &View, width: usize) -> Vec<String> {
    let room = width.saturating_sub(2).max(1);
    let text = view
        .rows
        .get(view.selected)
        .map(|skill| skill.description.as_str())
        .unwrap_or_default();
    let wrapped = wrap(text, room);
    let mut out: Vec<String> = (0..PREVIEW_ROWS)
        .map(|at| wrapped.get(at).cloned().unwrap_or_default())
        .collect();
    if wrapped.len() > PREVIEW_ROWS {
        // The row that says it kept going spends its last cell on the mark: an
        // ellipsis added after a full line would be the one cell that spilled.
        let kept = cut(&wrapped[PREVIEW_ROWS - 1], room.saturating_sub(1));
        out[PREVIEW_ROWS - 1] = format!("{}…", kept.trim_end());
    }
    out
}

/// The note row. The "nothing matched" line is information and takes the muted grey;
/// every other note this panel writes came from the caller and is about something
/// that did not land, so it takes the error colour.
fn note_line(text: &str, lang: Lang) -> Line<'static> {
    let color = if text == no_match(lang) {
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
/// keeps a click target on the row the frame drew — the same bargain the model dock
/// makes with its plan, made once here instead of twice.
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
    if plan.head >= 2 {
        drawn.lines.push(gutter(filter_line(view), width, None));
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
    for (at, skill) in view.rows.iter().enumerate().skip(first).take(plan.body) {
        let selected = at == view.selected;
        let band = selected.then(|| crate::SELECT_BG.color());
        drawn.rows.push((drawn.lines.len() as u16, at));
        drawn
            .lines
            .push(gutter(row_line(skill, selected, cols), width, band));
    }
    // The chosen skill's description, under the list and always the same two rows:
    // the rows above it are the ones the reader is walking.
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
/// A list that fits gets no bar: a track with no travel on it is a claim that there
/// is more to see, and the dock is small enough already without a column of
/// punctuation that means nothing.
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

/// The same rows with the pointer on one of the six buttons of the foot, by index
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
/// The six are the same six in every state of the dock — an empty list has nothing to
/// toggle, but hiding the key that would toggle it is how a reader concludes the key
/// does not exist — so the view is not consulted here; the argument is carried
/// because the frame has one, and the answer stays a function of the frame rather than
/// of a constant at the call site.
pub fn footer_acts(_view: &View) -> Vec<Act> {
    KEYS.iter().map(|key| key.act).collect()
}

/// Where each button of the foot sits inside the dock: `(column, width)`, index
/// aligned with [`footer_acts`].
///
/// This is the half a click target cannot carry on its own: the foot is six buttons
/// on one row, so the caller turns the pointer's column into a button with this list
/// and the row into a [`Hit::Foot`] with [`hits`]. A button the dock was too narrow
/// to draw is shortened to the cells it kept, or left out when none of it was drawn —
/// the list is shorter then, and the buttons it does name are the ones on screen.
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

    /// A dock over `skills`, drawn in Vietnamese: these assertions are the
    /// Vietnamese words, and a translation that lost them should fail here.
    fn panel(skills: Vec<Skill>) -> Panel {
        Panel::new(skills, Lang::Vi)
    }

    fn skill(name: &str, source: &str, tokens: u64, enabled: bool) -> Skill {
        described(name, source, "", tokens, enabled)
    }

    fn described(name: &str, source: &str, description: &str, tokens: u64, enabled: bool) -> Skill {
        Skill {
            name: name.to_string(),
            source: source.to_string(),
            description: description.to_string(),
            tokens,
            enabled,
        }
    }

    /// Three packs, two of them on: `2/3 bật (~700 tok)`.
    fn sample() -> Panel {
        panel(vec![
            described(
                "slop-audit",
                "global",
                "find the tells of a machine",
                300,
                true,
            ),
            described(
                "graphify",
                "project",
                "turn a repository into a graph and answer questions about it",
                400,
                true,
            ),
            described("juice", "global", "a taste model", 300, false),
        ])
    }

    fn typed(panel: &mut Panel, text: &str) {
        for ch in text.chars() {
            panel.key(KeyCode::Char(ch));
        }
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

    /// The row of the frame the foot was drawn on, by the last button's words.
    fn foot_at(drawn: &[Line<'static>]) -> usize {
        row_saying(drawn, lang::skills::CLOSE.of(Lang::Vi)).expect("the foot is drawn")
    }

    /// (1) The filter looks at the name, ignores case, says so when it keeps nothing,
    /// and leaves the filter standing when `Esc` puts the line down.
    #[test]
    fn filtering_matches_the_name_and_says_when_it_keeps_nothing() {
        let mut panel = sample();
        assert_eq!(panel.view().rows.len(), 3, "everything, before a filter");

        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "GRA");
        let view = panel.view();
        assert!(view.searching, "`/` opens the filter line");
        assert_eq!(view.rows.len(), 1, "one name holds it, in either case");
        assert_eq!(view.rows[0].name, "graphify");
        // The title counts the list, not the filter: the reader narrowed what they
        // are looking at, not what they have.
        assert_eq!((view.enabled, view.total, view.tokens), (2, 3, 700));
        assert!(shown(&lines(&view, 80, 12)[0]).starts_with("Skills · 2/3 bật"));

        // Nothing matches: no rows, and the line that says why it is empty.
        typed(&mut panel, "zzz");
        let view = panel.view();
        assert!(view.rows.is_empty());
        assert_eq!(view.selected, 0);
        assert_eq!(view.note.as_deref(), Some(no_match(Lang::Vi)));
        let drawn = lines(&view, 80, 12);
        assert!(
            drawn
                .iter()
                .map(shown)
                .any(|line| line == no_match(Lang::Vi)),
            "the reason is on screen: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );

        // Backspace takes the filter back to a prefix that matches again.
        for _ in 0..3 {
            panel.key(KeyCode::Backspace);
        }
        assert_eq!(
            panel.view().rows.len(),
            1,
            "`gra` matches once `zzz` is gone"
        );

        // The first `Esc` puts the filter down and keeps it standing; the second
        // closes the dock.
        assert_eq!(panel.key(KeyCode::Esc), None);
        let view = panel.view();
        assert!(!view.searching);
        assert_eq!(view.filter, "GRA", "the line keeps what was typed");
        assert_eq!(view.rows.len(), 1);
        assert_eq!(panel.key(KeyCode::Esc), Some(Action::Close));
    }

    /// (2) `Space` toggles the chosen row, the panel's own copy flips at once, and the
    /// title's count and tokens follow before the caller has written anything.
    #[test]
    fn space_toggles_the_chosen_row_and_the_title_follows() {
        let mut panel = sample();
        assert_eq!(
            shown(&lines(&panel.view(), 80, 12)[0]),
            "Skills · 2/3 bật (~700 tok)"
        );

        assert_eq!(
            panel.key(KeyCode::Char(' ')),
            Some(Action::Toggle {
                name: "slop-audit".to_string()
            })
        );
        let view = panel.view();
        assert!(!view.rows[0].enabled, "the copy here flipped first");
        assert_eq!((view.enabled, view.tokens), (1, 400));
        assert_eq!(
            shown(&lines(&view, 80, 12)[0]),
            "Skills · 1/3 bật (~400 tok)",
            "the title is already the new total"
        );

        // The same key again puts it back, so one key reaches both sides.
        assert_eq!(
            panel.key(KeyCode::Char(' ')),
            Some(Action::Toggle {
                name: "slop-audit".to_string()
            })
        );
        assert_eq!(panel.view().tokens, 700);

        // `j` walks down, and `Space` acts on wherever the walk stopped.
        panel.key(KeyCode::Char('j'));
        panel.key(KeyCode::Char('j'));
        assert_eq!(
            panel.key(KeyCode::Char(' ')),
            Some(Action::Toggle {
                name: "juice".to_string()
            })
        );
        assert_eq!(panel.view().enabled, 3);
        // Down stops at the last row instead of wrapping round to the first.
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().selected, 2);
        panel.key(KeyCode::Up);
        panel.key(KeyCode::Char('k'));
        panel.key(KeyCode::Char('k'));
        assert_eq!(panel.view().selected, 0);
    }

    /// (3) One click chooses and a second click on the same row toggles — and a move
    /// in between breaks the pair, so the first click on a row is never the toggle.
    #[test]
    fn a_second_click_on_the_same_row_toggles_and_the_first_only_chooses() {
        let mut panel = sample();
        let targets = hits(&panel.view(), 80, 12, 5);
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
        assert!(panel.view().rows[1].enabled, "and changes nothing");

        assert_eq!(
            panel.click(second, &targets),
            Some(Action::Toggle {
                name: "graphify".to_string()
            }),
            "the second click toggles"
        );
        assert!(!panel.view().rows[1].enabled);

        // A key between two clicks is the reader changing their mind.
        let targets = hits(&panel.view(), 80, 12, 5);
        assert_eq!(panel.click(second, &targets), None, "chooses row 1 again");
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.click(second, &targets), None, "a pair was broken");
        assert!(!panel.view().rows[1].enabled, "so nothing was toggled");

        // A click on the title or on the dark below the dock names no row, and a
        // target past the end of the list is refused rather than indexed.
        let targets = hits(&panel.view(), 80, 12, 5);
        assert_eq!(panel.click(5, &targets), None, "the title is not a row");
        assert_eq!(panel.click(200, &targets), None, "nor is the dark below it");
        assert_eq!(panel.click(9, &[(9, Hit::Row(99))]), None);
        assert_eq!(panel.view().selected, 1, "and nothing moved");
    }

    /// (4) The mark is a button of its own: a press on it toggles at once, with no
    /// choosing click first, and it takes the selection with it so the keys follow the
    /// reader's eye.
    #[test]
    fn a_press_on_the_mark_toggles_at_once() {
        let mut panel = sample();
        assert_eq!(
            panel.press(Act::Toggle { row: 2 }),
            Some(Action::Toggle {
                name: "juice".to_string()
            })
        );
        let view = panel.view();
        assert!(view.rows[2].enabled, "on, in one gesture");
        assert_eq!(view.selected, 2, "and chosen");
        assert_eq!(view.enabled, 3);

        // The mark of the row that is already chosen still toggles: it is a button,
        // not half of the click pair.
        assert_eq!(
            panel.press(Act::Toggle { row: 2 }),
            Some(Action::Toggle {
                name: "juice".to_string()
            })
        );
        assert!(!panel.view().rows[2].enabled);

        // The mark stands in the same column on every row, chosen or not, and says
        // what the list holds.
        let drawn = lines(&panel.view(), 40, 12);
        let rows: Vec<&Line<'static>> = drawn
            .iter()
            .filter(|line| {
                ["slop-audit", "graphify", "juice"]
                    .iter()
                    .any(|name| shown(line).contains(name))
            })
            .collect();
        assert_eq!(rows.len(), 3, "one row each");
        assert_eq!(cells(rows[2], MARK_COLUMN, MARK_WIDTH), "[ ]", "off");
        assert_eq!(cells(rows[1], MARK_COLUMN, MARK_WIDTH), "[x]", "on");
        // A row index past the end of the list is refused rather than indexed.
        assert_eq!(panel.press(Act::Toggle { row: 99 }), None);
        assert_eq!(panel.view().enabled, 2, "and nothing moved");
    }

    /// (5) Every button of the foot answers its own action — `Enter` saves, `s` keeps
    /// it to the session, `Esc` closes — and the six are index aligned across
    /// [`footer_acts`], [`foot_columns`] and [`hits`].
    #[test]
    fn every_foot_button_answers_its_own_action() {
        let view = sample().view();
        let acts = footer_acts(&view);
        assert_eq!(acts.len(), KEYS.len(), "the six the foot draws");
        assert_eq!(foot_columns(&view, 80, 12).len(), acts.len());

        // The targets on the foot row name each button once, in drawing order.
        let targets = hits(&view, 80, 12, 0);
        let foot: Vec<u8> = targets
            .iter()
            .filter_map(|(_, hit)| match hit {
                Hit::Foot(index) => Some(*index),
                Hit::Row(_) => None,
            })
            .collect();
        assert_eq!(foot, (0..6).collect::<Vec<u8>>(), "one target per button");
        let foot_row = targets
            .iter()
            .find(|(_, hit)| matches!(hit, Hit::Foot(_)))
            .map(|(row, _)| *row)
            .expect("the foot is on screen");
        assert!(
            targets
                .iter()
                .all(|(row, hit)| !matches!(hit, Hit::Foot(_)) || *row == foot_row),
            "the six share one row"
        );

        // Each button asks for what the keyboard would: the two that only move or open
        // a line answer with nothing, and the four that decide answer.
        let answers: Vec<Option<Action>> = acts.iter().map(|act| sample().press(*act)).collect();
        assert_eq!(answers[0], None, "`↑↓/jk` only moves");
        assert_eq!(
            answers[1],
            Some(Action::Toggle {
                name: "slop-audit".to_string()
            }),
            "Space toggles"
        );
        assert_eq!(answers[2], None, "`/` opens the filter line");
        assert_eq!(answers[3], Some(Action::Save), "Enter lưu");
        assert_eq!(answers[4], Some(Action::SessionOnly), "s phiên này");
        assert_eq!(answers[5], Some(Action::Close), "Esc đóng");

        // `↑↓/jk` is one button and two directions: a press on it is a row down.
        let mut panel = sample();
        panel.press(Act::Key(KeyCode::Down));
        assert_eq!(panel.view().selected, 1, "the next row, as a reader meant");

        // A click that names only the foot's row cannot say which button it landed on,
        // so it answers nothing rather than guessing — the caller resolves the column
        // with `foot_columns` and calls `press`.
        let mut panel = sample();
        assert_eq!(panel.click(foot_row, &hits(&panel.view(), 80, 12, 0)), None);
        assert_eq!(panel.view().selected, 0, "and nothing moved");
        assert_eq!(panel.view().enabled, 2);
    }

    /// (6) A target lies on the words it names: the columns of a button hold its key
    /// and its words, stop before the ` · `, and stay inside the row at every width.
    #[test]
    fn a_foot_target_covers_the_button_and_stops_at_the_dot() {
        let view = sample().view();
        for (width, height) in [(80u16, 12u16), (40, 24)] {
            let drawn = lines(&view, width, height);
            let columns = foot_columns(&view, width, height);
            let targets = hits(&view, width, height, 0);
            let foot_row = targets
                .iter()
                .find(|(_, hit)| matches!(hit, Hit::Foot(_)))
                .map(|(row, _)| *row)
                .expect("the foot is on screen");
            let line = &drawn[foot_row as usize];
            assert_eq!(width_of_line(line), width as usize, "the row is full");
            assert!(!columns.is_empty(), "at least one button at {width}");

            for (at, (column, wide)) in columns.iter().enumerate() {
                assert!(
                    *column + *wide <= width,
                    "button {at} ends inside the row at {width}"
                );
                let said = cells(line, *column, *wide);
                let key = &KEYS[at];
                assert!(
                    format!("{} {}", key.glyph, key.what.of(Lang::Vi)).starts_with(said.as_str()),
                    "button {at} says what it drew at {width}: {said:?}"
                );
                if *column >= 2 {
                    assert_eq!(cells(line, column - 2, 1), "·", "the dot is outside");
                    assert_eq!(cells(line, column - 1, 1), " ", "and so is its space");
                }
            }
        }
    }

    /// (7) A pointer on a button tints that button and nothing else: the ` · ` between
    /// two buttons keeps its own colours, and a pointer over nothing leaves every row
    /// exactly as it was.
    #[test]
    fn a_hovered_button_is_tinted_without_its_separators() {
        let view = sample().view();
        let drawn = lines(&view, 80, 12);
        assert_eq!(
            lines_hovered(&view, 80, 12, None),
            drawn,
            "no pointer, no tint"
        );

        let columns = foot_columns(&view, 80, 12);
        let tint = crate::mouse::hover_style()
            .bg
            .expect("the tint is a background");
        // The second button, `Space bật/tắt`, so it has a neighbour on either side.
        let (column, wide) = columns[1];
        let lit = lines_hovered(&view, 80, 12, Some(1));
        let foot_row = foot_at(&drawn);
        for (at, (before, after)) in drawn.iter().zip(&lit).enumerate() {
            if at != foot_row {
                assert_eq!(before, after, "row {at} moved under the pointer");
            }
        }
        let line = &lit[foot_row];
        assert_eq!(
            tinted(line, tint),
            (column, wide),
            "the button is one run, and the dots are not in it"
        );
        assert_eq!(
            cells(line, column, wide),
            "Space bật/tắt",
            "the tinted cells are the words"
        );
        assert_eq!(cells(line, column - 2, 1), "·", "the dot keeps its colour");
        assert_eq!(cells(line, column + wide, 1), " ", "and the next separator");
        assert_eq!(
            tinted(&drawn[foot_row], tint),
            (80, 0),
            "the row's fill is not part of the button either"
        );
    }

    /// (8) The chosen row is a band across the dock, on its own row, and the mark keeps
    /// its column inside it.
    #[test]
    fn the_chosen_row_carries_a_full_width_band() {
        let mut panel = sample();
        panel.key(KeyCode::Char('j'));
        let view = panel.view();
        let drawn = lines(&view, 40, 12);
        let tint = crate::SELECT_BG.color();
        let banded: Vec<usize> = (0..drawn.len())
            .filter(|at| tinted(&drawn[*at], tint).1 > 0)
            .collect();
        assert_eq!(banded.len(), 1, "one band, one row");
        let row = banded[0];
        assert_eq!(
            tinted(&drawn[row], tint),
            (0, 40),
            "the band starts at the frame and ends at it"
        );
        assert_eq!(cells(&drawn[row], 1, 1), "›", "the arrow marks the row");
        assert_eq!(
            cells(&drawn[row], MARK_COLUMN, MARK_WIDTH),
            "[x]",
            "the mark stays put"
        );
        assert_eq!(cells(&drawn[row], NAME_COLUMN, 8), "graphify");
        // Every other row draws the mark in the same column and no arrow. The rows
        // that are list rows are the ones the frame gave a target to, so the title and
        // the foot are not mistaken for one of them.
        let targets = hits(&view, 40, 12, 0);
        let rows: Vec<usize> = targets
            .iter()
            .filter_map(|(at, hit)| match hit {
                Hit::Row(_) => Some(*at as usize),
                Hit::Foot(_) => None,
            })
            .collect();
        assert_eq!(rows.len(), 3, "three rows on screen");
        assert!(rows.contains(&row), "the band is on one of them");
        for at in rows.iter().filter(|at| **at != row) {
            assert_ne!(cells(&drawn[*at], 1, 1), "›", "row {at} is not chosen");
            assert!(
                ["[x]", "[ ]"].contains(&cells(&drawn[*at], MARK_COLUMN, MARK_WIDTH).as_str()),
                "row {at} still shows its mark"
            );
        }
    }

    /// (9) At a sliver, a narrow dock and a wide one, at six rows and at twelve and at
    /// twenty-four: every row is exactly the width it was handed, and every target lies
    /// on a row inside the frame.
    #[test]
    fn every_row_fills_the_width_and_every_target_stays_inside() {
        for width in [20u16, 40, 80] {
            for height in [6u16, 12, 24] {
                for filtered in [false, true] {
                    let mut panel = sample();
                    if filtered {
                        panel.key(KeyCode::Char('/'));
                        typed(&mut panel, "zzz");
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
                    // A dock with no room at all draws nothing and answers nothing.
                    assert!(lines(&view, 0, 12).is_empty());
                    assert!(hits(&view, 0, 12, 0).is_empty());
                    assert!(lines(&view, 40, 0).is_empty());
                    assert!(hits(&view, 40, 0, 0).is_empty());
                }
            }
        }
    }

    /// (10) An empty list says why it is empty, offers the keys anyway, and counts from
    /// zero rather than leaving the title half-written.
    #[test]
    fn an_empty_list_says_so_and_draws_no_rows() {
        let view = self::panel(Vec::new()).view();
        assert!(view.rows.is_empty());
        assert_eq!(view.note.as_deref(), Some(no_match(Lang::Vi)));
        assert_eq!((view.enabled, view.total, view.tokens), (0, 0, 0));

        let drawn = lines(&view, 40, 12);
        assert_eq!(shown(&drawn[0]), "Skills · 0/0 bật (~0 tok)");
        assert_eq!(shown(&drawn[1]), "/ Search skills");
        assert!(
            drawn
                .iter()
                .map(shown)
                .any(|line| line == no_match(Lang::Vi)),
            "the reason is on screen: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );
        // The foot survives an empty list: a dock with no rows still says how it is
        // driven, and its buttons are still targets.
        let targets = hits(&view, 40, 12, 0);
        assert!(
            targets.iter().any(|(_, hit)| matches!(hit, Hit::Foot(_))),
            "the keys are still there: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );
        assert!(
            drawn
                .last()
                .is_some_and(|line| shown(line).contains("Space")),
            "the foot is the last row: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );
        // Nothing to act on: no row targets at all, and the keys that would need a row
        // answer nothing rather than indexing into an empty list.
        assert!(targets.iter().all(|(_, hit)| matches!(hit, Hit::Foot(_))));
        let mut panel = self::panel(Vec::new());
        assert_eq!(panel.press(Act::Key(KeyCode::Char(' '))), None);
        assert_eq!(panel.press(Act::Toggle { row: 0 }), None);
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::Save));
    }

    /// (11) An answer from the caller replaces the list, keeps the chosen row by name,
    /// and clears the note that described the state it replaced.
    #[test]
    fn set_skills_keeps_the_chosen_row_by_name() {
        let mut panel = sample();
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.view().rows[panel.view().selected].name, "graphify");
        panel.set_note(Some("đã lưu".to_string()));
        assert_eq!(panel.view().note.as_deref(), Some("đã lưu"));

        // The same three packs, renumbered: the choice follows the name.
        panel.set_skills(vec![
            skill("juice", "global", 300, false),
            skill("slop-audit", "global", 300, true),
            skill("graphify", "repo", 400, true),
        ]);
        let view = panel.view();
        assert_eq!(view.selected, 2, "graphify, wherever it moved to");
        assert_eq!(view.rows[2].name, "graphify");
        assert_eq!(view.note, None, "the old answer is gone");

        // A pack that disappears leaves the first row chosen rather than none.
        panel.set_skills(vec![
            skill("juice", "global", 300, false),
            skill("slop-audit", "global", 300, true),
        ]);
        assert_eq!(panel.view().selected, 0);
        assert_eq!(panel.view().total, 2);

        // An empty answer is an empty list, with the line that says so.
        panel.set_skills(Vec::new());
        let view = panel.view();
        assert!(view.rows.is_empty());
        assert_eq!(view.note.as_deref(), Some(no_match(Lang::Vi)));

        // A filter and a short answer together keep the selection inside the rows the
        // filter left standing.
        let mut panel = sample();
        panel.key(KeyCode::Char('j'));
        panel.key(KeyCode::Char('j'));
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "s");
        assert_eq!(panel.view().selected, 0, "one row left, so the first one");
        panel.set_skills(vec![
            skill("slop-audit", "global", 300, true),
            skill("juice", "global", 300, false),
        ]);
        assert_eq!(panel.view().rows.len(), 1, "the filter still stands");
        assert_eq!(panel.view().selected, 0);
    }

    /// (12) The four decisions are the four the contract names, and the note the caller
    /// writes is the one that is drawn — a refusal in the error colour, the empty-list
    /// line in the quiet grey.
    #[test]
    fn the_four_actions_and_the_note_row() {
        let mut panel = sample();
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::Save));
        assert_eq!(panel.key(KeyCode::Char('s')), Some(Action::SessionOnly));
        assert_eq!(panel.key(KeyCode::Esc), Some(Action::Close));

        panel.set_note(Some("chưa ghi được config".to_string()));
        let view = panel.view();
        assert_eq!(view.note.as_deref(), Some("chưa ghi được config"));
        let drawn = lines(&view, 60, 12);
        let at = row_saying(&drawn, "chưa ghi được config").expect("the note is on screen");
        let colours: Vec<Option<Color>> =
            drawn[at].spans.iter().map(|span| span.style.fg).collect();
        assert!(
            colours.contains(&Some(crate::ERR.color())),
            "a refusal takes the error colour: {colours:?}"
        );

        // The empty-list line is information rather than a refusal, and keeps the muted
        // grey.
        let empty = self::panel(Vec::new()).view();
        let drawn = lines(&empty, 60, 12);
        let at = row_saying(&drawn, no_match(Lang::Vi)).expect("the line is on screen");
        let colours: Vec<Option<Color>> =
            drawn[at].spans.iter().map(|span| span.style.fg).collect();
        assert!(
            colours.contains(&Some(crate::NOTE.color())),
            "the empty-list line stays quiet: {colours:?}"
        );

        // The caller's note wins over the line about the empty list, because the caller
        // knows what happened and this file does not.
        let mut panel = self::panel(Vec::new());
        panel.set_note(Some("lọc xong".to_string()));
        assert_eq!(panel.view().note.as_deref(), Some("lọc xong"));
        panel.set_note(None);
        assert_eq!(panel.view().note.as_deref(), Some(no_match(Lang::Vi)));

        // `Enter` answers from the filter line too, because filtering is how a reader
        // finds the pack they want to keep — while `s` is a letter there, so a name that
        // holds one can be searched for.
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "ju");
        assert_eq!(panel.view().rows.len(), 1);
        assert_eq!(panel.key(KeyCode::Enter), Some(Action::Save));
        assert_eq!(panel.key(KeyCode::Char('s')), None, "`s` types instead");
        assert_eq!(panel.view().filter, "jus");
    }

    /// (13) A long list scrolls just enough to keep the chosen row on screen, and the
    /// targets follow the rows that moved.
    #[test]
    fn a_long_list_scrolls_to_keep_the_chosen_row() {
        let skills = (0..40)
            .map(|at| skill(&format!("pack-{at:02}"), "repo", 10, at % 2 == 0))
            .collect();
        let mut panel = panel(skills);
        for _ in 0..30 {
            panel.key(KeyCode::Char('j'));
        }
        let view = panel.view();
        assert_eq!(view.selected, 30);
        assert_eq!((view.enabled, view.total), (20, 40));
        let drawn = lines(&view, 40, 12);
        let said: Vec<String> = drawn.iter().map(shown).collect();
        assert!(
            said.iter().any(|line| line.contains("pack-30")),
            "the chosen row is on screen: {said:?}"
        );
        assert!(
            !said.iter().any(|line| line.contains("pack-00")),
            "and the top of the list scrolled away: {said:?}"
        );
        let targets = hits(&view, 40, 12, 0);
        let chosen = targets
            .iter()
            .find(|(_, hit)| *hit == Hit::Row(30))
            .expect("the chosen row is a target")
            .0;
        assert_eq!(
            cells(&drawn[chosen as usize], NAME_COLUMN, 7),
            "pack-30",
            "the target is on the row that says it"
        );
        // The count is the whole list, however few of it fit.
        assert!(shown(&drawn[0]).starts_with("Skills · 20/40 bật"));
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

    /// (14) The table's four columns stand in the same cells on every row: the mark
    /// says on or off in its own column, the names all start on one cell, the roots
    /// on another, and the costs end on a third — whatever the lengths of the names
    /// above and below.
    #[test]
    fn the_table_lines_up_its_four_columns() {
        let view = sample().view();
        let frame = painted(&view, 60, 12);
        let rows: Vec<u16> = ["slop-audit", "graphify", "juice"]
            .iter()
            .map(|name| painted_line(&frame, name))
            .collect();

        // The mark: three cells of its own, `[x]` on and `[ ]` off, in the same
        // column on all three rows.
        assert_eq!(
            painted_cells(&frame, MARK_COLUMN, rows[0], MARK_WIDTH),
            "[x]"
        );
        assert_eq!(
            painted_cells(&frame, MARK_COLUMN, rows[1], MARK_WIDTH),
            "[x]"
        );
        assert_eq!(
            painted_cells(&frame, MARK_COLUMN, rows[2], MARK_WIDTH),
            "[ ]"
        );

        // The name, the root and the cost: one column each, read off the cells
        // rather than off the builder that meant to put them there.
        let mut names = Vec::new();
        let mut roots = Vec::new();
        let mut costs = Vec::new();
        // `find` answers in bytes and a column is a cell, so the arrow's three
        // bytes are counted back to the one cell it is painted in.
        let column = |text: &str, at: usize| text[..at].chars().count();
        for (at, row) in rows.iter().enumerate() {
            let text = painted_row(&frame, *row);
            let name = view.rows[at].name.clone();
            let starts: Vec<usize> = text
                .match_indices(name.as_str())
                .map(|(at, _)| at)
                .collect();
            assert_eq!(starts.len(), 1, "`{name}` is on one row, once: {text:?}");
            names.push(column(&text, starts[0]));
            roots.push(
                text.find(&view.rows[at].source)
                    .map(|at| column(&text, at))
                    .unwrap_or_else(|| panic!("the root is on the row: {text:?}")),
            );
            costs.push(
                text.find(" tok")
                    .map(|at| column(&text, at + 4))
                    .unwrap_or_else(|| panic!("the cost is on the row: {text:?}")),
            );
        }
        assert!(
            names.iter().all(|at| *at as u16 == NAME_COLUMN),
            "the names all start on one cell: {names:?}"
        );
        assert!(
            roots.iter().all(|at| *at == roots[0]),
            "the roots all start on one cell: {roots:?}"
        );
        assert!(
            costs.iter().all(|at| *at == costs[0]),
            "the costs all end on one cell: {costs:?}"
        );
        // The name column is worth its width: the longest name is not cut, and the
        // columns after it start past it.
        assert!(
            roots[0] > names[0] + "slop-audit".len(),
            "a gap between the columns: {names:?} {roots:?}"
        );

        // A dock too narrow for everything drops the cost first and the root after
        // it, and still writes every row no wider than it was handed.
        for width in [40u16, 30, 24, 18] {
            let narrow = painted(&view, width, 12);
            for at in 0..narrow.area.height {
                assert!(
                    painted_row(&narrow, at).chars().count() <= width as usize,
                    "row {at} spilled past {width}"
                );
            }
            let text = painted_row(&narrow, rows[0]);
            assert!(
                text.contains("slop-audit"),
                "{width} kept the name: {text:?}"
            );
        }
        // At a sliver the mark and a cut name are still what a row is for.
        let sliver = painted(&view, 14, 12);
        assert_eq!(
            painted_cells(&sliver, MARK_COLUMN, rows[0], MARK_WIDTH),
            "[x]",
            "the mark survives the narrowest dock"
        );
        assert!(
            painted_row(&sliver, rows[0]).contains("slop"),
            "{:?}",
            painted_row(&sliver, rows[0])
        );
    }

    /// (15) The preview keeps its two rows whatever the description is, wraps on
    /// whole words at the width it was given, and marks the cut with `…` when there
    /// is more text than there are rows.
    #[test]
    fn the_preview_keeps_two_rows_and_cuts_a_long_description() {
        let mut panel = self::panel(vec![
            described("short", "project", "a taste model", 300, false),
            described(
                "long",
                "project",
                "one two three four five six seven eight nine ten eleven twelve thirteen",
                300,
                false,
            ),
        ]);
        // The two rows under the last row of the list: the region is always there.
        let under = |view: &View| {
            let drawn = lines(view, 40, 12);
            let last = hits(view, 40, 12, 0)
                .iter()
                .filter_map(|(row, hit)| matches!(hit, Hit::Row(_)).then_some(*row))
                .max()
                .expect("the list has rows");
            let preview = (last + 1) as usize;
            (
                drawn.clone(),
                shown(&drawn[preview]),
                shown(&drawn[preview + 1]),
                preview,
            )
        };

        let view = panel.view();
        let (short_drawn, first, second, preview) = under(&view);
        assert_eq!(first, "a taste model", "the short one fits on one row");
        assert_eq!(second, "", "and the region keeps its second row anyway");
        assert!(
            short_drawn.len() > preview + 2,
            "the foot is still under the two rows"
        );
        assert!(
            shown(short_drawn.last().expect("rows")).contains("Space"),
            "and it is the last row: {:?}",
            short_drawn.iter().map(shown).collect::<Vec<_>>()
        );

        panel.key(KeyCode::Char('j'));
        let view = panel.view();
        let (long_drawn, first, second, preview) = under(&view);
        assert_eq!(
            first, "one two three four five six seven",
            "the wrap fills the first row with whole words"
        );
        assert_eq!(
            second, "eight nine ten eleven twelve thirteen",
            "and the second with the rest, no word cut in half"
        );
        assert!(
            !second.contains('…'),
            "nothing was left over, so nothing is marked"
        );
        assert_eq!(preview, under(&view).3, "the region did not move");
        // The dock is the same height either way: the rows above do not move when the
        // description under them gets longer.
        assert_eq!(
            short_drawn.len(),
            long_drawn.len(),
            "a fixed region, whatever it holds"
        );

        // A third row's worth of text spends the second row's last cell on the mark.
        let panel = self::panel(vec![described(
            "worse",
            "project",
            "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
            300,
            false,
        )]);
        let (_, first, second, _) = under(&panel.view());
        assert_eq!(first, "one two three four five six seven");
        assert_eq!(second, "eight nine ten eleven twelve thirteen…");
        assert!(
            UnicodeWidthStr::width(second.as_str()) <= 38,
            "the mark fits inside the row: {second:?}"
        );
    }

    /// (16) A list taller than its room gets a bar on the last column, and a list
    /// that fits gets none: a track with no travel on it claims there is more to see.
    #[test]
    fn a_long_list_gets_a_bar_and_a_short_one_does_not() {
        // Two rows fit in twelve, so nothing is off screen.
        assert_eq!(scroll(&sample().view(), 60, 12), None);
        // An empty list has nothing to scroll either.
        assert_eq!(scroll(&panel(Vec::new()).view(), 60, 12), None);

        let skills = (0..40)
            .map(|at| skill(&format!("pack-{at:02}"), "project", 10, at % 2 == 0))
            .collect();
        let mut panel = panel(skills);
        for _ in 0..30 {
            panel.key(KeyCode::Char('j'));
        }
        let view = panel.view();
        let bar = scroll(&view, 40, 12).expect("the list is taller than the room");
        assert_eq!(
            bar.column, 39,
            "the last column, which every row leaves free"
        );
        assert_eq!(bar.content, 40, "the list's own length");
        assert_eq!(
            bar.height as usize, bar.viewport,
            "the track is the rows drawn"
        );

        // The bar covers exactly the rows the list was drawn in.
        let list: Vec<u16> = hits(&view, 40, 12, 0)
            .iter()
            .filter_map(|(row, hit)| matches!(hit, Hit::Row(_)).then_some(*row))
            .collect();
        assert_eq!(bar.row, *list.iter().min().expect("rows"));
        assert_eq!(bar.height as usize, list.len());
        // The thumb starts where the rows on screen start: the chosen row is on
        // screen, and the list scrolled no further than it had to.
        assert!(bar.position > 0, "it scrolled: {bar:?}");
        assert!(
            bar.position <= view.selected && view.selected < bar.position + bar.viewport,
            "the chosen row is on screen: {bar:?}"
        );

        // Every row of the list leaves the bar its column, so the two never collide.
        let drawn = lines(&view, 40, 12);
        for (row, hit) in hits(&view, 40, 12, 0) {
            if matches!(hit, Hit::Row(_)) {
                assert_eq!(
                    cells(&drawn[row as usize], bar.column, 1),
                    " ",
                    "row {row} is free for the bar"
                );
            }
        }
    }
}
