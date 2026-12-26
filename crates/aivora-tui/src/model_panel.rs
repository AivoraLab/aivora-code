//! The "Select Model" dock: the profiles a config offers, the few things the
//! panel can change about one of them, and the form that adds another.
//!
//! Two halves, in this order. [`Panel`] is the state machine: it holds the
//! models the binary sent, the filter, the add form and the dock's own mode, and
//! turns one key at a time into an [`Action`] the caller carries out. Nothing
//! here opens a config, a provider or a channel — this is the last crate in the
//! chain, so "save this" is a request for the caller, never something this file
//! performs.
//!
//! [`lines`] and [`rows_at`] are the drawing, and they are two readings of one
//! [`Plan`]: the same arithmetic decides how much of the frame belongs to the
//! title, the blank lines, the list, the note and the key lines, so a click
//! target can never name a row the frame does not draw. The list keeps two key
//! lines and the form has one foot of its own. Every row is clipped to the width
//! it was handed and then filled out to it, which is what makes the chosen row
//! read as a band across the dock rather than as a highlight behind its own
//! letters; the one column of gutter on the left is drawn here for the same
//! reason, so the band starts and ends where the frame does. A dock too small to
//! hold everything drops the key lines first and then the list from the bottom,
//! because the list is what the reader opened.
//!
//! The pointer reaches the same two answers the keys do, through [`Panel::click`]
//! and the targets [`rows_at`] built for the frame on screen: one click on a row
//! chooses it, a second click on the row that is already chosen applies it and
//! saves, and the `+ Thêm model / provider mới` line at the foot of the list is
//! the way into the form without the `a` key. The form's base URL cell is a text
//! field first and a picker second: `↑`/`↓` there walk the base URLs the config
//! already holds, and typing over the result is always allowed.
//!
//! One limitation is worth stating where it is enforced: [`Panel::key`] takes a
//! bare [`KeyCode`], which cannot carry modifiers, so the `Ctrl+Enter` the panel
//! documents is unreachable from that signature — crossterm hands it over as
//! `KeyCode::Enter` and nothing here can tell the two apart. `Enter` on the last
//! field (`Thinking`) is therefore the way to submit the form, and `Enter` on an
//! earlier field moves on to the next one, which is what a reader pressing it
//! early wants anyway. The same limitation is why the `/models` fetch is not a
//! branch of [`Panel::key`] either: `Ctrl+F` arrives at this crate as a plain
//! `f`, so the surface that can see the modifier calls [`Panel::fetch`] itself,
//! and [`Act::Fetch`] lets the foot's button ask for the identical thing.
//!
//! The dock does three more things than it used to. `e` opens the same form over
//! the chosen row's own values — the id included, so an edit can rename the
//! profile's table — and the `Enter` there asks for [`Action::Update`] instead of
//! [`Action::Add`]. `d` asks twice before anything goes: the first press only
//! says what the second one would do, because a row that disappears on one
//! keystroke is a row nobody meant to lose, and the line the panel prints names
//! the row it is about so the two presses cannot be about two rows. A profile
//! that is the only one the config holds is refused outright: deleting it would
//! leave a run with no model at all, and the note says so instead of doing it.
//!
//! `Ctrl+F` inside the form asks the binary for the ids the endpoint lists. This
//! crate opens no connection of its own — it is the last in the chain and reads
//! no file, so it cannot read an environment variable either — and the answer
//! arrives as [`Panel::set_fetched`]. The ids become a short list over the form's
//! body that the same filter narrows, and choosing one fills the `model` cell,
//! with the window the endpoint stated when it stated one. `Esc` closes that list
//! and leaves the form standing: the reader was choosing one of its cells, not
//! leaving the dock.
//!
//! The fetch sits on a modifier because every cell of the form is a text field,
//! and a letter a command claims is a letter a model id cannot carry: `flash` and
//! `fireworks` are typed into a cell like any other word, and a form that eats the
//! `f` cannot be used to write either of them down. So `f` alone types an `f`,
//! and the request is spelled `Ctrl+F` on the foot — the one button of the form
//! whose key carries more than a letter.
//!
//! The form also asks on its own, without a keypress, once it names enough of an
//! endpoint to be worth asking: a base URL and a key — or no key at all, which is
//! how a local server is described. [`Panel::tick`] is that half, and the loop
//! hands it the clock it is already keeping, so nothing sleeps and no key waits.
//! A change to either cell restarts a short deadline ([`FETCH_DELAY`]) and only
//! the deadline that outlives the typing asks, which is what keeps a request per
//! keystroke off the wire. An answer nobody asked for arrives as
//! [`Panel::set_fetched`] with [`Panel::auto_wait`] set, and it takes no keys: it
//! is a list of suggestions under the cells, and the caret stays where the reader
//! left it. `Ctrl+F` is still the way to open the list properly.
//!
//! The layout is the table the other docks draw, not a column of labels: five
//! rows, each with its name in a fixed column and its value under the one beside
//! it, so the eye can run down either edge. The last row holds three cells side
//! by side — `in: 300k · out: 20k · thinking: high` — because they are one
//! thought: how large the window is, how long the answer may be, and how hard the
//! model is asked to think. A value is never reformatted here: the two token
//! cells travel as the reader typed them (`128k`, `20k`, blank) and the config
//! crate's own parser is the only thing that decides what they mean.
//!
//! The key cell is the one place the frame prints something other than what it
//! holds. A variable's name is printed as itself — the reader is editing a name —
//! while a key pasted into the same cell is starred out, and a word beside the
//! value says which of the two the cell holds. That is drawing only: the string
//! the form submits is the string the reader typed, and the crate that writes the
//! file decides whether it lands in `api_key_env` or in `api_key`.

use crate::lang::{self, Lang};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::time::Instant;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What the dock calls itself, in `lang`. It is said once, at the top of the
/// panel, in the accent colour; the frame around the dock says nothing of its
/// own.
pub fn title(lang: Lang) -> &'static str {
    lang::model::TITLE.of(lang)
}

/// The one line the panel says when the list it would draw is empty.
pub fn no_match(lang: Lang) -> &'static str {
    lang::model::NO_MATCH.of(lang)
}

/// The last line of the list: the form without the `a` key. It is drawn even
/// when the list is empty, because an empty config is exactly the one that needs
/// a way to add to it.
pub fn add_row(lang: Lang) -> &'static str {
    lang::model::ADD_ROW.of(lang)
}

/// What the form says while the binary is asking the endpoint for its ids. The
/// dock itself opens no connection, so this is a wait it can only report.
pub fn loading(lang: Lang) -> &'static str {
    lang::model::LOADING.of(lang)
}

/// One key of a foot: the glyphs to press, what it does, and what the dock does
/// when the pointer presses the button instead — the same [`Act`] the keyboard
/// reaches, so the two ways in cannot drift apart.
struct Key {
    glyph: &'static str,
    what: lang::Words,
    act: Act,
}

/// The list's foot, in the order it is drawn and the order the height keeps it:
/// the four keys of the first line, then the six of the second.
///
/// `↑↓/jk` is one button and two directions, so a press on it is `↓`, the way a
/// reader who reached for the mouse means "the next row".
const KEYS: [Key; 10] = [
    Key {
        glyph: "↑↓/jk",
        what: lang::model::MOVE,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "Enter",
        what: lang::model::APPLY_AND_SAVE,
        act: Act::Key(KeyCode::Enter),
    },
    Key {
        glyph: "s",
        what: lang::model::THIS_SESSION,
        act: Act::Key(KeyCode::Char('s')),
    },
    Key {
        glyph: "/",
        what: lang::model::SEARCH,
        act: Act::Key(KeyCode::Char('/')),
    },
    Key {
        glyph: "Esc",
        what: lang::model::CLOSE,
        act: Act::Key(KeyCode::Esc),
    },
    Key {
        glyph: "a",
        what: lang::model::ADD,
        act: Act::Key(KeyCode::Char('a')),
    },
    Key {
        glyph: "e",
        what: lang::model::EDIT,
        act: Act::Key(KeyCode::Char('e')),
    },
    Key {
        glyph: "d",
        what: lang::model::DELETE,
        act: Act::Key(KeyCode::Char('d')),
    },
    Key {
        glyph: "c",
        what: lang::Words::same("context window"),
        act: Act::Key(KeyCode::Char('c')),
    },
    Key {
        glyph: "t",
        what: lang::Words::same("thinking"),
        act: Act::Key(KeyCode::Char('t')),
    },
];

/// The first key line of the list draws the leading half of [`KEYS`]; the second
/// draws the rest.
const KEYS_FIRST_LINE: usize = 4;

/// The form's own foot. The list's keys are not the form's — `j` is a letter
/// here, not a row — so the dock says what the cells answer to instead.
///
/// `Enter` is [`Act::Save`] rather than the bare key: the button says "lưu", and
/// a press on it must save whatever cell the caret happens to be in, while the
/// key itself walks the ring when it is pressed early. `Ctrl+F` is
/// [`Act::Fetch`] for the same kind of reason: the modifier is the surface's to
/// see, so the button asks the panel for the request directly instead of naming
/// a key this crate cannot be told apart from a typed letter.
const FORM_KEYS: [Key; 4] = [
    Key {
        glyph: "Tab/↑↓",
        what: lang::model::NEXT_FIELD,
        act: Act::Key(KeyCode::Tab),
    },
    Key {
        glyph: "Enter",
        what: lang::model::SAVE,
        act: Act::Save,
    },
    Key {
        glyph: "Ctrl+F",
        what: lang::model::FETCH,
        act: Act::Fetch,
    },
    Key {
        glyph: "Esc",
        what: lang::model::BACK,
        act: Act::Key(KeyCode::Esc),
    },
];

/// The form's foot while the caret is on the base URL cell and the config holds
/// a URL to offer: `↑`/`↓` walk those instead of walking the fields.
const FORM_KEYS_BASE_URL: [Key; 5] = [
    Key {
        glyph: "↑↓",
        what: lang::model::BASE_URL,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "Tab",
        what: lang::model::NEXT_CELL,
        act: Act::Key(KeyCode::Tab),
    },
    Key {
        glyph: "Enter",
        what: lang::model::SAVE,
        act: Act::Save,
    },
    Key {
        glyph: "Ctrl+F",
        what: lang::model::FETCH,
        act: Act::Fetch,
    },
    Key {
        glyph: "Esc",
        what: lang::model::BACK,
        act: Act::Key(KeyCode::Esc),
    },
];

/// The foot while the ids the endpoint listed are on screen. The keys are the
/// list's own two — walk it, take the one the marker stands on — and `Esc` is
/// the one that goes back to the form rather than out of the dock.
const PICK_KEYS: [Key; 3] = [
    Key {
        glyph: "↑↓",
        what: lang::model::PICK_MODEL,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "Enter",
        what: lang::model::FILL_MODEL,
        act: Act::Key(KeyCode::Enter),
    },
    Key {
        glyph: "Esc",
        what: lang::model::CLOSE_LIST,
        act: Act::Key(KeyCode::Esc),
    },
];

/// The foot while the endpoint's answer stands under the cells: the arrows walk
/// that list and `Enter` fills the model cell instead of walking on, because the
/// caret is in the one cell an id lands in. `Ctrl+F` still asks again — a listing
/// that came back empty, or an endpoint that was down, is one key from a retry.
const FORM_KEYS_SUGGEST: [Key; 5] = [
    Key {
        glyph: "↑↓",
        what: lang::model::PICK_MODEL,
        act: Act::Key(KeyCode::Down),
    },
    Key {
        glyph: "Tab",
        what: lang::model::NEXT_CELL,
        act: Act::Key(KeyCode::Tab),
    },
    Key {
        glyph: "Enter",
        what: lang::model::FILL_MODEL,
        act: Act::Key(KeyCode::Enter),
    },
    Key {
        glyph: "Ctrl+F",
        what: lang::model::FETCH_AGAIN,
        act: Act::Fetch,
    },
    Key {
        glyph: "Esc",
        what: lang::model::BACK,
        act: Act::Key(KeyCode::Esc),
    },
];

/// How long the form waits after the last keystroke before asking the endpoint
/// what it lists.
///
/// The wait is what turns "the reader is typing a URL" into "the reader has
/// finished one": a request per keystroke would be ten requests for one endpoint
/// and ten answers for the list the reader is about to type over. Half a second
/// is longer than the gap between two keystrokes and shorter than the pause a
/// reader takes before wondering whether anything is happening.
pub const FETCH_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// The most rows the answer stands under the cells for. Beyond this the list is
/// what `Ctrl+F` is for: the form is a form, and a listing of two hundred ids
/// would push the cells it belongs to off the dock.
const SUGGEST_ROWS: usize = 4;

/// How much a model thinks before it answers.
///
/// `Off` is the empty string in the config file — the profile states no
/// `reasoning_effort` at all — so [`Thinking::from_config`] and
/// [`Thinking::as_config`] round-trip every one of the four.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Thinking {
    Off,
    Low,
    Medium,
    High,
}

impl Thinking {
    /// The word the panel shows, and the value the file holds. `Off` is blank:
    /// a row that reasons not at all has no word to print.
    pub fn label(self) -> &'static str {
        match self {
            Thinking::Off => "",
            Thinking::Low => "low",
            Thinking::Medium => "medium",
            Thinking::High => "high",
        }
    }

    /// The next one, wrapping: off → low → medium → high → off. `t` walks this
    /// ring, so one key reaches all four.
    pub fn next(self) -> Thinking {
        match self {
            Thinking::Off => Thinking::Low,
            Thinking::Low => Thinking::Medium,
            Thinking::Medium => Thinking::High,
            Thinking::High => Thinking::Off,
        }
    }

    /// What a `reasoning_effort` string means. Case is ignored, because the file
    /// is the user's and `Low` is the same intent as `low`. Anything the panel
    /// does not know — a hand-written value, a value from a newer build — reads
    /// as `Off` rather than as a refusal: the list still opens.
    pub fn from_config(text: &str) -> Thinking {
        match text.trim().to_ascii_lowercase().as_str() {
            "low" => Thinking::Low,
            "medium" => Thinking::Medium,
            "high" => Thinking::High,
            _ => Thinking::Off,
        }
    }

    /// The value to write back into the config file: [`Thinking::label`], with
    /// `Off` as `""` (no `reasoning_effort` key at all).
    pub fn as_config(self) -> &'static str {
        self.label()
    }
}

/// One configured model, as the caller sends it in: what the panel needs to list
/// it and to remember what it chose.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Model {
    /// The `[providers.<id>]` key, or the legacy table's stand-in id.
    pub id: String,
    /// The model id the profile sends. Empty means the endpoint decides.
    pub model: String,
    /// The endpoint the profile sends to, as the file states it. The form offers
    /// these as quick picks for a profile that has not named one yet, so the
    /// reader types a URL once rather than once per profile.
    pub base_url: String,
    /// The name of the environment variable the profile reads its key from, as
    /// the file states it. The form needs it to be editable — a profile pointed
    /// at another endpoint usually needs another variable — and it is what a
    /// `/models` fetch is authorised with, so it travels with the row.
    pub api_key_env: String,
    /// A context window the profile states, or `None` to size from the
    /// endpoint. `None` is the honest default and the common case.
    pub context: Option<u64>,
    /// An answer cap the profile states, or `None` to let the endpoint decide how
    /// much the model may write. The list prints both numbers on every row, and
    /// the form's `out` cell starts from this one.
    pub output: Option<u64>,
    pub thinking: Thinking,
}

/// One row of the list, as it is drawn.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub id: String,
    pub model: String,
    pub context: Option<u64>,
    pub output: Option<u64>,
    pub thinking: Thinking,
    /// Whether this is the profile the session is running right now: the `•`
    /// row, the one `Enter` would change nothing about.
    pub current: bool,
}

/// What the reader just asked for. The caller turns it into a config write and,
/// where the answer changes what the list shows, answers with
/// [`Panel::set_models`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// `Enter` (`save = true`) or `s` (`save = false`) on the chosen row: run
    /// this profile for the session, and optionally write it to the file.
    Apply {
        id: String,
        thinking: Thinking,
        save: bool,
    },
    /// `c` and a typed window, as typed: blank clears the override so the run
    /// sizes itself from the endpoint, and anything else is a count the config
    /// crate reads — the panel does not decide what `128k` is.
    SetContext { id: String, window: String },
    /// `t`: one turn of the thinking ring for the chosen row.
    SetThinking { id: String, thinking: Thinking },
    /// `a` and a filled form: a new profile.
    ///
    /// `context` and `output` are the two token cells exactly as they were typed
    /// — `300k`, `20k`, or blank for "the default" — because what a count means is
    /// the config crate's answer and not this one's: the panel draws the number
    /// the reader typed and hands the words over.
    Add {
        id: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: String,
        output: String,
        thinking: Thinking,
    },
    /// `e` and a form filled from a row: the profile written over the one the
    /// file already holds.
    ///
    /// `original` is the table the edit replaces and `id` is what it is called
    /// afterwards: the form's id cell is a value like the others, so an edit can
    /// rename the profile, and the caller needs both names to do it — the old one
    /// to find the table, the new one to write it under.
    Update {
        id: String,
        original: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: String,
        output: String,
        thinking: Thinking,
    },
    /// `d` pressed twice: the profile's table goes.
    Delete { id: String },
    /// `Ctrl+F` in the form: ask the binary for the ids the endpoint lists. The
    /// chord carries a modifier a [`KeyCode`] cannot hold, so it reaches the panel
    /// through [`Panel::fetch`] rather than through [`Panel::key`]. This crate
    /// opens no connection of its own, so the fields travel rather than the
    /// request.
    FetchModels {
        base_url: String,
        api_key_env: String,
    },
    /// `Esc` or `q`, outside the form.
    Close,
}

/// What one row of the frame is, for the caller's click targets: a model, or the
/// line that opens the form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// A model row, by index into [`View::rows`].
    Row(usize),
    /// [`ADD_ROW`], the last line of the list.
    Add,
}

/// What a click on the dock asked for.
///
/// The pointer says two things the keys say, and says them in one gesture rather
/// than two: the first click on a row chooses it — which is the move `↑`/`↓`
/// make — and a click on the row that is already chosen applies it and saves,
/// which is `Enter`. The line at the foot of the list is the third: it opens the
/// form, which is `a`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Click {
    /// A row that was not the chosen one is now. Nothing has been applied: the
    /// reader is looking at where `Enter` would land.
    Select(usize),
    /// The chosen row was clicked again: run this profile for the session and
    /// write the choice to the file.
    Apply { id: String, thinking: Thinking },
    /// [`ADD_ROW`]: the caller opens the form with [`Panel::open_form`].
    Add,
}

/// What a press on the dock's foot, or on a row of its form, asks for.
///
/// The two are the same set of answers the keys give, because a press is a
/// shortcut for a key and nothing more: a foot button carries the key it names,
/// the form's `Enter` carries the one thing that key cannot say from every cell
/// (`Save`), and a row of the form carries the caret moving into it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Exactly the key the button names: [`Panel::press`] hands it to
    /// [`Panel::key`], so the press and the keystroke reach the same branch.
    Key(KeyCode),
    /// The form's `Enter lưu`: submit the profile whatever cell the caret is in,
    /// which is what the button promises. Nothing outside the form does this.
    Save,
    /// The form's `Ctrl+F tải /models`: ask the endpoint for the ids it lists,
    /// whatever cell the caret is in.
    ///
    /// The chord and the button are one request, and each half owns what the
    /// other cannot see. The surface is the only place a modifier exists, since
    /// [`KeyCode`] carries none, so it is the surface that knows `Ctrl+F` was
    /// pressed rather than `f` typed; the panel is the only place that knows
    /// which two cells name the endpoint. [`Panel::fetch`] is therefore the
    /// request itself, and this variant is the button that asks for it.
    Fetch,
    /// A row of the form: put the caret in that cell — and turn the ring, when
    /// the cell holds words rather than text.
    Focus(Field),
    /// A row of the fetched list, by index into the ids on screen: fill the form
    /// from it. A press is the whole gesture here — the reader is picking a
    /// value, not choosing a row to act on after — so one click is `Enter`.
    Pick(usize),
}

/// One place in the dock that answers a press: a button of the foot, or a row of
/// the form.
///
/// `row` counts from the dock's first row and `column` from its first column, so
/// the caller adds the origin of the box it painted and the pointer can be
/// resolved against it. [`hits`] builds them and [`lines_hovered`] reads the same
/// list, which is what keeps a target on the cells the frame drew.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Press {
    pub row: u16,
    pub column: u16,
    pub width: u16,
    pub act: Act,
}

/// The cells of the add form, in tab order.
///
/// Six rows' worth of values in five rows of frame: the last row holds the three
/// answers about size — the window (`in`), the cap on the answer (`out`) and the
/// effort — because a reader who is sizing a profile is deciding all three at
/// once, and three rows for them cost the list the height it needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Id,
    Model,
    BaseUrl,
    ApiKeyEnv,
    Context,
    Output,
    Thinking,
}

/// The rows the form draws, in the order `Tab` walks them.
///
/// [`Field::ALL`] is the tab ring and this is the page: every cell in a row is a
/// cell of the same line, so a press on one of the three cells of the last row
/// lands on that cell and not on its neighbour.
///
/// The order is the order a profile is filled in, not the order its values are
/// read back in: the endpoint comes first, because the ids the model cell offers
/// are the ones that endpoint lists, then the key that endpoint asks for, and the
/// model last. `Tab`, the arrows, the caret, the scroll and the press targets are
/// all read off this page and off [`Field::ALL`], so the two have to agree.
const ROWS: [&[Field]; 5] = [
    &[Field::Id],
    &[Field::BaseUrl],
    &[Field::ApiKeyEnv],
    &[Field::Model],
    &[Field::Context, Field::Output, Field::Thinking],
];

impl Field {
    /// Every field, in the order `Tab` walks them.
    const ALL: [Field; 7] = [
        Field::Id,
        Field::BaseUrl,
        Field::ApiKeyEnv,
        Field::Model,
        Field::Context,
        Field::Output,
        Field::Thinking,
    ];

    /// The name in the form's left column: the row's own name, which the three
    /// cells of the last row share — that row says `limits`, and each of its
    /// cells says which limit it is in front of its own value.
    ///
    /// Every one is short enough to sit in a fixed column, so the values line up
    /// under each other the way the other docks' tables do.
    pub fn label(self) -> &'static str {
        match self {
            Field::Id => "id",
            Field::Model => "model",
            Field::BaseUrl => "base url",
            Field::ApiKeyEnv => "api key",
            Field::Context | Field::Output | Field::Thinking => "limits",
        }
    }

    /// The word in front of the cell's value, for the cells that share a row:
    /// `in:`, `out:`, `thinking:`. The four rows that hold one cell each need
    /// none, because their left column already says what they are.
    fn cell_name(self) -> Option<&'static str> {
        match self {
            Field::Context => Some("in"),
            Field::Output => Some("out"),
            Field::Thinking => Some("thinking"),
            _ => None,
        }
    }

    /// Where it sits in [`Field::ALL`], for the tab ring.
    fn index(self) -> usize {
        match self {
            Field::Id => 0,
            Field::BaseUrl => 1,
            Field::ApiKeyEnv => 2,
            Field::Model => 3,
            Field::Context => 4,
            Field::Output => 5,
            Field::Thinking => 6,
        }
    }

    /// Which row of the frame it is drawn on, for the scrolling: three cells
    /// share the last one, so seven cells are five rows.
    fn row(self) -> usize {
        match self {
            Field::Id => 0,
            Field::BaseUrl => 1,
            Field::ApiKeyEnv => 2,
            Field::Model => 3,
            Field::Context | Field::Output | Field::Thinking => 4,
        }
    }
}

/// The form: six values in five rows, the cell the keys are going into, and the
/// reason the last `Enter` was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Form {
    pub id: String,
    pub model: String,
    pub base_url: String,
    pub api_key_env: String,
    /// A window as typed — `200000`, `128k`, `1m`, or blank for none. It stays
    /// text until `Enter`, so a half-typed window is not a half-applied one, and
    /// it stays text after it too: what a count means is the config crate's
    /// answer, and the panel never has the second opinion that would let the two
    /// disagree.
    pub context: String,
    /// The answer cap, typed the same way: `20k`, `8192`, or blank for "the
    /// endpoint decides".
    pub output: String,
    pub thinking: Thinking,
    pub field: Field,
    pub note: Option<String>,
    /// The id of the profile this form was filled from, or `None` for a form that
    /// adds one. It is both the flag that the save is a write over an existing
    /// table and the name that table is found by when the id cell has been
    /// edited into a rename.
    pub original: Option<String>,
}

impl Form {
    /// An empty form on its first field. Thinking starts at [`Thinking::Off`]: a
    /// new profile that reasons nothing away is the safe default, and adding
    /// thinking is one key away.
    fn empty() -> Form {
        Form {
            id: String::new(),
            model: String::new(),
            base_url: String::new(),
            api_key_env: String::new(),
            context: String::new(),
            output: String::new(),
            thinking: Thinking::Off,
            field: Field::Id,
            note: None,
            original: None,
        }
    }

    /// The form over `model`: every cell holding what the row holds, so an edit
    /// starts from the profile rather than from a blank the reader would have to
    /// retype. Both counts are written the way a reader would type them back
    /// (`128k`, `20k`), and a profile that states none leaves its cell empty,
    /// which is how the cell says "let the default decide".
    fn filled(model: &Model) -> Form {
        Form {
            id: model.id.clone(),
            model: model.model.clone(),
            base_url: model.base_url.clone(),
            api_key_env: model.api_key_env.clone(),
            context: model.context.map(token_label).unwrap_or_default(),
            output: model.output.map(token_label).unwrap_or_default(),
            thinking: model.thinking,
            field: Field::Id,
            note: None,
            original: Some(model.id.clone()),
        }
    }

    /// The text the keys go into, or `None` for [`Field::Thinking`], which holds
    /// a ring of words rather than a string.
    fn text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            Field::Id => Some(&mut self.id),
            Field::Model => Some(&mut self.model),
            Field::BaseUrl => Some(&mut self.base_url),
            Field::ApiKeyEnv => Some(&mut self.api_key_env),
            Field::Context => Some(&mut self.context),
            Field::Output => Some(&mut self.output),
            Field::Thinking => None,
        }
    }

    fn push(&mut self, ch: char) {
        if let Some(text) = self.text_mut() {
            text.push(ch);
        }
    }

    fn backspace(&mut self) {
        if let Some(text) = self.text_mut() {
            text.pop();
        }
    }

    fn next_field(&mut self) {
        self.field = Field::ALL[(self.field.index() + 1) % Field::ALL.len()];
    }

    fn prev_field(&mut self) {
        self.field = Field::ALL[(self.field.index() + Field::ALL.len() - 1) % Field::ALL.len()];
    }

    /// What the form's right column holds for `field`, before any of the drawing
    /// decides how to show it: the cell's own string, or the ring's word.
    ///
    /// The key cell is the one value this cannot answer for, because what a
    /// secret looks like on screen is [`key_cell`]'s business — but the string in
    /// it is the string the form submits, and nothing here or there changes it.
    fn value(&self, field: Field) -> String {
        match field {
            Field::Id => self.id.clone(),
            Field::Model => self.model.clone(),
            Field::BaseUrl => self.base_url.clone(),
            Field::ApiKeyEnv => self.api_key_env.clone(),
            Field::Context => self.context.clone(),
            Field::Output => self.output.clone(),
            // The blank `Off` label would read as an empty cell, so the form
            // spells it out; the list's `[high]` bracket keeps the blank out of
            // the rows instead.
            Field::Thinking => match self.thinking {
                Thinking::Off => "off".to_string(),
                other => other.label().to_string(),
            },
        }
    }

    /// The two cells that name an endpoint, when the form names enough of one to
    /// be worth asking: the base URL, and the key.
    ///
    /// A form with no base URL has nothing to ask. A form with no key is either a
    /// local server — which is what an empty key cell says, and what a profile
    /// whose `api_key_env` is empty looks like — or a form the reader has not
    /// finished, and those two cannot be told apart from an empty cell. So the
    /// second reading is only taken for a form that was filled from a profile
    /// which really holds an empty key: a new profile gets its list from `Ctrl+F`,
    /// which is one key and always right.
    fn endpoint(&self) -> Option<(String, String)> {
        let base_url = self.base_url.trim();
        if base_url.is_empty() {
            return None;
        }
        let api_key_env = self.api_key_env.trim();
        if api_key_env.is_empty() && self.original.is_none() {
            return None;
        }
        Some((base_url.to_string(), api_key_env.to_string()))
    }
}

/// Which surface the keys are going into.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Mode {
    List,
    /// The form, over a profile that does not exist yet.
    Add,
    /// The form, over a profile the config already holds: the same cells, filled
    /// in and submitted as a write over one table rather than a new one.
    Edit,
}

impl Mode {
    /// Whether the frame is the form rather than the list. The two form modes
    /// differ in what submitting writes and in the words of the second line, and
    /// in nothing else — every key, the height and the click targets are shared,
    /// which is what keeps an edit from behaving like a second panel.
    fn is_form(&self) -> bool {
        matches!(self, Mode::Add | Mode::Edit)
    }
}

/// The panel as the frame sees it: everything [`lines`] and [`rows_at`] need,
/// and nothing that can change under the borrow.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    pub filter: String,
    pub searching: bool,
    pub rows: Vec<Row>,
    pub selected: usize,
    pub mode: Mode,
    pub form: Form,
    pub note: Option<String>,
    pub inserting_context: bool,
    pub context_text: String,
    /// The base URLs the config already sends to, in config order and without
    /// repeats: what the form's base URL cell offers above what it accepts.
    pub base_urls: Vec<String>,
    /// The ids the endpoint listed, already narrowed by `filter`, and only while
    /// the picker is open: the list that stands over the form's body.
    pub fetched: Vec<(String, Option<u32>)>,
    /// Whether that list is open.
    pub picking: bool,
    /// Whether the ids stand under the form's cells instead: an answer nobody
    /// asked for, which is offered rather than imposed.
    pub suggesting: bool,
    /// Which of [`View::fetched`] the marker stands on.
    pub picked: usize,
    /// Whether a `/models` fetch is in flight, so the form can say it is waiting
    /// rather than look like a key that did nothing.
    pub loading: bool,
    /// The language the dock's own words are drawn in.
    pub lang: Lang,
}

/// The dock's state machine.
pub struct Panel {
    models: Vec<Model>,
    /// The id running right now, borrowed rather than copied into every row.
    current: String,
    filter: String,
    searching: bool,
    selected: usize,
    mode: Mode,
    form: Form,
    /// The one refusal the reader is looking at: a bad window, a bad id, a form
    /// the config would not take. Cleared by the next successful step.
    note: Option<String>,
    inserting_context: bool,
    context_text: String,
    /// The row a `d` was pressed on, while the second press is still the same
    /// gesture. Anything else — another key, another row, a fresh answer from the
    /// binary — spends it, because the confirmation is only ever about the row the
    /// note names.
    pending_delete: Option<String>,
    /// What the last `/models` fetch returned, and the answers the form makes of
    /// it: whether the list is open over the body, which row the marker is on,
    /// whether it stands under the cells instead, and whether another fetch is in
    /// flight.
    fetched: Vec<(String, Option<u32>)>,
    picking: bool,
    suggesting: bool,
    picked: usize,
    loading: bool,
    /// The endpoint the last request named, so the same two cells are not asked
    /// twice: a listing that came back unchanged is not a reason to ask again,
    /// and a form left open must not spend the session's requests on one endpoint.
    asked: Option<(String, String)>,
    /// When the debounce the reader's typing restarted runs out, on the clock the
    /// event loop is already keeping. `None` while there is nothing to ask.
    due: Option<Instant>,
    /// Whether the request in flight is one the form sent by itself, which is
    /// what decides whether its answer stands under the cells or over them.
    auto_wait: bool,
    /// The row the last click landed on, while it is still the same click.
    ///
    /// A click on a row selects it and a second click on the *same* row applies
    /// it, which is the two-step the sessions page makes. Keeping the row the
    /// last click named — rather than asking whether the row was already chosen —
    /// is what stops the first click on the row the panel opened with from
    /// applying it: a keyboard move clears this, so the pair has to be a pair.
    clicked: Option<usize>,
    /// The language the dock's own words are drawn in.
    lang: Lang,
}

impl Panel {
    /// A panel over `models`, with the row whose id is `current` chosen.
    ///
    /// A `current` that names no profile — a config edited while the binary
    /// looked the other way — leaves the first row chosen rather than none,
    /// because a list with no selection is a list `Enter` cannot act on.
    pub fn new(models: Vec<Model>, current: &str, lang: Lang) -> Panel {
        let mut panel = Panel {
            models,
            current: current.to_string(),
            filter: String::new(),
            searching: false,
            selected: 0,
            mode: Mode::List,
            form: Form::empty(),
            note: None,
            inserting_context: false,
            context_text: String::new(),
            pending_delete: None,
            fetched: Vec::new(),
            picking: false,
            suggesting: false,
            picked: 0,
            loading: false,
            asked: None,
            due: None,
            auto_wait: false,
            clicked: None,
            lang,
        };
        panel.selected = panel.rows().iter().position(|row| row.current).unwrap_or(0);
        panel
    }

    /// Draw this dock in `lang` from the next frame on: `/lang` changes the words
    /// of a dock that is already open, without closing it.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    /// Take the list the binary answered with.
    ///
    /// The chosen row is kept by id when it survives: the answer renumbers
    /// nothing, but a write that failed can drop the very profile the reader was
    /// looking at, and jumping to the top then would look like a second failure.
    /// An answer also clears the pending note and any half-typed window, which
    /// described the state the answer just replaced.
    pub fn set_models(&mut self, models: Vec<Model>, current: &str) {
        let chosen = self.rows().get(self.selected).map(|row| row.id.clone());
        self.models = models;
        self.current = current.to_string();
        let rows = self.rows();
        self.selected = chosen
            .and_then(|id| rows.iter().position(|row| row.id == id))
            .or_else(|| rows.iter().position(|row| row.current))
            .unwrap_or(0);
        self.note = None;
        self.inserting_context = false;
        self.context_text.clear();
        self.pending_delete = None;
        self.clicked = None;
    }

    /// The one line the panel says back to the caller that asked for something.
    ///
    /// The panel reads no config and writes none, so whether a save landed is
    /// the caller's news: it arrives here and is drawn on the note row, where
    /// the reader is already looking for the answer to what they just did.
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
        // The ids the endpoint listed, narrowed by the same word the reader is
        // typing: the picker's filter box while the list is open over the body,
        // or the model cell while the answer stands under it.
        let fetched = if self.picking || self.suggesting {
            self.pick_ids()
        } else {
            Vec::new()
        };
        let picked = if fetched.is_empty() {
            0
        } else {
            self.picked.min(fetched.len() - 1)
        };
        // An empty list says why it is empty. The form is not the list and does
        // not borrow its words: a half-filled form over an empty config still
        // shows the form, not "no model matched". The picker does borrow them —
        // it is a list, and one the reader narrowed into nothing is exactly the
        // case the line is for.
        let empty = (self.mode == Mode::List && rows.is_empty()
            || self.picking && fetched.is_empty())
        .then(|| no_match(self.lang).to_string());
        let note = self.note.clone().or(empty);
        let mut form = self.form.clone();
        form.note = note.clone();
        View {
            filter: self.filter.clone(),
            searching: self.searching,
            rows,
            selected,
            mode: self.mode.clone(),
            form,
            note,
            inserting_context: self.inserting_context,
            context_text: self.context_text.clone(),
            base_urls: self.base_urls(),
            fetched,
            picking: self.picking,
            suggesting: self.suggesting,
            picked,
            loading: self.loading,
            lang: self.lang,
        }
    }

    /// One key while the dock is open.
    ///
    /// Returns an [`Action`] once the reader has finished deciding something:
    /// the two modes, the search line and the context prompt each take their own
    /// keys, and a key that only moves the panel returns `None`.
    pub fn key(&mut self, code: KeyCode) -> Option<Action> {
        // A key breaks the pair a click was waiting for: two clicks are two
        // clicks, and a move in between is the reader changing their mind.
        self.clicked = None;
        // So does a key that is not the second `d`: the confirmation is about one
        // row and one gesture, and anything else the reader does means the row is
        // not what they meant. The line that asked goes with it — a note naming a
        // row the keys have left is a note about nothing.
        if code != KeyCode::Char('d') && self.pending_delete.take().is_some() {
            self.note = None;
        }
        // A half-typed window takes every key it is given: it sits on top of
        // whichever mode opened it, and `c` is reachable from both.
        if self.inserting_context {
            return self.key_context(code);
        }
        match self.mode {
            Mode::Add | Mode::Edit => self.key_form(code),
            Mode::List if self.searching => self.key_search(code),
            Mode::List => self.key_list(code),
        }
    }

    /// A press on one of the places [`hits`] names, carried out as the key it
    /// stands for.
    ///
    /// A press breaks the pair a click was waiting for, for the same reason a key
    /// does: two gestures in a row are two gestures, and the answer the first one
    /// asked for may not have landed yet.
    pub fn press(&mut self, act: Act) -> Option<Action> {
        self.pending_delete = None;
        match act {
            Act::Key(code) => self.key(code),
            Act::Save if self.mode.is_form() => {
                self.clicked = None;
                self.submit_form()
            }
            Act::Save => None,
            Act::Fetch if self.mode.is_form() => {
                self.clicked = None;
                self.fetch()
            }
            Act::Focus(field) if self.mode.is_form() => {
                self.clicked = None;
                self.form.field = field;
                self.note = None;
                // The thinking cell holds a ring of words rather than a string,
                // so reaching for it is already a turn of that ring: one press
                // per step, off → low → medium → high.
                if field == Field::Thinking {
                    self.form.thinking = self.form.thinking.next();
                }
                None
            }
            // A press on one of the fetched ids is the whole gesture: the reader
            // pointed at the model they want, which is what `Enter` says too.
            // The ids the form asked for itself answer the same way, whether they
            // are open over the body or standing under the cells.
            Act::Pick(at) if self.picking || self.suggesting => {
                self.clicked = None;
                self.picked = at;
                self.take_pick();
                None
            }
            Act::Focus(_) | Act::Pick(_) | Act::Fetch => None,
        }
    }

    /// A click on screen row `y`, with the frame's own target list.
    ///
    /// `rows_at` is the list [`rows_at`] built for the frame on screen, so the
    /// panel answers about exactly the row the pointer landed on and nothing
    /// else: a click on the title, the note or the foot is not a click on a
    /// model. One click chooses, the second click on the same row applies it —
    /// the same bargain the sessions page makes — and the add line is the way
    /// into the form.
    pub fn click(&mut self, y: u16, rows_at: &[(u16, Hit)]) -> Option<Click> {
        let hit = rows_at
            .iter()
            .find(|(row, _)| *row == y)
            .map(|(_, hit)| *hit)?;
        let index = match hit {
            Hit::Add => {
                // The add line is not a model, so it ends any pair the pointer
                // had going: coming back from the form is a fresh start.
                self.clicked = None;
                self.pending_delete = None;
                return Some(Click::Add);
            }
            Hit::Row(index) => index,
        };
        // A pointer on a row spends a `d` the keyboard was waiting to confirm:
        // the confirmation names one row, and the pointer is naming another.
        self.pending_delete = None;
        if index >= self.rows().len() {
            self.clicked = None;
            return None;
        }
        let again = self.clicked == Some(index);
        self.selected = index;
        self.clicked = Some(index);
        if !again {
            return Some(Click::Select(index));
        }
        let row = self.chosen()?;
        Some(Click::Apply {
            id: row.id,
            thinking: row.thinking,
        })
    }

    /// The base URLs the config already holds, in config order and without
    /// repeats: the quick picks of the form's base URL cell.
    ///
    /// A profile that names no endpoint contributes nothing rather than an empty
    /// suggestion, because an empty cell is the one the picker starts from.
    fn base_urls(&self) -> Vec<String> {
        let mut urls: Vec<String> = Vec::new();
        for model in &self.models {
            let url = model.base_url.trim();
            if url.is_empty() || urls.iter().any(|seen| seen == url) {
                continue;
            }
            urls.push(url.to_string());
        }
        urls
    }

    /// Walk the base URLs the config holds, from the one in the cell to the next.
    ///
    /// The cell is a text field first: a URL typed by hand that matches none of
    /// them simply starts the walk at the first (or the last, going back).
    fn cycle_base_url(&mut self, forward: bool) {
        let urls = self.base_urls();
        if urls.is_empty() {
            return;
        }
        let at = urls
            .iter()
            .position(|url| *url == self.form.base_url.trim());
        let next = match (at, forward) {
            (Some(at), true) => (at + 1) % urls.len(),
            (Some(at), false) => (at + urls.len() - 1) % urls.len(),
            (None, true) => 0,
            (None, false) => urls.len() - 1,
        };
        self.form.base_url = urls[next].clone();
        self.note = None;
    }

    /// The list as filtered, in config order.
    fn rows(&self) -> Vec<Row> {
        let needle = self.filter.trim().to_lowercase();
        self.models
            .iter()
            .filter(|model| {
                needle.is_empty()
                    || model.id.to_lowercase().contains(&needle)
                    || model.model.to_lowercase().contains(&needle)
            })
            .map(|model| Row {
                id: model.id.clone(),
                model: model.model.clone(),
                context: model.context,
                output: model.output,
                thinking: model.thinking,
                current: model.id == self.current,
            })
            .collect()
    }

    /// The ids the endpoint listed, narrowed by what the reader is spelling.
    ///
    /// Which word that is depends on where the answer is: the picker's own filter
    /// box while it is open over the body — the box a reader who narrowed the
    /// profiles to `sonnet` already knows — and the model cell while the ids stand
    /// under the cells, because there the cell is what the reader is writing and
    /// the list is what it could become.
    fn pick_ids(&self) -> Vec<(String, Option<u32>)> {
        let needle = match self.picking {
            true => self.filter.trim().to_lowercase(),
            false => self.form.model.trim().to_lowercase(),
        };
        self.fetched
            .iter()
            .filter(|(id, _)| needle.is_empty() || id.to_lowercase().contains(&needle))
            .cloned()
            .collect()
    }

    /// The fetched row the marker stands on, cloned so the form can be written
    /// from it.
    fn picked_id(&self) -> Option<(String, Option<u32>)> {
        self.pick_ids().get(self.picked).cloned()
    }

    /// Keep the marker inside the ids the filter left behind.
    fn clamp_pick(&mut self) {
        let len = self.pick_ids().len();
        self.picked = if len == 0 {
            0
        } else {
            self.picked.min(len - 1)
        };
    }

    /// ↑/↓ and a press on the picker's rows: one id, stopping at both ends.
    fn step_pick(&mut self, down: bool) {
        let len = self.pick_ids().len();
        if len == 0 {
            self.picked = 0;
            return;
        }
        self.picked = if down {
            (self.picked + 1).min(len - 1)
        } else {
            self.picked.saturating_sub(1)
        };
    }

    /// Close the fetched list and leave the form standing: the reader was picking
    /// a value for a cell, not leaving the dock.
    ///
    /// The endpoint the list came from is remembered across this, so closing a
    /// list — or choosing from one — is not a reason to ask the same endpoint
    /// again.
    fn close_pick(&mut self) {
        self.picking = false;
        self.suggesting = false;
        self.fetched.clear();
        self.picked = 0;
        self.filter.clear();
    }

    /// `Enter` on a fetched id: the model cell holds it, and the window cell holds
    /// the window the endpoint stated — as the text [`token_label`] reads back, so
    /// the save that follows is the same save as one typed by hand.
    ///
    /// The window is written only into a cell the reader has left empty. A window
    /// they typed is theirs: a listing is an offer about the model, not a licence
    /// to overwrite a decision about the run, and the picker fills a blank cell
    /// the way it always did.
    fn take_pick(&mut self) {
        let Some((id, window)) = self.picked_id() else {
            return;
        };
        self.form.model = id;
        if let Some(window) = window.filter(|_| self.form.context.trim().is_empty()) {
            self.form.context = token_label(u64::from(window));
        }
        self.close_pick();
        self.note = None;
    }

    /// The picker's own keys: the same filter box, the same two arrows, and the
    /// one `Esc` that goes back to the form instead of out of it.
    fn key_pick(&mut self, code: KeyCode) -> Option<Action> {
        match code {
            KeyCode::Esc => {
                self.close_pick();
                None
            }
            KeyCode::Enter => {
                self.take_pick();
                None
            }
            KeyCode::Up => {
                self.step_pick(false);
                None
            }
            KeyCode::Down => {
                self.step_pick(true);
                None
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.clamp_pick();
                None
            }
            // Every letter is a letter here: the ids are words, and `j` is one in
            // "jetbrains" rather than a row down.
            KeyCode::Char(ch) if !ch.is_control() => {
                self.filter.push(ch);
                self.clamp_pick();
                None
            }
            _ => None,
        }
    }

    /// The chosen row, cloned so the caller can change the list under it.
    fn chosen(&self) -> Option<Row> {
        self.rows().get(self.selected).cloned()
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

    /// `Enter` and `s`: run the chosen profile, writing it or not.
    fn apply(&mut self, save: bool) -> Option<Action> {
        let row = self.chosen()?;
        Some(Action::Apply {
            id: row.id,
            thinking: row.thinking,
            save,
        })
    }

    /// `t`: one turn of the ring, remembered in the list so the `[high]` the
    /// reader asked for is on screen before the caller has written anything.
    fn rotate_thinking(&mut self) -> Option<Action> {
        let row = self.chosen()?;
        let thinking = row.thinking.next();
        if let Some(model) = self.models.iter_mut().find(|model| model.id == row.id) {
            model.thinking = thinking;
        }
        Some(Action::SetThinking {
            id: row.id,
            thinking,
        })
    }

    /// `c`: an empty prompt, not the current window typed out. Emptying it and
    /// pressing `Enter` is how the override is dropped, and a pre-filled number
    /// would make that a backspace per digit.
    fn begin_context(&mut self) {
        if self.chosen().is_none() {
            return;
        }
        self.inserting_context = true;
        self.context_text.clear();
        self.note = None;
    }

    /// The context prompt's own keys.
    fn key_context(&mut self, code: KeyCode) -> Option<Action> {
        match code {
            KeyCode::Esc => {
                self.inserting_context = false;
                self.context_text.clear();
                None
            }
            KeyCode::Enter => self.commit_context(),
            KeyCode::Backspace => {
                self.context_text.pop();
                self.note = None;
                None
            }
            // Anything printable goes in, not only digits: a typo has to be
            // typable to be refused with a message that can name it, and the
            // refusal comes from the one parser that knows what a count is.
            KeyCode::Char(ch) if !ch.is_control() && self.context_text.chars().count() < 12 => {
                self.context_text.push(ch);
                self.note = None;
                None
            }
            _ => None,
        }
    }

    /// `Enter` in the context prompt: the window the reader typed, written down by
    /// whoever owns that file.
    ///
    /// The text travels as it was typed — blank is the one that drops the override
    /// — because what a count means is the config crate's answer and not this
    /// crate's. A count that cannot be read comes back as the note, which is the
    /// same line the panel uses for every other refusal the binary makes.
    fn commit_context(&mut self) -> Option<Action> {
        let row = self.chosen()?;
        let window = self.context_text.trim().to_string();
        self.inserting_context = false;
        self.context_text.clear();
        self.note = None;
        Some(Action::SetContext { id: row.id, window })
    }

    /// Open the add form: `a`, and the click on [`ADD_ROW`], are the same door.
    ///
    /// A fresh form names no endpoint, so there is nothing to ask yet: the
    /// debounce is cleared and the reader types a base URL and a key into a dock
    /// that is not waiting on anything.
    pub fn open_form(&mut self) {
        self.mode = Mode::Add;
        self.form = Form::empty();
        self.note = None;
        self.close_pick();
        self.loading = false;
        self.due = None;
    }

    /// Open the form over the chosen row: `e`, and the `e sửa` button, are the
    /// same door.
    ///
    /// Every cell is filled from the profile the row stands for — the row is a
    /// reading with two of the counts on it, so the row is the index and the list
    /// is the answer. A list with no rows has nothing to edit and leaves the dock
    /// where it was.
    pub fn open_edit(&mut self) {
        let Some(row) = self.chosen() else {
            return;
        };
        let Some(model) = self.models.iter().find(|model| model.id == row.id).cloned() else {
            return;
        };
        self.mode = Mode::Edit;
        self.form = Form::filled(&model);
        self.note = None;
        self.close_pick();
        self.loading = false;
        // The profile the form was filled from usually names both halves of an
        // endpoint already, so the list of what it offers is one debounce away:
        // opening a form is not typing, and the wait starts from the moment the
        // cells are filled rather than from a keypress that may never come.
        self.touch(Instant::now());
    }

    /// `d`: the first press asks, the second one deletes.
    ///
    /// The note names the row, so the two presses cannot be about two rows: any
    /// other key, a move, a click or a fresh answer from the binary spends the
    /// confirmation. A profile that is the only one the config holds is refused
    /// outright — a run with no model left has nothing to fall back on, and a note
    /// that says so is worth more than a delete that takes it away.
    fn begin_delete(&mut self) -> Option<Action> {
        let row = self.chosen()?;
        if self.models.len() <= 1 {
            let why = if row.current {
                lang::model::ONLY_RUNNING.of(self.lang)
            } else {
                lang::model::ONLY_IN_CONFIG.of(self.lang)
            };
            self.note = Some(
                lang::model::CANNOT_DELETE
                    .of(self.lang)
                    .replacen("{}", &row.id, 1)
                    .replacen("{}", why, 1),
            );
            self.pending_delete = None;
            return None;
        }
        if self.pending_delete.as_deref() == Some(row.id.as_str()) {
            self.pending_delete = None;
            self.note = None;
            return Some(Action::Delete { id: row.id });
        }
        self.pending_delete = Some(row.id.clone());
        self.note = Some(
            lang::model::CONFIRM_DELETE
                .of(self.lang)
                .replace("{}", &row.id),
        );
        None
    }

    /// `Ctrl+F` in the form: the endpoint's own list, asked for by the caller.
    ///
    /// This is a function rather than a branch of [`Panel::key`] because the
    /// chord cannot be a key here: a [`KeyCode`] holds no modifiers, so `Ctrl+F`
    /// and a typed `f` arrive identical, and the fetcher must not be reachable by
    /// the letter — every cell of the form is a text field, and a model id like
    /// `flash` needs its `f`. The surface sees the modifier that this crate
    /// cannot and asks for the request here; what the panel knows, and the
    /// surface does not, is which two cells name the endpoint and what has to be
    /// cleared before the answer arrives. Those two trimmed cells travel with the
    /// request — the panel resolves neither an environment variable nor a URL —
    /// and the note goes, because the last refusal described the form this
    /// request is about to change.
    pub fn fetch(&mut self) -> Option<Action> {
        // Asking by hand spends whatever wait the typing had started: this
        // request says the same thing, sooner.
        self.due = None;
        let pair = (
            self.form.base_url.trim().to_string(),
            self.form.api_key_env.trim().to_string(),
        );
        self.asked = Some(pair.clone());
        self.auto_wait = false;
        Some(self.begin_fetch(pair))
    }

    /// Ask for the ids the endpoint lists, if the form names one and has not
    /// asked it already — the form's own half of [`Action::FetchModels`].
    ///
    /// The loop calls this every turn of its clock, which is why it takes that
    /// clock rather than reading one: a test can walk a debounce without waiting
    /// for it, and the answer to "is it time" is never a sleep inside a keypress.
    ///
    /// Three things hold a request back, and each is a different question. Nothing
    /// is asked while the form names no endpoint — half a URL is not an endpoint,
    /// and a new profile's empty key cell cannot be told apart from a keyless
    /// server. Nothing is asked while a request is in flight, because the answer
    /// to that one is the answer this one would ask for. And nothing is asked
    /// twice about the same two cells: an endpoint that has answered is an
    /// endpoint with nothing new to say, so a form left open costs one request
    /// rather than one per tick.
    pub fn tick(&mut self, now: Instant) -> Option<Action> {
        let due = self.due?;
        if now < due {
            return None;
        }
        self.due = None;
        if self.loading {
            self.due = Some(now + FETCH_DELAY);
            return None;
        }
        let pair = self.form.endpoint()?;
        if self.asked.as_ref() == Some(&pair) {
            return None;
        }
        self.asked = Some(pair.clone());
        self.auto_wait = true;
        Some(self.begin_fetch(pair))
    }

    /// Restart the wait the reader's typing keeps restarting.
    ///
    /// Called on every edit of the two cells that name an endpoint, and once when
    /// a form is opened over a profile that already names one. Two cells that have
    /// not moved — and been asked about — leave no wait behind: the debounce is
    /// over the *cells*, not over the keystrokes, so typing a model id does not
    /// ask the endpoint for its list a second time.
    fn touch(&mut self, now: Instant) {
        self.due = match self.form.endpoint() {
            Some(pair) if self.asked.as_ref() != Some(&pair) => Some(now + FETCH_DELAY),
            _ => None,
        };
    }

    /// The request itself: what leaves the dock, and what the form says while it
    /// is in flight.
    ///
    /// The list and the note both go: they described the endpoint this request is
    /// asking again, and leaving them up would show one endpoint's answer under
    /// another endpoint's cells.
    fn begin_fetch(&mut self, pair: (String, String)) -> Action {
        self.loading = true;
        self.picking = false;
        self.suggesting = false;
        self.fetched.clear();
        self.picked = 0;
        self.note = None;
        Action::FetchModels {
            base_url: pair.0,
            api_key_env: pair.1,
        }
    }

    /// The ids the endpoint listed, as the dock shows them.
    ///
    /// Which shape they take is the reader's to have chosen: an answer to `Ctrl+F`
    /// is a list they asked for, so it stands over the body and takes the keys; an
    /// answer the form asked for itself is a suggestion, so it stands under the
    /// cells and takes nothing, and the reader's next letter lands in the cell they
    /// were writing in. A fetch that failed leaves every cell exactly as it was —
    /// the reader's typing is not the thing that went wrong — and says why in the
    /// one line the form has for it.
    pub fn set_fetched(&mut self, ids: Vec<(String, Option<u32>)>, note: Option<String>) {
        self.loading = false;
        let auto = std::mem::take(&mut self.auto_wait);
        if !self.mode.is_form() {
            return;
        }
        let filled = !ids.is_empty();
        self.filter.clear();
        self.picked = 0;
        self.fetched = ids;
        self.picking = filled && !auto;
        self.suggesting = filled && auto;
        self.note = note;
    }

    /// The form's own keys.
    fn key_form(&mut self, code: KeyCode) -> Option<Action> {
        // The ids the endpoint listed stand over the form while they are open, so
        // they take the keys first: the same filter box, the same two arrows, and
        // the one `Esc` that closes the list rather than the form.
        if self.picking {
            return self.key_pick(code);
        }
        match code {
            KeyCode::Esc => {
                self.mode = Mode::List;
                self.form = Form::empty();
                self.note = None;
                self.close_pick();
                self.loading = false;
                // Leaving takes the wait with it: the cells are gone, and a
                // deadline read against an empty form would ask for an endpoint
                // nobody named.
                self.due = None;
                None
            }
            // crossterm reports Shift+Tab as its own code, so the ring walks both
            // ways from one signature.
            KeyCode::Tab => {
                self.form.next_field();
                None
            }
            KeyCode::BackTab => {
                self.form.prev_field();
                None
            }
            // The answer the form asked for itself stands under the cells, and the
            // arrows walk it while the caret is in the one cell an id lands in.
            // Nowhere else: the other cells are text fields whose reader is
            // mid-word, and a list that took their arrow would be a list that took
            // their typing.
            KeyCode::Up if self.suggesting && self.form.field == Field::Model => {
                self.step_pick(false);
                None
            }
            KeyCode::Down if self.suggesting && self.form.field == Field::Model => {
                self.step_pick(true);
                None
            }
            // `Enter` in that cell takes the id the marker stands on. A list the
            // model cell has narrowed to nothing leaves `Enter` what it always was
            // there: the next cell.
            KeyCode::Enter
                if self.suggesting
                    && self.form.field == Field::Model
                    && self.picked_id().is_some() =>
            {
                self.take_pick();
                None
            }
            // The foot promises the arrows too, so they walk the same ring as
            // `Tab`: a reader who reached for ↓ instead of Tab is not wrong. The
            // one cell where they mean something else is the base URL, which is
            // the only field with a set of answers already written down.
            KeyCode::Down if self.form.field == Field::BaseUrl => {
                self.cycle_base_url(true);
                None
            }
            KeyCode::Up if self.form.field == Field::BaseUrl => {
                self.cycle_base_url(false);
                None
            }
            KeyCode::Down => {
                self.form.next_field();
                None
            }
            KeyCode::Up => {
                self.form.prev_field();
                None
            }
            KeyCode::Backspace => {
                self.form.backspace();
                self.note = None;
                self.after_edit();
                None
            }
            // `Enter` on the last field submits; anywhere else it moves on, which
            // is what a reader pressing it early meant by it. Ctrl+Enter cannot
            // reach this function — see the module note.
            KeyCode::Enter => {
                if self.form.field == Field::Thinking {
                    self.submit_form()
                } else {
                    self.form.next_field();
                    None
                }
            }
            KeyCode::Char(' ') | KeyCode::Char('t') if self.form.field == Field::Thinking => {
                self.form.thinking = self.form.thinking.next();
                self.note = None;
                None
            }
            KeyCode::Char(ch) if !ch.is_control() => {
                self.form.push(ch);
                self.note = None;
                self.after_edit();
                None
            }
            _ => None,
        }
    }

    /// What every edit of a cell is followed by: the wait the endpoint's list is
    /// behind starts again, so it is the *last* keystroke of a URL that asks.
    ///
    /// The call sits beside the arms that changed the text rather than at the top
    /// of the handler, because a deadline is about what the two cells hold now: a
    /// key that typed nothing — `Tab`, an arrow, `Enter` — leaves the wait it
    /// found, and a run of keystrokes leaves one wait, the last of them.
    fn after_edit(&mut self) {
        if matches!(self.form.field, Field::BaseUrl | Field::ApiKeyEnv) {
            self.touch(Instant::now());
        }
    }

    /// `Enter` on the last field: the profile, or the reason it is not one.
    ///
    /// The checks are the ones the config file would enforce anyway — a key has
    /// to be spellable as `[providers.<id>]` and the id has to be free — and they
    /// are done here so the form keeps what was typed instead of losing it to a
    /// write that was never going to land. An edit is the same checks with the
    /// row's own name taken out of them: keeping the id is not a collision, and a
    /// new id has to be free exactly as a new profile's would. The two token cells
    /// are not checked here at all — what a count is, is the config crate's answer,
    /// and the note that refuses one comes back from the crate that read it.
    fn submit_form(&mut self) -> Option<Action> {
        let id = self.form.id.trim().to_string();
        let model = self.form.model.trim().to_string();
        let original = self.form.original.clone();
        if id.is_empty() {
            self.note = Some(lang::model::ID_EMPTY.of(self.lang).to_string());
            return None;
        }
        if model.is_empty() {
            self.note = Some(lang::model::MODEL_EMPTY.of(self.lang).to_string());
            return None;
        }
        if !id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            self.note = Some(
                lang::model::ID_SHAPE
                    .of(self.lang)
                    .replace("{id:?}", &format!("{id:?}")),
            );
            return None;
        }
        if self
            .models
            .iter()
            .any(|existing| existing.id == id && original.as_deref() != Some(existing.id.as_str()))
        {
            self.note = Some(
                lang::model::ID_TAKEN
                    .of(self.lang)
                    .replace("{id:?}", &format!("{id:?}")),
            );
            return None;
        }
        // The two token cells are handed over as the reader typed them. What
        // `300k` means is the config crate's parser's answer — one parser, so the
        // number on screen and the number written into the file cannot disagree —
        // and a count it refuses comes back as the note, from the one place that
        // knows what a count is.
        let context = self.form.context.trim().to_string();
        let output = self.form.output.trim().to_string();
        let base_url = self.form.base_url.trim().to_string();
        let api_key_env = self.form.api_key_env.trim().to_string();
        let thinking = self.form.thinking;
        self.mode = Mode::List;
        self.form = Form::empty();
        self.close_pick();
        self.loading = false;
        self.due = None;
        self.auto_wait = false;
        self.note = None;
        if let Some(original) = original {
            // A write over the row the form was filled from: the row it lands on
            // is the same row, moved when the id was edited into a rename. The
            // answer replaces the list anyway, which is what undoes this if the
            // write failed.
            if let Some(existing) = self
                .models
                .iter_mut()
                .find(|existing| existing.id == original)
            {
                existing.id = id.clone();
                existing.model = model.clone();
                existing.base_url = base_url.clone();
                existing.api_key_env = api_key_env.clone();
                existing.thinking = thinking;
            }
            if self.current == original {
                self.current = id.clone();
            }
            self.selected = self
                .rows()
                .iter()
                .position(|row| row.id == id)
                .unwrap_or(self.selected);
            return Some(Action::Update {
                id,
                original,
                model,
                base_url,
                api_key_env,
                context,
                output,
                thinking,
            });
        }
        let action = Action::Add {
            id: id.clone(),
            model: model.clone(),
            base_url: base_url.clone(),
            api_key_env: api_key_env.clone(),
            context,
            output,
            thinking,
        };
        // Optimistic: the row appears before the caller answers, so the reader
        // sees what they added. The answer replaces the list anyway, which is
        // what removes it again if the write failed. The endpoint comes along so
        // the next profile can pick it instead of typing it again.
        //
        // The two counts are the one thing this row cannot say: they are words
        // (`300k`) until the parser that owns them has read them, and a row that
        // guessed would be a second answer to a question the binary is about to
        // answer. The list that follows carries the numbers.
        self.models.push(Model {
            id,
            model,
            base_url,
            api_key_env,
            context: None,
            output: None,
            thinking,
        });
        let selected = self.rows().len().saturating_sub(1);
        self.selected = selected;
        Some(action)
    }

    /// The list's own keys.
    fn key_list(&mut self, code: KeyCode) -> Option<Action> {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => Some(Action::Close),
            KeyCode::Up | KeyCode::Char('k') => {
                self.step(false);
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.step(true);
                None
            }
            KeyCode::Enter => self.apply(true),
            KeyCode::Char('s') => self.apply(false),
            KeyCode::Char('t') => self.rotate_thinking(),
            KeyCode::Char('c') => {
                self.begin_context();
                None
            }
            KeyCode::Char('a') => {
                self.open_form();
                None
            }
            KeyCode::Char('e') => {
                self.open_edit();
                None
            }
            KeyCode::Char('d') => self.begin_delete(),
            KeyCode::Char('/') => {
                self.searching = true;
                None
            }
            _ => None,
        }
    }

    /// The search line's own keys.
    fn key_search(&mut self, code: KeyCode) -> Option<Action> {
        match code {
            // The first `Esc` leaves the filter standing and the second closes
            // the dock: a reader who searched by mistake keeps their `Enter`.
            KeyCode::Esc => {
                self.searching = false;
                None
            }
            KeyCode::Enter => self.apply(true),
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
            // While the search line is open every letter is a letter: `j` is a
            // character in "jetbrains", not a row down.
            KeyCode::Char(ch) if !ch.is_control() => {
                self.filter.push(ch);
                self.clamp();
                None
            }
            _ => None,
        }
    }
}

/// How a token count is written back into a row or a cell: `128k`, `1m`, or the
/// plain number when it is neither.
///
/// A label, not a parser: it is what the picker writes into the window cell when
/// the endpoint states one, and what an edit starts from. Both counts use it,
/// because both are typed in the same shapes and should read back the same way.
fn token_label(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}m", tokens / 1_000_000)
    } else if tokens >= 1_000 && tokens.is_multiple_of(1_000) {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

/// What the key cell holds, as the frame reads it: the name of a variable, a key
/// somebody pasted where the name belongs, or nothing at all.
///
/// The last is a statement and not a gap: an endpoint that needs no key — a local
/// server — is described by a cell that names no variable and holds no key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyShape {
    /// The cell is empty: the endpoint needs no key.
    Empty,
    /// A name an environment variable could have.
    Env,
    /// One token of printable characters, which is what a key looks like.
    Inline,
}

/// Whether `text` reads as the name of an environment variable: letters, digits
/// and underscores, not starting with a digit.
///
/// This is the *drawing's* copy of a rule the loader enforces, and it exists for
/// one reason: the crate that owns the rule is a layer above this one and is not
/// a dependency here. Nothing is decided by it — the key cell submits the string
/// it holds, and the loader is what puts it in `api_key_env` or in `api_key` — so
/// a disagreement between the two could only ever mis-colour one cell.
fn looks_like_env_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|ch: char| ch.is_ascii_digit())
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// The shortest thing the cell will call a key rather than a half-typed name: a
/// key is one long token, and eight printable characters cannot be a variable's
/// name that has not started yet.
const MIN_KEY_SHAPE: usize = 8;

/// The key cell as the frame draws it, and which of the three shapes it holds.
///
/// A variable's name is printed as itself — it is not a secret, and the reader is
/// editing it — while a key pasted into the same cell is starred out, so a secret
/// is not on screen every time the form is. The stars are one per character, so
/// the caret lands where it would have landed in the value behind them: that is
/// the whole of the trick, and the value itself is never touched.
pub fn key_cell(text: &str) -> (String, KeyShape) {
    let value = text.trim();
    if value.is_empty() {
        return (String::new(), KeyShape::Empty);
    }
    if looks_like_env_name(value) {
        return (value.to_string(), KeyShape::Env);
    }
    let pasted =
        value.chars().count() >= MIN_KEY_SHAPE && value.chars().all(|ch| ch.is_ascii_graphic());
    match pasted {
        true => ("*".repeat(value.chars().count()), KeyShape::Inline),
        // Half-typed, or something that is neither shape: shown as it is, because
        // hiding what cannot be read would hide the typo the reader has to see.
        false => (value.to_string(), KeyShape::Env),
    }
}

/// How the rows of the dock divide.
///
/// [`lines`] draws from it and [`rows_at`] reads it, so the two cannot disagree
/// about which frame row is which model. `head` is the title and the second line,
/// `gap` the blank line that separates them from the list, `body` the rows of the
/// list (or of the form), `note` the refusal line, `key_gap` the blank line above
/// the foot, and `keys` how many key lines survived the height — two in the list,
/// at most one for the form's single foot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Plan {
    head: usize,
    gap: bool,
    body: usize,
    note: bool,
    key_gap: bool,
    keys: usize,
}

/// Whether the note is drawn above the body rather than below it.
///
/// It is, for the one list that has no rows: the line that says why the list is
/// empty belongs above the line that offers a way out of that, not under it. Both
/// [`lines`] and [`rows_at`] ask this, which is what keeps a click target on the
/// row the frame drew.
fn note_first(view: &View, plan: Plan) -> bool {
    plan.note && view.mode == Mode::List && view.rows.is_empty()
}

/// The first frame row of the body: the head, the blank line under it, and the
/// note when the note went above the list instead of under it.
fn body_top(view: &View, plan: Plan) -> usize {
    plan.head + usize::from(plan.gap) + usize::from(note_first(view, plan))
}

/// The split for a dock `height` rows tall.
///
/// The title always survives, then the key lines, then the note, then the list:
/// the two blank lines are decoration and are the first thing a short dock gives
/// up, because a blank row only earns its height when there are rows to separate.
/// The list is what the reader opened, so a dock between five and eight rows tall
/// spends one row on keys and the rest on the list rather than the other way
/// round. The form says everything its foot has to say in one line, so it never
/// spends a second row on keys — that row belongs to a field.
fn plan(height: usize, has_note: bool, form: bool) -> Plan {
    let mut plan = Plan {
        head: height.min(2),
        gap: false,
        body: 0,
        note: false,
        key_gap: false,
        keys: 0,
    };
    if height == 0 {
        return plan;
    }
    let rest = height - plan.head;
    plan.keys = if form {
        usize::from(rest >= 3)
    } else if rest >= 5 {
        2
    } else if rest >= 3 {
        1
    } else {
        0
    };
    let mut spare = rest - plan.keys;
    // A note costs a row, and it is worth one only when the list keeps a row of
    // its own beside it: a refusal that hides the thing it is about is worse than
    // no refusal.
    plan.note = has_note && spare >= 2;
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

/// How many model rows the body holds, and whether [`ADD_ROW`] takes one of them.
///
/// The add line keeps the last row of the body, so it stays where the reader
/// last looked for it however far the list has scrolled — but it never takes the
/// only row: a body one row tall is a list with a row in it, not a menu with a
/// way out and nothing to leave.
fn list_room(body: usize) -> (usize, bool) {
    if body >= 2 {
        (body - 1, true)
    } else {
        (body, false)
    }
}

/// The first row of the list on screen, given how many rows fit.
///
/// The chosen row is kept on screen and the list scrolls as little as it can,
/// which is what a reader watches for: rows move one at a time under a marker
/// that stays in place, rather than the page jumping a screen at a time.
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

/// The first row of the form on screen: a short dock follows the row the keys are
/// going into instead of cutting the form off above it.
///
/// Rows and not cells: three of the seven cells share one row, so a page that
/// counted cells would scroll a dock that already shows the whole form.
fn first_row(field: Field, room: usize) -> usize {
    if room == 0 {
        return 0;
    }
    field
        .row()
        .saturating_sub(room - 1)
        .min(ROWS.len().saturating_sub(room))
}

/// The first row of the fetched list on screen, by the same rule as the model
/// list: the picked id stays visible and the list scrolls as little as it can.
fn first_pick(view: &View, room: usize) -> usize {
    if room == 0 {
        return 0;
    }
    let len = view.fetched.len();
    if len <= room {
        return 0;
    }
    let picked = view.picked.min(len - 1);
    picked.saturating_sub(room - 1).min(len - room)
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
/// The mark matters: a row that stops mid-model against the edge of the dock
/// reads as a rendering bug, while an ellipsis reads as a narrow terminal.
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

/// The dock's one column of gutter, and the fill that carries a row out to the
/// right edge of the frame.
///
/// A row is drawn as `│ › opus  claude-opus-4  ctx 200k  [high] │` with the
/// gutter as the single space after the frame, and every row of the panel is
/// filled out to `width` so the chosen row's background is a band across the dock
/// instead of a highlight behind its own letters. `band` is that background, and
/// it is applied to the gutter and to the fill as well as to the words — a band
/// with a gap in it is a band nobody believes.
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

/// The title row, as the dock states itself: once, at the top, in the accent.
fn title_line(lang: Lang) -> Line<'static> {
    Line::from(Span::styled(
        title(lang),
        Style::default()
            .fg(crate::CYAN.color())
            .add_modifier(Modifier::BOLD),
    ))
}

/// The row under the title: the search line in the list, the form's own name in
/// the form, and the context prompt on top of either.
fn second_line(view: &View) -> Line<'static> {
    let note = Style::default().fg(crate::NOTE.color());
    // A half-typed window is what the next `Enter` acts on, so it takes the row
    // that would otherwise say where the filter stands.
    if view.inserting_context {
        return Line::from(vec![
            Span::styled(
                lang::model::CTX_PROMPT.of(view.lang),
                Style::default()
                    .fg(crate::PROMPT.color())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("› ", note),
            Span::styled(
                view.context_text.clone(),
                Style::default().fg(crate::ASSIST_TEXT.color()),
            ),
            Span::styled("▏", Style::default().fg(crate::PROMPT.color())),
        ]);
    }
    // The picker is a list over the form's body, so it wears the list's own line:
    // the filter box, in the place the reader found it last time.
    if view.picking {
        return filter_line(view);
    }
    if view.mode.is_form() {
        let mut spans = vec![Span::styled(
            match view.mode {
                Mode::Edit => lang::model::FORM_EDIT,
                _ => lang::model::FORM_ADD,
            }
            .of(view.lang),
            Style::default()
                .fg(crate::PROMPT.color())
                .add_modifier(Modifier::BOLD),
        )];
        // The fetch is the binary's, and this is the only place the dock can say
        // it is waiting on it: a key that changes nothing on screen reads as a
        // key that did nothing.
        if view.loading {
            spans.push(Span::styled(
                format!("  {}", loading(view.lang)),
                Style::default()
                    .fg(crate::NOTE.color())
                    .add_modifier(Modifier::DIM),
            ));
        }
        return Line::from(spans);
    }
    filter_line(view)
}

/// The search line: the `/` glyph, the filter the reader typed, and the caret
/// while the keys are going into it.
fn filter_line(view: &View) -> Line<'static> {
    let mut spans = vec![Span::styled("/", Style::default().fg(crate::CYAN.color()))];
    if view.searching || !view.filter.is_empty() || view.picking {
        spans.push(Span::styled(
            format!(" {}", view.filter),
            Style::default().fg(crate::ASSIST_TEXT.color()),
        ));
        if view.searching || view.picking {
            spans.push(Span::styled("▏", Style::default().fg(crate::CYAN.color())));
        }
    } else {
        spans.push(Span::styled(
            lang::model::SEARCH_FIELD.of(view.lang),
            Style::default()
                .fg(crate::NOTE.color())
                .add_modifier(Modifier::DIM),
        ));
    }
    Line::from(spans)
}

/// One model row: `› opus  claude-opus-4  in 200k · out 20k  [high]`.
///
/// Every row says the same things in the same order, so the column a reader is
/// looking for is in the same place on every line: the profile id (what
/// `--provider` takes), the model it sends, the two numbers that size it, and the
/// effort it asks for. A count the profile does not state is `in —` rather than
/// nothing at all, because a row with a gap in it reads as a row still loading.
/// The chosen row takes the session's mark and a band behind it.
fn row_line(row: &Row, selected: bool) -> Line<'static> {
    let (mark, mark_style) = if selected {
        (
            "›",
            Style::default()
                .fg(crate::CYAN.color())
                .add_modifier(Modifier::BOLD),
        )
    } else if row.current {
        ("•", Style::default().fg(crate::OK.color()))
    } else {
        (" ", Style::default().fg(crate::NOTE.color()))
    };
    let mut spans = vec![
        Span::styled(format!("{mark} "), mark_style),
        Span::styled(
            row.id.clone(),
            Style::default()
                .fg(crate::ASSIST_TEXT.color())
                .add_modifier(if selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
    ];
    if !row.model.is_empty() {
        spans.push(Span::styled(
            format!("  {}", row.model),
            Style::default().fg(crate::NOTE.color()),
        ));
    }
    // Both numbers, on every row and in one run: a profile sized by the endpoint
    // and one that states one number are the same question asked twice, and a row
    // that printed only what it had would leave the reader counting columns.
    let count = |value: Option<u64>| match value {
        Some(tokens) => token_label(tokens),
        None => "—".to_string(),
    };
    spans.push(Span::styled(
        format!("  in {}", count(row.context)),
        Style::default().fg(crate::CYAN.color()),
    ));
    spans.push(Span::styled(
        format!(" · out {}", count(row.output)),
        Style::default().fg(crate::CYAN.color()),
    ));
    if !row.thinking.label().is_empty() {
        spans.push(Span::styled(
            format!("  [{}]", row.thinking.label()),
            Style::default().fg(crate::PROMPT.color()),
        ));
    }
    Line::from(spans)
}

/// One row of the fetched list: the id the endpoint named, and the window it
/// stated for it when it stated one.
///
/// It is the model row's four answers reduced to the two the endpoint can give —
/// the id and the window — drawn the same way, so a reader who has just been
/// looking at profiles reads the list of ids without learning a second shape.
fn fetch_line(id: &str, window: Option<u32>, chosen: bool) -> Line<'static> {
    let mark_style = if chosen {
        Style::default()
            .fg(crate::CYAN.color())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(crate::NOTE.color())
    };
    let mut spans = vec![
        Span::styled(if chosen { "› " } else { "  " }, mark_style),
        Span::styled(
            id.to_string(),
            Style::default()
                .fg(crate::ASSIST_TEXT.color())
                .add_modifier(if chosen {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
    ];
    if let Some(window) = window {
        // The window the endpoint stated, under the name the cell it fills has:
        // choosing this row writes `200k` into the form's `in` cell, so the list
        // says `in 200k` rather than teaching a second word for the same number.
        spans.push(Span::styled(
            format!("  in {}", token_label(u64::from(window))),
            Style::default().fg(crate::CYAN.color()),
        ));
    }
    Line::from(spans)
}

/// The last line of the list: the way into the form for a reader who is holding
/// the mouse and not the keyboard.
fn add_line(lang: Lang) -> Line<'static> {
    Line::from(vec![
        Span::styled("+", Style::default().fg(crate::CYAN.color())),
        Span::styled(
            // The add row starts with the `+` this line paints in the accent.
            add_row(lang)[1..].to_string(),
            Style::default().fg(crate::NOTE.color()),
        ),
    ])
}

/// Where the form's columns stand inside the dock, in cells from the panel's
/// first column.
///
/// The marker and the label are the same width on every row and the gap between
/// them and the value is fixed, so the value column is one edge the reader can run
/// down — which is what makes five rows read as a table rather than as five
/// sentences. The label column is the longest name plus one, so no value ever
/// starts against the last letter of `base url`.
const MARK_COLUMN: usize = 2;
const LABEL_COLUMN: usize = 9;
const GAP_COLUMN: usize = 2;
const VALUE_COLUMN: usize = MARK_COLUMN + LABEL_COLUMN + GAP_COLUMN;

/// What one row of the form asked the frame for: its line, and the cells a press
/// can land on within it, as `(column, width, field)`.
struct FormLine {
    line: Line<'static>,
    cells: Vec<(u16, u16, Field)>,
}

/// One row of the form: the marker, the row's name, and its value in the column
/// every row shares.
///
/// The cell the keys are going into is the one thing on the row that is lit: its
/// value runs to the right edge under the selection band, so the box the reader is
/// typing into is the box they see, and a row they are not in is a reading. The
/// three cells of the last row share the row and are lit one at a time, because
/// there the row holds three answers and the caret has to say which one it is in.
fn form_row(form: &Form, row: usize, width: usize, hovered: Option<Field>, lang: Lang) -> FormLine {
    let active_row = form.field.row() == row;
    let marker = if active_row { "› " } else { "  " };
    let name = ROWS[row][0].label();
    let mut spans: Vec<Span<'static>> = vec![
        Span::styled(
            marker,
            Style::default()
                .fg(crate::CYAN.color())
                .add_modifier(if active_row {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(
            format!("{name:<LABEL_COLUMN$}"),
            Style::default()
                .fg(crate::NOTE.color())
                .add_modifier(if active_row {
                    Modifier::empty()
                } else {
                    Modifier::DIM
                }),
        ),
        Span::styled(" ".repeat(GAP_COLUMN), Style::default()),
    ];
    // The gutter `gutter` paints takes the first column of the row, so the body is
    // one column narrower than the width this was handed. Every column here is
    // measured in the body's own cells.
    let room = width.saturating_sub(1);
    let mut cells: Vec<(u16, u16, Field)> = Vec::with_capacity(ROWS[row].len());
    let mut used = width_of(&spans);
    for (at, field) in ROWS[row].iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(
                " · ",
                Style::default().fg(crate::RULE.color()),
            ));
            used += 3;
        }
        let active = form.field == *field;
        // A cell under the pointer takes the tint every target takes, and a cell
        // the keys are going into keeps the band it has when it is not.
        let band = if hovered == Some(*field) {
            crate::mouse::hover_style().bg
        } else if active {
            Some(crate::SELECT_BG.color())
        } else {
            None
        };
        let fill = match band {
            Some(color) => Style::default().bg(color),
            None => Style::default(),
        };
        let word = match field.cell_name() {
            Some(cell_name) => {
                let span = Span::styled(format!("{cell_name}: "), fill.fg(crate::NOTE.color()));
                used += UnicodeWidthStr::width(span.content.as_ref());
                spans.push(span);
                cell_name.len() + 2
            }
            None => 0,
        };
        // The one cell whose value is not its string: a key on screen is starred
        // out, and the shape says which of the three things the cell holds.
        let (text, shape) = match field {
            Field::ApiKeyEnv => {
                let (masked, shape) = key_cell(&form.api_key_env);
                (masked, Some(shape))
            }
            _ => (form.value(*field), None),
        };
        let value_style = match band {
            Some(color) => Style::default()
                .bg(color)
                .fg(crate::ASSIST_TEXT.color())
                .add_modifier(Modifier::BOLD),
            None => Style::default().fg(crate::NOTE.color()),
        };
        used += UnicodeWidthStr::width(text.as_str());
        spans.push(Span::styled(text, value_style));
        let mut cell_width = word + UnicodeWidthStr::width(form.value(*field).as_str());
        if field == &Field::ApiKeyEnv {
            cell_width = word + UnicodeWidthStr::width(form.value(*field).trim());
        }
        if active {
            // The caret is the one column that says where a letter would land, and
            // it lands after the stars for the same reason it lands after the value:
            // one star per character, so the column is the same one.
            spans.push(Span::styled("▏", fill.fg(crate::PROMPT.color())));
            used += 1;
            cell_width += 1;
        }
        if let Some(shape) = shape {
            // What the cell holds, said in words after the caret: a reader can see
            // that a starred value is a key and that a plain one is a variable's
            // name, and the words never stand between the caret and the value.
            let tag = match shape {
                KeyShape::Empty => lang::model::KEY_NONE.of(lang),
                KeyShape::Env => lang::model::KEY_ENV.of(lang),
                KeyShape::Inline => lang::model::KEY_INLINE.of(lang),
            };
            used += UnicodeWidthStr::width(tag);
            cell_width += UnicodeWidthStr::width(tag);
            spans.push(Span::styled(tag.to_string(), fill.fg(crate::NOTE.color())));
        }
        cells.push((
            used.saturating_sub(cell_width) as u16,
            cell_width as u16,
            *field,
        ));
        // The box the reader is typing into runs to the edge of the dock: a lit
        // cell on a row of its own is the whole of what is beside it, which is
        // what makes it read as an input rather than as a word that changed
        // colour.
        if active && ROWS[row].len() == 1 && used < room {
            let rest = room - used;
            spans.push(Span::styled(" ".repeat(rest), fill));
            used += rest;
            if let Some(cell) = cells.last_mut() {
                cell.1 = cell.1.saturating_add(rest as u16);
            }
        }
    }
    // A target is where the frame drew something, and a row narrower than the
    // cells want is a row whose last cell was cut: a cell keeps what is left of
    // it, and a cell with nothing left is not a target at all. An empty cell — a
    // form the reader has not filled in — is still a cell: it is where the typing
    // would go, so it answers with the column it starts on.
    let cells = cells
        .into_iter()
        .filter_map(|(column, wide, field)| {
            let left = width.saturating_sub(usize::from(column));
            (left > 0).then(|| (column, usize::from(wide).clamp(1, left) as u16, field))
        })
        .collect();
    FormLine {
        line: Line::from(spans),
        cells,
    }
}

/// One row of the list the endpoint answered with, as it stands under the cells:
/// the two answers a listing has — the id, and the window when it stated one —
/// indented to the value column, so it reads as the model cell's own list rather
/// than as a second panel.
fn suggest_line(id: &str, window: Option<u32>, chosen: bool) -> Line<'static> {
    let mut line = fetch_line(id, window, chosen);
    line.spans.insert(
        0,
        Span::styled(" ".repeat(VALUE_COLUMN - MARK_COLUMN), Style::default()),
    );
    line
}

/// The note row. The "nothing matched" line is information and takes the muted
/// grey; every other note this panel writes is a refusal about something the
/// reader typed, and takes the error colour.
fn note_line(text: &str, lang: Lang) -> Line<'static> {
    let color = if text == no_match(lang) {
        crate::NOTE.color()
    } else {
        crate::ERR.color()
    };
    Line::from(Span::styled(text.to_string(), Style::default().fg(color)))
}

/// A foot line: the buttons it draws, where each of them sits, and the row they
/// were drawn on.
///
/// A button is its key and the words beside it — the space between the two
/// belongs to the button — while the ` · ` separators between buttons belong to
/// neither. That is what a hover covers: the buttons, and nothing else. `first`
/// is the index of the line's leading button in the dock's own target list, so a
/// hover index names the same button here and in [`hits`].
fn foot_line(
    keys: &[Key],
    first: usize,
    row: u16,
    hovered: Option<usize>,
    lang: Lang,
) -> (Line<'static>, Vec<Press>) {
    let quiet = Style::default().fg(crate::NOTE.color());
    let keyed = Style::default()
        .fg(crate::CYAN.color())
        .add_modifier(Modifier::BOLD);
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(keys.len() * 3);
    let mut presses: Vec<Press> = Vec::with_capacity(keys.len());
    let mut used = 0usize;
    for (at, key) in keys.iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(" · ", quiet));
            used += 3;
        }
        let (key_style, what_style) = if hovered == Some(first + at) {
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
            act: key.act,
        });
        used += wide;
    }
    (Line::from(spans), presses)
}

/// The foot's row as the frame draws it: the panel's one column of gutter, the
/// buttons, and the fill that carries the row out to the right edge.
///
/// The presses come back in the frame's own columns — the gutter's column is
/// counted in — and a button the frame cut off is shortened to what it drew, or
/// dropped when nothing of it is left. A target is never pointed at a column the
/// row does not have.
fn foot_row(
    keys: &[Key],
    first: usize,
    row: u16,
    hovered: Option<usize>,
    width: usize,
    lang: Lang,
) -> (Line<'static>, Vec<Press>) {
    let (line, presses) = foot_line(keys, first, row, hovered, lang);
    // The gutter takes the first column, and the body is cut to what is left of
    // the row: the same arithmetic `gutter` runs, read once more for the targets.
    let room = width.saturating_sub(1);
    let presses = presses
        .into_iter()
        .filter_map(|press| {
            let start = press.column as usize;
            let wide = (press.width as usize).min(room.saturating_sub(start));
            (wide > 0).then(|| Press {
                column: (start + 1) as u16,
                width: wide as u16,
                ..press
            })
        })
        .collect();
    (gutter(line, width, None), presses)
}

/// The foot of the form, which changes with what is on its body: on the base URL
/// the arrows pick a URL the config already holds instead of walking the cells,
/// while the endpoint's ids are open they walk those instead of both, and while
/// they stand under the cells they walk those and `Enter` fills the model cell.
///
/// What each foot says is what the keys do in that state, and the state they are
/// read in is the one the body is in — so the two cannot describe different forms.
fn form_keys(view: &View) -> &'static [Key] {
    if view.picking {
        &PICK_KEYS
    } else if view.suggesting && view.form.field == Field::Model {
        &FORM_KEYS_SUGGEST
    } else if view.form.field == Field::BaseUrl && !view.base_urls.is_empty() {
        &FORM_KEYS_BASE_URL
    } else {
        &FORM_KEYS
    }
}

/// The dock's rows, clipped to `width` and cut to `height`.
///
/// Nothing here indexes into a buffer or assumes a size: a one-column dock draws
/// ellipses, a dock one row tall draws only its title, and a dock with no room at
/// all draws nothing. The width here is the dock's inside — the frame and the
/// gutter are the caller's and this module's business respectively, and neither
/// is drawn twice.
pub fn lines(view: &View, width: u16, height: u16) -> Vec<Line<'static>> {
    draw(view, width, height, None).0
}

/// The same rows with the pointer on one of the places [`hits`] names, by index
/// into that list, or on nothing.
///
/// Only the target under the pointer changes: a hovered button takes the tint
/// every click target takes and keeps the accent on the key it names, and a
/// hovered row of the form takes the band the chosen row takes. Everything else
/// in the dock is a reading and looks the same either way.
pub fn lines_hovered(
    view: &View,
    width: u16,
    height: u16,
    hovered: Option<usize>,
) -> Vec<Line<'static>> {
    draw(view, width, height, hovered).0
}

/// The places in the dock that answer a press, in the order they are drawn: every
/// cell of the form and every id it asked for, then every button of the foot.
///
/// A row of the form holds one cell or three, and a row of three answers the cell
/// the pointer is on rather than the row: the three are one line, not one answer.
/// The list's model rows are not here — [`rows_at`] owns those, because a click on
/// a row has two meanings and a click on a button has one. A press is only ever
/// where the frame drew something, so a target cannot name a row the height cut
/// off.
pub fn hits(view: &View, width: u16, height: u16) -> Vec<Press> {
    draw(view, width, height, None).1
}

/// The rows and the press targets, built once so the two cannot disagree.
fn draw(
    view: &View,
    width: u16,
    height: u16,
    hovered: Option<usize>,
) -> (Vec<Line<'static>>, Vec<Press>) {
    if width == 0 || height == 0 {
        return (Vec::new(), Vec::new());
    }
    let width = width as usize;
    let height = height as usize;
    let form = view.mode.is_form();
    let plan = plan(height, view.note.is_some(), form);
    let mut out: Vec<Line<'static>> = Vec::with_capacity(height);
    let mut presses: Vec<Press> = Vec::new();
    if plan.head >= 1 {
        out.push(gutter(title_line(view.lang), width, None));
    }
    if plan.head >= 2 {
        out.push(gutter(second_line(view), width, None));
    }
    if plan.gap {
        out.push(blank_line(width));
    }
    let mut noted = false;
    match view.mode {
        Mode::List => {
            let (room, add) = list_room(plan.body);
            let first = first_visible(view, room);
            // An empty list has no rows for a line to stand under, so the line
            // that says why it is empty goes above the line that offers the way
            // out of it: "no model matched, and here is where one comes from".
            if note_first(view, plan) {
                if let Some(note) = view.note.as_ref() {
                    out.push(gutter(note_line(note, view.lang), width, None));
                    noted = true;
                }
            }
            for (at, row) in view.rows.iter().enumerate().skip(first).take(room) {
                let selected = at == view.selected;
                let band = selected.then(|| crate::SELECT_BG.color());
                out.push(gutter(row_line(row, selected), width, band));
            }
            if add {
                out.push(gutter(add_line(view.lang), width, None));
            }
        }
        Mode::Add | Mode::Edit => {
            let top = body_top(view, plan);
            if view.picking {
                // The endpoint's ids take the body while they are open: the form
                // is still there under them, unchanged, and `Esc` gives it back.
                let first = first_pick(view, plan.body);
                // The first target this body owns, so a hover can name one of its
                // rows by the index the caller's hit list will give it.
                let first_press = presses.len();
                for (at, (id, window)) in
                    view.fetched.iter().enumerate().skip(first).take(plan.body)
                {
                    let chosen = at == view.picked;
                    // A row under the pointer takes the tint every target takes,
                    // and the picked row keeps the band it has when it is not.
                    let band = if hovered == Some(first_press + (at - first)) {
                        crate::mouse::hover_style().bg
                    } else {
                        chosen.then(|| crate::SELECT_BG.color())
                    };
                    out.push(gutter(fetch_line(id, *window, chosen), width, band));
                    // A row of the fetched list is one gesture — the id is the
                    // value, not a row to act on after — so the whole row is its
                    // own target.
                    presses.push(Press {
                        row: top.saturating_add(at - first) as u16,
                        column: 0,
                        width: width as u16,
                        act: Act::Pick(at),
                    });
                }
            } else {
                // The cells take the body first, and the answer the form asked for
                // itself takes whatever rows are left under them: a short dock
                // loses the suggestions, not the cells the reader is typing into.
                let first = first_row(view.form.field, plan.body);
                let shown = ROWS.len().saturating_sub(first).min(plan.body);
                for (at, row) in (first..ROWS.len()).take(shown).enumerate() {
                    // A press on a cell takes the caret there, and the band that
                    // shows where the pointer is is the band the lit cell already
                    // has — one ray of tint per cell, on the row the frame drew.
                    let base = presses.len();
                    let under = ROWS[row]
                        .iter()
                        .enumerate()
                        .find(|(cell, _)| hovered == Some(base + cell))
                        .map(|(_, field)| *field);
                    let drawn = form_row(&view.form, row, width, under, view.lang);
                    let top_row = top.saturating_add(at) as u16;
                    match drawn.cells.as_slice() {
                        // A row with one cell is one target, label and all: a
                        // reader pointing at the name of a field means the field.
                        [(_, _, field)] => presses.push(Press {
                            row: top_row,
                            column: 0,
                            width: width as u16,
                            act: Act::Focus(*field),
                        }),
                        // A row holding three answers can only answer the one the
                        // pointer is on, so each answers for its own cells.
                        cells => {
                            for (column, wide, field) in cells {
                                // The gutter is the dock's own first column, and
                                // the cells are counted from the row's, so a cell
                                // that ends on the last column of the row ends one
                                // short of the width here.
                                let left = usize::from(*column).saturating_add(1);
                                let wide = usize::from(*wide).min(width.saturating_sub(left));
                                if wide == 0 {
                                    continue;
                                }
                                presses.push(Press {
                                    row: top_row,
                                    column: left as u16,
                                    width: wide as u16,
                                    act: Act::Focus(*field),
                                });
                            }
                        }
                    }
                    out.push(gutter(drawn.line, width, None));
                }
                let room = plan.body.saturating_sub(shown).min(SUGGEST_ROWS);
                if view.suggesting && room > 0 {
                    let first = first_pick(view, room);
                    let shown = view.fetched.len().saturating_sub(first).min(room);
                    for (at, (id, window)) in
                        view.fetched.iter().enumerate().skip(first).take(shown)
                    {
                        let chosen = at == view.picked;
                        let band = if hovered == Some(presses.len()) {
                            crate::mouse::hover_style().bg
                        } else {
                            chosen.then(|| crate::SELECT_BG.color())
                        };
                        out.push(gutter(suggest_line(id, *window, chosen), width, band));
                        // The row is one gesture, like a row of the picker: it is a
                        // value offered, not a row to act on after. The row it was
                        // drawn on is the one just pushed, counted from the dock's
                        // own first row.
                        presses.push(Press {
                            row: (out.len() - 1) as u16,
                            column: 0,
                            width: width as u16,
                            act: Act::Pick(at),
                        });
                    }
                }
            }
        }
    }
    if let Some(note) = view.note.as_ref().filter(|_| plan.note && !noted) {
        out.push(gutter(note_line(note, view.lang), width, None));
    }
    if plan.key_gap {
        out.push(blank_line(width));
    }
    // The form states its own foot instead of the list's: outside the form the
    // two list lines come back untouched.
    if form {
        if plan.keys > 0 {
            let (line, here) = foot_row(
                form_keys(view),
                presses.len(),
                out.len() as u16,
                hovered,
                width,
                view.lang,
            );
            presses.extend(here);
            out.push(line);
        }
    } else {
        for at in 0..plan.keys {
            // A dock with room for one key line draws the leading half of the
            // foot: the keys a reader reaches for first, in the order they were
            // written, rather than a third run of them chosen at random.
            let keys = if plan.keys >= 2 && at == 1 {
                &KEYS[KEYS_FIRST_LINE..]
            } else {
                &KEYS[..KEYS_FIRST_LINE]
            };
            // The second line's buttons are the second half of [`KEYS`], so the
            // index of its leading button is simply where the list stands.
            let (line, here) = foot_row(
                keys,
                presses.len(),
                out.len() as u16,
                hovered,
                width,
                view.lang,
            );
            presses.extend(here);
            out.push(line);
        }
    }
    out.truncate(height);
    // A target on a row the height cut off would be a click into nothing.
    let drawn = out.len() as u16;
    presses.retain(|press| press.row < drawn);
    (out, presses)
}

/// Which frame row is which row of the list, for the caller's click and hover
/// targets: `(screen_row, hit)`.
///
/// `top` is the frame row the dock starts on, and the widths and heights are the
/// dock's inside, the same ones [`lines`] was handed, so a target can only name a
/// row the frame drew. The form is not a list of models, so a form on screen
/// answers with no targets at all: a click there would otherwise select a profile
/// the reader cannot see.
pub fn rows_at(view: &View, width: u16, height: u16, top: u16) -> Vec<(u16, Hit)> {
    if width == 0 || height == 0 || view.mode.is_form() {
        return Vec::new();
    }
    let plan = plan(height as usize, view.note.is_some(), false);
    let (room, add) = list_room(plan.body);
    let first = first_visible(view, room);
    let start = top.saturating_add(body_top(view, plan) as u16);
    let visible = view.rows.len().saturating_sub(first).min(room);
    let mut hits: Vec<(u16, Hit)> = (0..visible)
        .map(|offset| {
            (
                start.saturating_add(offset as u16),
                Hit::Row(first + offset),
            )
        })
        .collect();
    if add {
        hits.push((start.saturating_add(visible as u16), Hit::Add));
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dock over `models`, drawn in Vietnamese: these assertions are the
    /// Vietnamese words, and a translation that lost them should fail here.
    fn panel(models: Vec<Model>, current: &str) -> Panel {
        Panel::new(models, current, Lang::Vi)
    }
    fn sample() -> Panel {
        panel(
            vec![
                Model {
                    id: "opus".to_string(),
                    model: "claude-opus-4".to_string(),
                    base_url: "https://api.anthropic.com/v1".to_string(),
                    api_key_env: "ANTHROPIC_API_KEY".to_string(),
                    context: Some(200_000),
                    output: Some(20_000),
                    thinking: Thinking::High,
                },
                Model {
                    id: "gpt".to_string(),
                    model: "gpt-5".to_string(),
                    base_url: "https://api.openai.com/v1".to_string(),
                    api_key_env: "OPENAI_API_KEY".to_string(),
                    context: None,
                    output: None,
                    thinking: Thinking::Off,
                },
                Model {
                    id: "sonnet".to_string(),
                    model: "claude-sonnet-4".to_string(),
                    // The same endpoint as `opus`, so the base URL picker has one
                    // URL to offer twice and must offer it once.
                    base_url: "https://api.anthropic.com/v1".to_string(),
                    api_key_env: "ANTHROPIC_API_KEY".to_string(),
                    context: Some(1_000_000),
                    output: Some(64_000),
                    thinking: Thinking::Low,
                },
            ],
            "gpt",
        )
    }

    fn many(count: usize) -> Panel {
        let models = (0..count)
            .map(|at| Model {
                id: format!("m{at}"),
                model: format!("model-{at}"),
                base_url: String::new(),
                api_key_env: String::new(),
                context: None,
                output: None,
                thinking: Thinking::Off,
            })
            .collect();
        panel(models, "m0")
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

    /// What a row of the frame says: the gutter the panel reserves on the left
    /// and the fill that carries the row to the right edge are both taken back
    /// off, so an assertion reads the words and not the band.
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

    fn widest(lines: &[Line<'_>]) -> usize {
        lines.iter().map(width_of_line).max().unwrap_or(0)
    }

    /// The keys of a foot: the spans the accent marks, which are the ones a
    /// reader is meant to press.
    fn accent(line: &Line<'_>) -> Vec<String> {
        line.spans
            .iter()
            .filter(|span| {
                span.style.fg == Some(crate::CYAN.color())
                    && span.style.add_modifier.contains(Modifier::BOLD)
            })
            .map(|span| span.content.to_string())
            .collect()
    }

    /// How much of a row carries the chosen-row band: the width of the spans the
    /// selection background was painted on.
    fn band(line: &Line<'_>) -> usize {
        line.spans
            .iter()
            .filter(|span| span.style.bg == Some(crate::SELECT_BG.color()))
            .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
            .sum()
    }

    /// (1) The filter looks at the id and at the model, ignores case, and says so
    /// when it keeps nothing.
    #[test]
    fn filtering_matches_id_or_model_and_says_when_it_keeps_nothing() {
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "OPUS");
        let view = panel.view();
        assert!(view.searching, "`/` opens the search line");
        assert_eq!(view.rows.len(), 1, "the id matches, in either case");
        assert_eq!(view.rows[0].id, "opus");

        // Only the model string holds "claude", so this proves the second column
        // is searched and not only the key.
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "CLAUDE");
        let view = panel.view();
        assert_eq!(view.rows.len(), 2);
        assert_eq!(
            view.rows
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            vec!["opus", "sonnet"]
        );

        // Both columns agree here, which is the common case.
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "gpt");
        assert_eq!(panel.view().rows.len(), 1);

        // Nothing matches: no rows, no selection, and the panel says why — and the
        // line that adds a model is still there, because an empty list is exactly
        // the one that needs it.
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "zzz");
        let view = panel.view();
        assert!(view.rows.is_empty());
        assert_eq!(view.selected, 0);
        assert_eq!(view.note.as_deref(), Some(no_match(Lang::Vi)));
        let drawn = lines(&view, 40, 12);
        assert!(
            drawn
                .iter()
                .map(shown)
                .any(|line| line == add_row(Lang::Vi)),
            "the way in survives an empty list: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );

        // Backspace takes the filter back to a prefix that matches again.
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "gptx");
        assert!(panel.view().rows.is_empty());
        panel.key(KeyCode::Backspace);
        assert_eq!(panel.view().rows.len(), 1, "`gpt` matches once `x` is gone");
        // The first `Esc` leaves the search line and keeps the filter.
        assert_eq!(panel.key(KeyCode::Esc), None);
        let view = panel.view();
        assert!(!view.searching);
        assert_eq!(view.filter, "gpt");
        assert_eq!(view.rows.len(), 1);
        // The second closes the dock.
        assert_eq!(panel.key(KeyCode::Esc), Some(Action::Close));
    }

    /// (2) `Enter` saves the choice to the file, `s` keeps it for the session.
    #[test]
    fn enter_saves_and_s_does_not() {
        let mut panel = sample();
        assert_eq!(
            panel.key(KeyCode::Enter),
            Some(Action::Apply {
                id: "gpt".to_string(),
                thinking: Thinking::Off,
                save: true,
            })
        );
        assert_eq!(
            panel.key(KeyCode::Char('s')),
            Some(Action::Apply {
                id: "gpt".to_string(),
                thinking: Thinking::Off,
                save: false,
            })
        );
        // The chosen row is what both act on, wherever it has moved to.
        panel.key(KeyCode::Char('j'));
        assert_eq!(
            panel.key(KeyCode::Enter),
            Some(Action::Apply {
                id: "sonnet".to_string(),
                thinking: Thinking::Low,
                save: true,
            })
        );
        // Down stops at the last row instead of wrapping round to the first.
        panel.key(KeyCode::Char('j'));
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.view().selected, 2);
        panel.key(KeyCode::Char('k'));
        panel.key(KeyCode::Char('k'));
        panel.key(KeyCode::Char('k'));
        assert_eq!(panel.view().selected, 0);
    }

    /// (3) A typed window travels as it was typed: blank drops the override, and
    /// `128k` is a request the crate owning the file reads. The panel has no
    /// opinion about what a count is, which is what keeps one parser in the tree.
    #[test]
    fn a_typed_window_travels_as_it_was_typed() {
        let enter = |text: &str| {
            let mut panel = sample();
            panel.key(KeyCode::Char('c'));
            typed(&mut panel, text);
            let action = panel.key(KeyCode::Enter);
            (panel, action)
        };

        let (panel, action) = enter("");
        assert_eq!(
            action,
            Some(Action::SetContext {
                id: "gpt".to_string(),
                window: String::new(),
            }),
            "a blank cell is how the override is dropped"
        );
        assert!(!panel.view().inserting_context);
        assert_eq!(panel.view().note, None);

        for (given, wanted) in [
            ("128k", "128k"),
            ("1m", "1m"),
            ("200000", "200000"),
            // What cannot be read is not the panel's to refuse: the words go out
            // and the answer comes back as the note, from the parser that owns
            // them.
            ("abc", "abc"),
        ] {
            let (panel, action) = enter(given);
            assert_eq!(
                action,
                Some(Action::SetContext {
                    id: "gpt".to_string(),
                    window: wanted.to_string(),
                }),
                "the prompt hands {given:?} over untouched"
            );
            let view = panel.view();
            assert!(!view.inserting_context, "the prompt closes on `Enter`");
            assert!(view.context_text.is_empty());
            assert_eq!(view.note, None, "and the panel has refused nothing");
        }

        // The row is not written here either: it is what the file says, and the
        // answer that follows the write is what states the new number.
        assert_eq!(
            sample()
                .view()
                .rows
                .iter()
                .find(|row| row.id == "gpt")
                .and_then(|row| row.context),
            None
        );

        // `Esc` throws the half-typed window away and closes nothing else.
        let mut panel = sample();
        panel.key(KeyCode::Char('c'));
        typed(&mut panel, "12");
        assert_eq!(panel.key(KeyCode::Esc), None);
        let view = panel.view();
        assert!(!view.inserting_context);
        assert!(view.context_text.is_empty());
        assert_eq!(view.note, None);
    }

    /// (4) `t` walks off → low → medium → high → off and says so each time.
    #[test]
    fn t_walks_the_thinking_ring_and_the_row_follows() {
        let mut panel = sample();
        let thinking_of = |panel: &Panel, id: &str| {
            panel
                .view()
                .rows
                .iter()
                .find(|row| row.id == id)
                .map(|row| row.thinking)
                .expect("the row is in the list")
        };
        assert_eq!(thinking_of(&panel, "gpt"), Thinking::Off);
        for expected in [Thinking::Low, Thinking::Medium, Thinking::High] {
            assert_eq!(
                panel.key(KeyCode::Char('t')),
                Some(Action::SetThinking {
                    id: "gpt".to_string(),
                    thinking: expected,
                })
            );
            assert_eq!(
                thinking_of(&panel, "gpt"),
                expected,
                "the row shows the turn before the caller has written it"
            );
        }
        assert_eq!(
            panel.key(KeyCode::Char('t')),
            Some(Action::SetThinking {
                id: "gpt".to_string(),
                thinking: Thinking::Off,
            })
        );

        // The ring itself, and the config round trip behind it.
        assert_eq!(Thinking::Off.next(), Thinking::Low);
        assert_eq!(Thinking::Low.next(), Thinking::Medium);
        assert_eq!(Thinking::Medium.next(), Thinking::High);
        assert_eq!(Thinking::High.next(), Thinking::Off);
        for thinking in [
            Thinking::Off,
            Thinking::Low,
            Thinking::Medium,
            Thinking::High,
        ] {
            assert_eq!(Thinking::from_config(thinking.as_config()), thinking);
        }
        assert_eq!(Thinking::Off.label(), "");
        assert_eq!(Thinking::Off.as_config(), "");
        assert_eq!(Thinking::from_config("LOW"), Thinking::Low);
        assert_eq!(Thinking::from_config(" medium "), Thinking::Medium);
        assert_eq!(
            Thinking::from_config("budget"),
            Thinking::Off,
            "a value this build does not know reads as off, and the list still opens"
        );

        // `t` turns the chosen row, not the one the session runs.
        let mut panel = sample();
        panel.key(KeyCode::Char('k'));
        assert_eq!(
            panel.key(KeyCode::Char('t')),
            Some(Action::SetThinking {
                id: "opus".to_string(),
                thinking: Thinking::Off,
            }),
            "high wraps to off"
        );
    }

    /// (5) The form: `Tab` walks the cells, the refused submissions keep the form,
    /// and the accepted one carries every value it holds.
    #[test]
    fn the_form_walks_validates_and_submits() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        let view = panel.view();
        assert_eq!(view.mode, Mode::Add);
        assert_eq!(view.form.field, Field::Id);
        assert_eq!(
            view.form.thinking,
            Thinking::Off,
            "a new profile starts off"
        );

        panel.key(KeyCode::Tab);
        assert_eq!(panel.view().form.field, Field::BaseUrl);
        panel.key(KeyCode::BackTab);
        assert_eq!(panel.view().form.field, Field::Id, "Shift+Tab walks back");
        panel.key(KeyCode::BackTab);
        assert_eq!(panel.view().form.field, Field::Thinking, "and wraps round");

        // Submitting is `Enter` on the last field, which is where `Tab` walks to.
        let submit = |panel: &mut Panel| {
            while panel.view().form.field != Field::Thinking {
                panel.key(KeyCode::Tab);
            }
            panel.key(KeyCode::Enter)
        };

        // An empty id is refused, and the form is still there to fill in.
        assert_eq!(submit(&mut panel), None);
        let view = panel.view();
        assert_eq!(view.mode, Mode::Add, "a refusal keeps the form");
        assert!(
            view.form
                .note
                .as_ref()
                .is_some_and(|note| note.contains("id")),
            "the note names the field: {:?}",
            view.form.note
        );

        // An id the config already holds is refused too, once the form is
        // otherwise complete enough for the id to be the thing at fault.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "gpt");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "gpt-5");
        assert_eq!(submit(&mut panel), None);
        assert!(panel.view().note.is_some_and(|note| note.contains("đã có")));

        // And an id that cannot be a table key.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "GPT 5");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "gpt-5");
        assert_eq!(submit(&mut panel), None);
        assert_eq!(panel.view().mode, Mode::Add);
        assert!(panel.view().note.is_some_and(|note| note.contains("a-z")));

        // A filled form submits with every field the caller needs.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "https://api.example.com/v1");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "GLM_API_KEY");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "glm-4.6");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "200k");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "20k");
        panel.key(KeyCode::Tab);
        // `t` turns the ring while the cursor is in the thinking cell.
        panel.key(KeyCode::Char('t'));
        assert_eq!(panel.view().form.thinking, Thinking::Low);
        let action = panel.key(KeyCode::Enter);
        assert_eq!(
            action,
            Some(Action::Add {
                id: "glm".to_string(),
                model: "glm-4.6".to_string(),
                base_url: "https://api.example.com/v1".to_string(),
                api_key_env: "GLM_API_KEY".to_string(),
                context: "200k".to_string(),
                output: "20k".to_string(),
                thinking: Thinking::Low,
            })
        );
        let view = panel.view();
        assert_eq!(view.mode, Mode::List, "the form closes on the way out");
        assert_eq!(view.form, Form::empty());
        assert!(view.rows.iter().any(|row| row.id == "glm"));
        assert!(
            view.base_urls
                .iter()
                .any(|url| url == "https://api.example.com/v1"),
            "the endpoint the reader typed is a suggestion from now on: {:?}",
            view.base_urls
        );

        // An empty context field means no override, not zero.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "local");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "qwen3");
        assert_eq!(
            submit(&mut panel),
            Some(Action::Add {
                id: "local".to_string(),
                model: "qwen3".to_string(),
                base_url: String::new(),
                api_key_env: String::new(),
                context: String::new(),
                output: String::new(),
                thinking: Thinking::Off,
            })
        );

        // `Esc` leaves the form and keeps no draft.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "draft");
        assert_eq!(panel.key(KeyCode::Esc), None);
        let view = panel.view();
        assert_eq!(view.mode, Mode::List);
        assert!(view.form.id.is_empty());
        assert!(!view.rows.iter().any(|row| row.id == "draft"));
    }

    /// The base URL cell is a text field first and a picker second: it takes what
    /// is typed, and `↑`/`↓` walk the URLs the config already sends to. Every
    /// other cell keeps the arrows as `Tab`'s other hand.
    #[test]
    fn the_base_url_cell_takes_a_url_or_picks_a_known_one() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        assert_eq!(
            panel.view().base_urls,
            vec![
                "https://api.anthropic.com/v1".to_string(),
                "https://api.openai.com/v1".to_string(),
            ],
            "one entry per endpoint, in config order, without the repeat"
        );
        panel.key(KeyCode::Tab);
        assert_eq!(panel.view().form.field, Field::BaseUrl);

        // From an empty cell the picker starts at the first URL, wraps, and
        // walks back.
        panel.key(KeyCode::Down);
        assert_eq!(
            panel.view().form.base_url,
            "https://api.anthropic.com/v1",
            "the picker fills the cell rather than adding a second field"
        );
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().form.base_url, "https://api.openai.com/v1");
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().form.base_url, "https://api.anthropic.com/v1");
        panel.key(KeyCode::Up);
        assert_eq!(panel.view().form.base_url, "https://api.openai.com/v1");

        // A URL typed by hand that matches none of them starts the walk again,
        // and the arrows do not move the caret off the cell.
        typed(&mut panel, "x");
        assert_eq!(panel.view().form.base_url, "https://api.openai.com/v1x");
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().form.base_url, "https://api.anthropic.com/v1");
        assert_eq!(
            panel.view().form.field,
            Field::BaseUrl,
            "picking a URL is not leaving the cell"
        );

        // On any other cell the arrows walk the fields, as the foot says.
        panel.key(KeyCode::Tab);
        assert_eq!(panel.view().form.field, Field::ApiKeyEnv);
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().form.field, Field::Model);

        // The picked URL is what the form submits and what the row keeps.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "local");
        panel.key(KeyCode::Tab);
        panel.key(KeyCode::Down);
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "qwen3");
        while panel.view().form.field != Field::Thinking {
            panel.key(KeyCode::Tab);
        }
        assert_eq!(
            panel.key(KeyCode::Enter),
            Some(Action::Add {
                id: "local".to_string(),
                model: "qwen3".to_string(),
                base_url: "https://api.anthropic.com/v1".to_string(),
                api_key_env: String::new(),
                context: String::new(),
                output: String::new(),
                thinking: Thinking::Off,
            })
        );
    }

    /// (6) Every size: no panic, no line wider or narrower than the dock, no more
    /// lines than it is tall.
    #[test]
    fn lines_fit_the_width_and_height_they_are_given() {
        let mut searching = sample();
        searching.key(KeyCode::Char('/'));
        typed(&mut searching, "claude");
        let mut unmatched = sample();
        unmatched.key(KeyCode::Char('/'));
        typed(&mut unmatched, "zzz");
        let mut adding = sample();
        adding.key(KeyCode::Char('a'));
        typed(&mut adding, "a-fairly-long-profile-id-that-will-not-fit");
        let mut contextual = sample();
        contextual.key(KeyCode::Char('c'));
        typed(&mut contextual, "128k");

        let views = [
            sample().view(),
            searching.view(),
            unmatched.view(),
            adding.view(),
            contextual.view(),
            many(0).view(),
            many(40).view(),
        ];
        for view in &views {
            for width in [20u16, 40, 80] {
                for height in [6u16, 12, 24] {
                    let drawn = lines(view, width, height);
                    assert!(
                        drawn.len() <= height as usize,
                        "{} lines in {height} rows at {width}",
                        drawn.len()
                    );
                    assert!(
                        widest(&drawn) <= width as usize,
                        "a row is {} wide at {width}: {:?}",
                        widest(&drawn),
                        drawn.iter().map(shown).collect::<Vec<_>>()
                    );
                    // The other half of the promise: a row is also never
                    // narrower. Every row of the panel is a band from the frame's
                    // inside edge to its inside edge, which is what lets the
                    // chosen row be painted across the whole dock.
                    assert!(
                        drawn
                            .iter()
                            .all(|line| width_of_line(line) == width as usize),
                        "a row is short of {width}: {:?}",
                        drawn.iter().map(shown).collect::<Vec<_>>()
                    );
                    // The title survives every size with room for one row, and is
                    // said once.
                    assert_eq!(shown(&drawn[0]), title(Lang::Vi));
                    assert_eq!(
                        shown(&drawn[0]),
                        title(Lang::Vi),
                        "the frame says it now, not the panel twice"
                    );
                    // And its own targets agree with what it drew.
                    let targets = rows_at(view, width, height, 0);
                    assert!(targets.iter().all(|(row, hit)| {
                        (*row as usize) < drawn.len() && matches!(hit, Hit::Add)
                            || (*row as usize) < drawn.len()
                                && matches!(hit, Hit::Row(index) if *index < view.rows.len())
                    }));
                }
            }
        }

        // Degenerate sizes: no panic, and nothing wider than asked for.
        for (width, height) in [(0u16, 0u16), (1, 1), (2, 1), (3, 2), (4, 3), (8, 4)] {
            let drawn = lines(&views[0], width, height);
            assert!(drawn.len() <= height as usize);
            assert!(widest(&drawn) <= width as usize);
        }
        assert!(lines(&views[0], 0, 24).is_empty());
        assert!(lines(&views[0], 80, 0).is_empty());

        // The two key lines are the last thing a short dock keeps.
        let drawn = lines(&views[0], 80, 24);
        let texts = drawn.iter().map(shown).collect::<Vec<_>>();
        assert!(texts[texts.len() - 2].contains("Enter"), "{texts:?}");
        assert!(texts[texts.len() - 1].contains("thinking"), "{texts:?}");
        // A blank line separates the search line from the list, and the list from
        // the foot: the two rows the panel spends on nothing, on purpose.
        assert_eq!(texts[2], "", "the search line stands clear of the list");
        assert_eq!(texts[texts.len() - 3], "", "and the foot stands clear too");
        // Three rows of dock is the title, the second line and one row of list: a
        // key line there would leave nothing of the list.
        assert_eq!(lines(&views[0], 80, 3).len(), 3);
        assert!(lines(&views[0], 80, 3)
            .iter()
            .map(shown)
            .all(|text| !text.contains("Enter")));

        // A cut row says it was cut.
        let narrow = lines(&views[0], 20, 12);
        assert!(
            narrow.iter().map(shown).any(|text| text.ends_with('…')),
            "a row that does not fit ends in an ellipsis"
        );
    }

    /// The foot names every key the panel answers, in the accent, with what it
    /// does in the quiet grey beside it — and the form has a foot of its own,
    /// because `j` is a letter there and not a row.
    #[test]
    fn the_foot_names_its_keys_and_the_form_has_its_own() {
        let view = sample().view();
        let drawn = lines(&view, 80, 24);
        let first = accent(&drawn[drawn.len() - 2]);
        let second = accent(&drawn[drawn.len() - 1]);
        assert_eq!(first, vec!["↑↓/jk", "Enter", "s", "/"]);
        assert_eq!(second, vec!["Esc", "a", "e", "d", "c", "t"]);
        // Every key of the panel is offered, and each one is offered once.
        let mut keys: Vec<String> = first.into_iter().chain(second).collect();
        keys.sort();
        let mut wanted: Vec<String> = ["↑↓/jk", "Enter", "s", "a", "e", "d", "c", "t", "/", "Esc"]
            .iter()
            .map(|key| (*key).to_string())
            .collect();
        wanted.sort();
        assert_eq!(keys, wanted);

        // The description beside a key is the muted grey, not the accent: the
        // line reads as keys and what they do, not as eight equal words.
        let last = &drawn[drawn.len() - 1];
        assert!(
            last.spans
                .iter()
                .any(|span| span.style.fg == Some(crate::NOTE.color())
                    && span.content.contains("thinking")),
            "{:?}",
            last.spans
                .iter()
                .map(|span| span.content.to_string())
                .collect::<Vec<_>>()
        );

        // The form's foot is one line of its own, and it is not the list's.
        let mut adding = sample();
        adding.key(KeyCode::Char('a'));
        let view = adding.view();
        let form = lines(&view, 80, 24);
        assert_eq!(
            accent(&form[form.len() - 1]),
            vec!["Tab/↑↓", "Enter", "Ctrl+F", "Esc"]
        );
        let joined = form.iter().map(shown).collect::<Vec<_>>().join("\n");
        for gone in ["↑↓/jk", "context window", "chỉ phiên này"] {
            assert!(!joined.contains(gone), "{gone} is in the form: {joined}");
        }

        // On the base URL cell, where the arrows pick instead of walking, the
        // foot says so — and goes back to saying "chuyển ô" everywhere else.
        let mut picking = sample();
        picking.key(KeyCode::Char('a'));
        picking.key(KeyCode::Tab);
        assert_eq!(picking.view().form.field, Field::BaseUrl);
        let form = lines(&picking.view(), 80, 24);
        assert_eq!(
            accent(&form[form.len() - 1]),
            vec!["↑↓", "Tab", "Enter", "Ctrl+F", "Esc"]
        );
        assert!(
            shown(&form[form.len() - 1]).contains("base url"),
            "the foot names what the arrows do here: {:?}",
            shown(&form[form.len() - 1])
        );
        // A config with no endpoint to offer has no picker to describe.
        let mut bare = many(0);
        bare.key(KeyCode::Char('a'));
        bare.key(KeyCode::Tab);
        bare.key(KeyCode::Tab);
        let form = lines(&bare.view(), 80, 24);
        assert_eq!(
            accent(&form[form.len() - 1]),
            vec!["Tab/↑↓", "Enter", "Ctrl+F", "Esc"]
        );

        // While the endpoint's ids are open the foot is theirs: walk them, take
        // one, and the one `Esc` that goes back to the form rather than out.
        let mut listed = sample();
        listed.key(KeyCode::Char('a'));
        listed.fetch();
        listed.set_fetched(vec![("deepseek-chat".to_string(), None)], None);
        let form = lines(&listed.view(), 80, 24);
        assert_eq!(accent(&form[form.len() - 1]), vec!["↑↓", "Enter", "Esc"]);
        let joined = form.iter().map(shown).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("đóng danh sách"), "{joined}");
    }

    /// The button of a foot that answers `code`, as the pointer sees it.
    fn keyed(presses: &[Press], code: KeyCode) -> Press {
        *presses
            .iter()
            .find(|press| press.act == Act::Key(code))
            .unwrap_or_else(|| panic!("no button answers {code:?}"))
    }

    /// The cells a target names on the row it names: what a click would cover.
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

    /// Every button of the list's foot runs the key it names: the press is the
    /// keystroke, and the panel answers the same way either way. The target is
    /// the words on the row, so a click one column off is not the button.
    #[test]
    fn a_press_on_a_foot_button_is_the_key_it_names() {
        let view = sample().view();
        let presses = hits(&view, 80, 24);
        let drawn = lines(&view, 80, 24);
        let enter = keyed(&presses, KeyCode::Enter);
        assert_eq!(
            cells(&drawn[enter.row as usize], enter.column, enter.width),
            "Enter áp dụng và lưu",
            "the target covers the button and stops at the dot"
        );

        // `Enter` applies and saves, `s` applies for this session only.
        let mut panel = sample();
        assert_eq!(
            panel.press(enter.act),
            Some(Action::Apply {
                id: "gpt".to_string(),
                thinking: Thinking::Off,
                save: true,
            })
        );
        assert_eq!(
            panel.press(keyed(&presses, KeyCode::Char('s')).act),
            Some(Action::Apply {
                id: "gpt".to_string(),
                thinking: Thinking::Off,
                save: false,
            })
        );

        // `↑↓/jk` is one button and two arrows: a press is the row below it.
        let mut panel = sample();
        let step = keyed(&presses, KeyCode::Down).act;
        panel.press(step);
        assert_eq!(panel.view().selected, 2, "one row on");
        panel.press(step);
        assert_eq!(panel.view().selected, 2, "the last row is the last row");

        // `t` turns the ring, `c` opens the window prompt, `/` the search line,
        // `a` the form, `Esc` the way out.
        let mut panel = sample();
        assert_eq!(
            panel.press(keyed(&presses, KeyCode::Char('t')).act),
            Some(Action::SetThinking {
                id: "gpt".to_string(),
                thinking: Thinking::Low,
            })
        );
        assert_eq!(panel.press(keyed(&presses, KeyCode::Char('c')).act), None);
        assert!(panel.view().inserting_context, "`c` asks for a window");
        let mut panel = sample();
        panel.press(keyed(&presses, KeyCode::Char('/')).act);
        assert!(panel.view().searching, "`/` asks for a filter");
        let mut panel = sample();
        panel.press(keyed(&presses, KeyCode::Char('a')).act);
        assert_eq!(panel.view().mode, Mode::Add, "`a` opens the form");
        let mut panel = sample();
        assert_eq!(
            panel.press(keyed(&presses, KeyCode::Esc).act),
            Some(Action::Close),
            "`Esc` closes the dock"
        );
        assert_eq!(panel.click(0, &[]), None, "and a press left no pair behind");
    }

    /// The form's foot saves what the form holds and goes back where it came
    /// from — whatever cell the caret is standing in when the pointer lands.
    #[test]
    fn a_press_on_the_forms_foot_saves_or_goes_back() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "glm-5");
        let view = panel.view();
        assert_eq!(
            view.form.field,
            Field::Model,
            "the caret is not on the last cell"
        );
        let save = hits(&view, 80, 24)
            .into_iter()
            .find(|press| press.act == Act::Save)
            .expect("`Enter lưu` is a button");
        assert_eq!(
            cells(
                &lines(&view, 80, 24)[save.row as usize],
                save.column,
                save.width
            ),
            "Enter lưu"
        );

        // The button is the promise: it submits from wherever the caret is,
        // where the bare key would only have walked on to the next cell.
        let action = panel.press(save.act);
        assert!(matches!(action, Some(Action::Add { .. })), "{action:?}");
        assert_eq!(
            panel.view().mode,
            Mode::List,
            "the form closed on the way out"
        );
        assert!(
            panel.view().rows.iter().any(|row| row.id == "glm"),
            "the new profile is in the list"
        );

        // `Esc quay lại` drops the draft and puts the list back.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "draft");
        let view = panel.view();
        let back = hits(&view, 80, 24)
            .into_iter()
            .find(|press| press.act == Act::Key(KeyCode::Esc))
            .expect("`Esc quay lại` is a button");
        assert_eq!(
            cells(
                &lines(&view, 80, 24)[back.row as usize],
                back.column,
                back.width
            ),
            "Esc quay lại"
        );
        assert_eq!(panel.press(back.act), None);
        assert_eq!(panel.view().mode, Mode::List, "back to the list");
        assert!(panel.view().form.id.is_empty(), "the draft went with it");
    }

    /// A press on a cell of the form puts the caret in it, and a press on the
    /// thinking cell turns the ring: that cell holds words, not text.
    #[test]
    fn a_press_on_a_cell_of_the_form_focuses_it_and_the_ring_turns() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        let view = panel.view();
        let presses = hits(&view, 80, 24);
        let fields: Vec<Field> = presses
            .iter()
            .filter_map(|press| match press.act {
                Act::Focus(field) => Some(field),
                _ => None,
            })
            .collect();
        assert_eq!(
            fields,
            Field::ALL.to_vec(),
            "every cell is a target, in order"
        );
        // Four of the five rows hold one cell, and a row with one cell answers as
        // a row: a reader pointing at the name of a field means the field.
        for press in presses.iter().filter(|press| {
            matches!(
                press.act,
                Act::Focus(Field::Id | Field::Model | Field::BaseUrl | Field::ApiKeyEnv)
            )
        }) {
            assert_eq!(press.column, 0, "the row is the target, not a word on it");
            assert_eq!(press.width, 80, "the whole row answers");
        }

        // The last row holds three answers, so each answers for its own cells:
        // three targets, left to right, covering the rest of the row between them
        // and never each other.
        let counted: Vec<Press> = presses
            .iter()
            .filter(|press| {
                matches!(
                    press.act,
                    Act::Focus(Field::Context | Field::Output | Field::Thinking)
                )
            })
            .copied()
            .collect();
        assert_eq!(counted.len(), 3, "one cell each: {counted:?}");
        for pair in counted.windows(2) {
            assert!(
                pair[0].column + pair[0].width <= pair[1].column,
                "the cells do not overlap: {pair:?}"
            );
        }
        let last = counted[counted.len() - 1];
        assert_eq!(
            last.row, counted[0].row,
            "one row of three cells, not three rows"
        );
        assert!(
            last.column + last.width <= 80,
            "and every one of them ends inside the dock: {last:?}"
        );
        let row = &lines(&view, 80, 24)[counted[0].row as usize];
        let words: Vec<String> = counted
            .iter()
            .map(|press| cells(row, press.column, press.width))
            .collect();
        assert_eq!(
            words,
            vec![
                "in: ".to_string(),
                "out: ".to_string(),
                "thinking: off".to_string(),
            ],
            "one row, three named cells"
        );

        // A press on `base url` takes the caret there without walking through
        // the cells in between.
        let base = presses
            .iter()
            .find(|press| press.act == Act::Focus(Field::BaseUrl))
            .expect("the base url cell is a target")
            .act;
        panel.press(base);
        assert_eq!(panel.view().form.field, Field::BaseUrl);

        // The thinking cell is a ring of four words: one press per step, and the
        // caret stays in the cell it turned.
        let thinking = presses
            .iter()
            .find(|press| press.act == Act::Focus(Field::Thinking))
            .expect("the thinking cell is a target")
            .act;
        panel.press(thinking);
        assert_eq!(
            panel.view().form.field,
            Field::Thinking,
            "the caret lands in it"
        );
        assert_eq!(panel.view().form.thinking, Thinking::Low, "off → low");
        for wanted in [Thinking::Medium, Thinking::High, Thinking::Off] {
            panel.press(thinking);
            assert_eq!(panel.view().form.thinking, wanted);
        }

        // Outside the form a cell is not a press: the list has rows, not cells.
        let mut listing = sample();
        assert_eq!(listing.press(Act::Focus(Field::Id)), None);
        assert_eq!(listing.view().form.field, Field::Id, "and nothing moved");
    }

    /// A pointer on a button tints that button and nothing else: the ` · `
    /// between two buttons keeps its own colours, and a pointer over nothing
    /// leaves every row exactly as it was.
    #[test]
    fn a_hovered_button_is_tinted_without_its_separators() {
        let view = sample().view();
        let presses = hits(&view, 80, 24);
        let enter = presses
            .iter()
            .position(|press| press.act == Act::Key(KeyCode::Enter))
            .expect("`Enter` is a button");
        let hint = presses[enter];
        let tint = crate::mouse::hover_style()
            .bg
            .expect("the tint is a background");
        let plain = lines(&view, 80, 24);
        assert_eq!(
            lines_hovered(&view, 80, 24, None),
            plain,
            "no pointer, no tint"
        );

        let lit = lines_hovered(&view, 80, 24, Some(enter));
        for (at, (before, after)) in plain.iter().zip(&lit).enumerate() {
            if at as u16 != hint.row {
                assert_eq!(before, after, "row {at} moved under the pointer");
            }
        }
        let foot = &lit[hint.row as usize];
        assert_eq!(
            tinted(foot, tint),
            (hint.column, hint.width),
            "the button is one run, and the dots are not in it"
        );
        assert_eq!(
            cells(foot, hint.column, hint.width),
            "Enter áp dụng và lưu",
            "the tinted cells are the words"
        );
        // The keys beside it are untouched: the tint is on one button, and the
        // dots that separate it from its neighbours keep their own colours.
        assert_eq!(cells(foot, hint.column - 2, 1), "·", "the dot is outside");
        assert_eq!(
            cells(foot, hint.column - 1, 1),
            " ",
            "and so is the space after it"
        );
        assert_eq!(
            cells(foot, hint.column + hint.width, 1),
            " ",
            "and the space of the next separator"
        );
        assert_eq!(
            tinted(&lines(&view, 80, 24)[hint.row as usize], tint),
            (80, 0),
            "the row's fill is not part of the button either"
        );
    }

    /// At a sliver, a narrow dock and a wide one: every row is exactly the width
    /// it was handed, and every target lies on a row inside the frame.
    #[test]
    fn every_row_fills_the_width_and_every_target_stays_inside() {
        for width in [20u16, 40, 80] {
            for form in [false, true] {
                for height in [6u16, 12] {
                    let mut panel = sample();
                    if form {
                        panel.key(KeyCode::Char('a'));
                    }
                    let view = panel.view();
                    let drawn = lines(&view, width, height);
                    assert!(!drawn.is_empty(), "width {width}, height {height}");
                    assert!(drawn.len() <= height as usize, "width {width}");
                    for row in &drawn {
                        assert_eq!(
                            width_of_line(row),
                            width as usize,
                            "width {width}, form {form}: {:?}",
                            shown(row)
                        );
                    }
                    for press in hits(&view, width, height) {
                        assert!(
                            press.row < drawn.len() as u16,
                            "width {width}, form {form}: {press:?} is below the dock"
                        );
                        assert!(
                            u32::from(press.column) + u32::from(press.width) <= u32::from(width),
                            "width {width}, form {form}: {press:?} runs past the dock"
                        );
                        let words = cells(&drawn[press.row as usize], press.column, press.width);
                        assert!(
                            !words.trim().is_empty(),
                            "width {width}, form {form}: {press:?} names nothing"
                        );
                    }
                }
            }
        }
    }

    /// The chosen row is a band across the inside of the frame: the background
    /// runs to the right edge at every width instead of stopping where the words
    /// stop, and no other row carries one.
    #[test]
    fn the_chosen_row_is_a_band_across_the_dock() {
        for width in [20u16, 40, 80] {
            let view = sample().view();
            let drawn = lines(&view, width, 12);
            let marked: Vec<usize> = drawn
                .iter()
                .enumerate()
                .filter(|(_, line)| line.spans.iter().any(|span| span.style.bg.is_some()))
                .map(|(at, _)| at)
                .collect();
            assert_eq!(marked.len(), 1, "one row, one band, at {width}");
            let at = marked[0];
            assert!(
                shown(&drawn[at]).starts_with("› "),
                "the band is on the chosen row: {:?}",
                shown(&drawn[at])
            );
            assert_eq!(
                band(&drawn[at]),
                width as usize,
                "the band runs the whole width at {width}: {:?}",
                shown(&drawn[at])
            );
            // And it is the row `rows_at` calls chosen, so the band and the click
            // target are the same row.
            let targets = rows_at(&view, width, 12, 0);
            assert!(
                targets
                    .iter()
                    .any(|(row, hit)| *row as usize == at && *hit == Hit::Row(view.selected)),
                "{targets:?} at {at}"
            );
        }

        // A row the reader has not chosen carries no background at all — the
        // `•` of the profile running now is a mark, not a band.
        let mut panel = sample();
        panel.key(KeyCode::Char('k'));
        let view = panel.view();
        assert_eq!(view.rows[view.selected].id, "opus");
        let drawn = lines(&view, 80, 12);
        let current = drawn
            .iter()
            .find(|line| shown(line).starts_with("• "))
            .expect("the running profile is marked");
        assert_eq!(band(current), 0);
        assert!(
            shown(current).contains("gpt"),
            "the mark is on the profile this session runs: {:?}",
            shown(current)
        );
    }

    /// The pointer says what the keys say, one gesture at a time: a click chooses,
    /// the next click on the same row applies and saves, and a click anywhere else
    /// in the dock chooses nothing.
    #[test]
    fn one_click_chooses_and_a_second_click_on_the_same_row_applies() {
        let top = 5u16;
        let mut panel = sample();
        let view = panel.view();
        assert_eq!(view.selected, 1, "the panel opens on the running profile");
        let targets = rows_at(&view, 40, 12, top);
        assert_eq!(targets[2], (top + 3 + 2, Hit::Row(2)));

        // One click on another row chooses it and applies nothing.
        assert_eq!(panel.click(targets[2].0, &targets), Some(Click::Select(2)));
        assert_eq!(panel.view().selected, 2);
        // The second click on that row is `Enter`: run it, and save it.
        assert_eq!(
            panel.click(targets[2].0, &targets),
            Some(Click::Apply {
                id: "sonnet".to_string(),
                thinking: Thinking::Low,
            })
        );
        assert_eq!(panel.view().selected, 2, "and the row stays chosen");
        // A third click is a third click: the pair was spent on the second one.
        assert_eq!(
            panel.click(targets[2].0, &targets),
            Some(Click::Apply {
                id: "sonnet".to_string(),
                thinking: Thinking::Low,
            })
        );

        // Moving to another row starts a new pair, so its first click only
        // chooses.
        assert_eq!(panel.click(targets[0].0, &targets), Some(Click::Select(0)));
        assert_eq!(panel.view().selected, 0);

        // The row the panel opened on is not applied by the first click on it:
        // the pair is two clicks, not "the row that was already chosen".
        let mut fresh = sample();
        let targets = rows_at(&fresh.view(), 40, 12, top);
        assert_eq!(fresh.click(targets[1].0, &targets), Some(Click::Select(1)));
        assert_eq!(
            fresh.click(targets[1].0, &targets),
            Some(Click::Apply {
                id: "gpt".to_string(),
                thinking: Thinking::Off,
            })
        );

        // A key between the two clicks is the reader changing their mind.
        let mut pressed = sample();
        let targets = rows_at(&pressed.view(), 40, 12, top);
        assert_eq!(
            pressed.click(targets[2].0, &targets),
            Some(Click::Select(2))
        );
        pressed.key(KeyCode::Char('k'));
        assert_eq!(
            pressed.click(targets[2].0, &targets),
            Some(Click::Select(2)),
            "the keyboard broke the pair"
        );

        // A click that names no row of the list does nothing: the title, the
        // blank rows, the foot, and a stale target from a longer list.
        let mut panel = sample();
        let targets = rows_at(&panel.view(), 40, 12, top);
        assert_eq!(panel.click(top, &targets), None, "the title is not a row");
        assert_eq!(panel.click(top + 2, &targets), None, "nor a blank row");
        assert_eq!(panel.click(top + 3, &[(top + 3, Hit::Row(9))]), None);
        assert_eq!(panel.view().selected, 1, "and none of them changed it");
    }

    /// The line at the foot of the list is a click target like any other, and it
    /// answers the click the way `a` answers the key: the caller opens the form.
    #[test]
    fn the_add_line_at_the_foot_opens_the_form() {
        for panel in [sample(), many(0)] {
            let mut panel = panel;
            let view = panel.view();
            let drawn = lines(&view, 40, 12);
            let targets = rows_at(&view, 40, 12, 0);
            let (row, hit) = *targets.last().expect("the add line is a target");
            assert_eq!(hit, Hit::Add);
            assert_eq!(shown(&drawn[row as usize]), add_row(Lang::Vi));

            // One click asks for the form; the panel keeps its list until the
            // caller opens it, so the answer and the asking are the same shape
            // as every other ask.
            assert_eq!(panel.click(row, &targets), Some(Click::Add));
            assert_eq!(panel.view().mode, Mode::List);
            panel.open_form();
            assert_eq!(panel.view().mode, Mode::Add);
            // The form is not a list of models: no targets while it is open.
            assert!(rows_at(&panel.view(), 40, 12, 0).is_empty());
            assert_eq!(panel.key(KeyCode::Esc), None);
        }

        // The line keeps the last row of the body however far the list scrolled,
        // so it is always where it was last seen.
        let mut panel = many(40);
        for _ in 0..39 {
            panel.key(KeyCode::Char('j'));
        }
        let view = panel.view();
        let drawn = lines(&view, 40, 12);
        let targets = rows_at(&view, 40, 12, 0);
        let (row, hit) = *targets.last().expect("the add line is a target");
        assert_eq!(hit, Hit::Add);
        assert_eq!(shown(&drawn[row as usize]), add_row(Lang::Vi));
        let body = plan(12, false, false);
        assert_eq!(
            row as usize,
            body_top(&view, body) + body.body - 1,
            "the last row of the body"
        );
        // Above it is the row the reader is looking at, not the first one.
        let above = targets[targets.len() - 2];
        assert_eq!(above.1, Hit::Row(39));
    }

    /// (7) `rows_at` names exactly the frame rows `lines` drew the list in.
    #[test]
    fn rows_at_names_the_model_rows_of_the_frame() {
        let top = 5u16;
        let view = sample().view();
        let (width, height) = (40u16, 12u16);
        let drawn = lines(&view, width, height);
        let targets = rows_at(&view, width, height, top);
        assert_eq!(
            targets.len(),
            view.rows.len() + 1,
            "every row is a target, and so is the line that adds one"
        );
        assert_eq!(
            targets[0],
            (top + 3, Hit::Row(0)),
            "the list starts under the title and its blank line"
        );
        for (screen, hit) in &targets {
            let at = (*screen - top) as usize;
            let text = shown(&drawn[at]);
            match hit {
                Hit::Row(index) => assert!(
                    text.contains(&view.rows[*index].id),
                    "frame row {screen} is {text:?}, not row {index}"
                ),
                Hit::Add => assert_eq!(text, add_row(Lang::Vi), "frame row {screen}"),
            }
        }
        // The chosen row is the one with the marker, and it is the only one.
        let marked = targets
            .iter()
            .filter(|(screen, _)| shown(&drawn[(*screen - top) as usize]).starts_with('›'))
            .map(|(_, hit)| *hit)
            .collect::<Vec<_>>();
        assert_eq!(marked, vec![Hit::Row(view.selected)]);

        // A list longer than the dock scrolls, and the targets follow it: the last
        // row is on screen and named, and the first one is not.
        let mut panel = many(20);
        for _ in 0..19 {
            panel.key(KeyCode::Char('j'));
        }
        let view = panel.view();
        assert_eq!(view.selected, 19);
        let drawn = lines(&view, width, 12);
        let targets = rows_at(&view, width, 12, top);
        let named: Vec<Hit> = targets.iter().map(|(_, hit)| *hit).collect();
        assert!(
            named.contains(&Hit::Row(19)),
            "the chosen row is on screen: {named:?}"
        );
        assert!(
            !named.contains(&Hit::Row(0)),
            "and the first row has scrolled away: {named:?}"
        );
        assert!(
            targets
                .iter()
                .filter(|(_, hit)| matches!(hit, Hit::Row(_)))
                .all(|(screen, hit)| {
                    let Hit::Row(index) = hit else { return false };
                    shown(&drawn[(*screen - top) as usize]).contains(&view.rows[*index].id)
                }),
            "every scrolled row still names its own model"
        );

        // The form is not a list of models: no targets while it is open.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        let view = panel.view();
        let drawn = lines(&view, width, 12);
        assert!(rows_at(&view, width, 12, top).is_empty());
        assert!(drawn
            .iter()
            .map(shown)
            .any(|text| text == lang::model::FORM_ADD.of(Lang::Vi)));

        // A dock with no room for the list answers with nothing rather than a row
        // it did not draw.
        assert!(rows_at(&sample().view(), 40, 2, top).is_empty());
    }

    /// A fresh list keeps the reader where they were, by id.
    #[test]
    fn an_answer_keeps_the_chosen_row_and_clears_the_note() {
        let mut panel = sample();
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.view().rows[panel.view().selected].id, "sonnet");
        panel.set_models(
            vec![
                Model {
                    id: "opus".to_string(),
                    model: "claude-opus-4".to_string(),
                    base_url: String::new(),
                    api_key_env: String::new(),
                    context: None,
                    output: None,
                    thinking: Thinking::Off,
                },
                Model {
                    id: "sonnet".to_string(),
                    model: "claude-sonnet-4".to_string(),
                    base_url: String::new(),
                    api_key_env: String::new(),
                    context: Some(128_000),
                    output: Some(8_000),
                    thinking: Thinking::Off,
                },
            ],
            "opus",
        );
        let view = panel.view();
        assert_eq!(view.rows[view.selected].id, "sonnet");
        assert_eq!(view.rows[view.selected].context, Some(128_000));
        assert_eq!(
            view.rows[view.selected].output,
            Some(8_000),
            "the cap the answer states is on the row too"
        );
        assert!(view.rows[0].current, "the answer moves the session's mark");
        assert_eq!(view.note, None);

        // A chosen row the answer no longer holds falls back to the session's own
        // profile rather than to the top.
        panel.set_models(
            vec![Model {
                id: "opus".to_string(),
                model: "claude-opus-4".to_string(),
                base_url: String::new(),
                api_key_env: String::new(),
                context: None,
                output: None,
                thinking: Thinking::Off,
            }],
            "opus",
        );
        let view = panel.view();
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.selected, 0);

        // An empty answer says why it is empty, and `Enter` has nothing to act on:
        // a list with no rows cannot apply one.
        let mut panel = sample();
        panel.set_models(Vec::new(), "");
        assert_eq!(panel.view().note.as_deref(), Some(no_match(Lang::Vi)));
        assert_eq!(panel.key(KeyCode::Enter), None);
        assert_eq!(panel.key(KeyCode::Char('s')), None);
        assert_eq!(panel.key(KeyCode::Char('t')), None);
        // The keys that do not need a row still work, `a` among them.
        assert_eq!(panel.key(KeyCode::Char('a')), None);
        assert_eq!(panel.view().mode, Mode::Add);
        assert_eq!(panel.view().note, None, "the form is not an empty list");
    }

    /// A count is written back the way it was typed, and a row with no count says
    /// so instead of saying nothing.
    #[test]
    fn a_count_reads_back_as_a_reader_would_type_it() {
        for (tokens, label) in [
            (128_000, "128k"),
            (1_000_000, "1m"),
            (200_000, "200k"),
            (131_072, "131072"),
            (1_500_000, "1500k"),
        ] {
            assert_eq!(token_label(tokens), label, "{tokens} is drawn as {label}");
        }

        // Every row says all four things, and a row without a count says `in —`
        // rather than leaving a hole where a number belongs.
        let drawn = lines(&sample().view(), 80, 12);
        let gpt = drawn
            .iter()
            .map(shown)
            .find(|line| line.contains("gpt-5"))
            .expect("the row is drawn");
        assert!(
            gpt.contains("in —") && gpt.contains("out —"),
            "both counts, and a dash for each the profile does not state: {gpt}"
        );
        assert!(
            !gpt.contains("["),
            "no bracket for a profile that is off: {gpt}"
        );
        let opus = drawn
            .iter()
            .map(shown)
            .find(|line| line.contains("claude-opus-4"))
            .expect("the row is drawn");
        assert!(
            opus.contains("in 200k") && opus.contains("out 20k") && opus.contains("[high]"),
            "{opus}"
        );
    }

    /// `e` fills the form from the chosen row, every cell of it: the reader edits
    /// a profile rather than retyping one.
    #[test]
    fn e_opens_the_form_over_the_chosen_rows_own_values() {
        let mut panel = sample();
        assert_eq!(panel.key(KeyCode::Char('e')), None);
        let view = panel.view();
        assert_eq!(view.mode, Mode::Edit);
        assert_eq!(view.form.id, "gpt");
        assert_eq!(view.form.model, "gpt-5");
        assert_eq!(view.form.base_url, "https://api.openai.com/v1");
        assert_eq!(view.form.api_key_env, "OPENAI_API_KEY");
        assert_eq!(
            view.form.context, "",
            "a profile that states no window leaves the cell empty"
        );
        assert_eq!(view.form.thinking, Thinking::Off);
        assert_eq!(
            view.form.original.as_deref(),
            Some("gpt"),
            "the row the write goes over"
        );
        let drawn = lines(&view, 80, 12).iter().map(shown).collect::<Vec<_>>();
        assert!(
            drawn
                .iter()
                .any(|line| line.contains(lang::model::FORM_EDIT.of(Lang::Vi))),
            "the form says which one it is: {drawn:?}"
        );

        // A row that states a window writes it the way the cell reads it back,
        // and the effort it states comes along.
        let mut panel = sample();
        panel.key(KeyCode::Char('k'));
        assert_eq!(panel.view().rows[panel.view().selected].id, "opus");
        panel.key(KeyCode::Char('e'));
        let view = panel.view();
        assert_eq!(view.form.context, "200k");
        assert_eq!(view.form.thinking, Thinking::High);
        assert_eq!(view.form.api_key_env, "ANTHROPIC_API_KEY");

        // Submitting is the same `Enter`, and the action says which table it
        // writes over and what the row looks like afterwards.
        let mut panel = sample();
        panel.key(KeyCode::Char('e'));
        walk_to(&mut panel, Field::Model);
        for _ in 0.."gpt-5".len() {
            panel.key(KeyCode::Backspace);
        }
        typed(&mut panel, "gpt-5-mini");
        while panel.view().form.field != Field::Thinking {
            panel.key(KeyCode::Tab);
        }
        assert_eq!(
            panel.key(KeyCode::Enter),
            Some(Action::Update {
                id: "gpt".to_string(),
                original: "gpt".to_string(),
                model: "gpt-5-mini".to_string(),
                base_url: "https://api.openai.com/v1".to_string(),
                api_key_env: "OPENAI_API_KEY".to_string(),
                context: String::new(),
                output: String::new(),
                thinking: Thinking::Off,
            })
        );
        let view = panel.view();
        assert_eq!(view.mode, Mode::List, "the form closes on the way out");
        assert!(
            view.rows.iter().any(|row| row.model == "gpt-5-mini"),
            "the row shows what was saved before the caller answers: {:?}",
            view.rows
        );

        // The id cell is a value like the others, so an edit can rename the table
        // — and an id another profile already holds is refused in place.
        let mut panel = sample();
        panel.key(KeyCode::Char('e'));
        for _ in 0.."gpt".len() {
            panel.key(KeyCode::Backspace);
        }
        typed(&mut panel, "opus");
        while panel.view().form.field != Field::Thinking {
            panel.key(KeyCode::Tab);
        }
        assert_eq!(panel.key(KeyCode::Enter), None, "the id is taken");
        let view = panel.view();
        assert_eq!(view.mode, Mode::Edit, "a refusal keeps the form");
        assert!(
            view.note
                .as_ref()
                .is_some_and(|note| note.contains("đã có trong cấu hình")),
            "{:?}",
            view.note
        );
        // One `Tab` from the last cell wraps round to the id, which is where a
        // rename starts.
        panel.key(KeyCode::Tab);
        assert_eq!(panel.view().form.field, Field::Id);
        for _ in 0.."opus".len() {
            panel.key(KeyCode::Backspace);
        }
        typed(&mut panel, "gpt-next");
        while panel.view().form.field != Field::Thinking {
            panel.key(KeyCode::Tab);
        }
        assert!(
            matches!(
                panel.key(KeyCode::Enter),
                Some(Action::Update {
                    ref id,
                    ref original,
                    ..
                }) if id == "gpt-next" && original == "gpt"
            ),
            "a free id renames the table"
        );
        let view = panel.view();
        assert!(
            view.rows.iter().any(|row| row.id == "gpt-next"),
            "the row moves with the name: {:?}",
            view.rows
        );
    }

    /// `d` asks twice, and the row the note names is the row the second press
    /// deletes.
    #[test]
    fn d_asks_once_before_it_deletes() {
        let mut panel = sample();
        assert_eq!(panel.key(KeyCode::Char('d')), None);
        let view = panel.view();
        assert_eq!(view.note.as_deref(), Some("bấm d lần nữa để xoá gpt"));
        assert_eq!(view.rows.len(), 3, "the first press deletes nothing");
        let drawn = lines(&view, 80, 12).iter().map(shown).collect::<Vec<_>>();
        assert!(
            drawn.iter().any(|line| line == "bấm d lần nữa để xoá gpt"),
            "{drawn:?}"
        );
        assert_eq!(
            panel.key(KeyCode::Char('d')),
            Some(Action::Delete {
                id: "gpt".to_string()
            })
        );

        // Any other key spends the confirmation: the pair is one gesture, and a
        // move in between is the reader changing their mind.
        let mut panel = sample();
        panel.key(KeyCode::Char('d'));
        panel.key(KeyCode::Char('j'));
        assert_eq!(panel.view().note, None);
        assert_eq!(panel.key(KeyCode::Char('d')), None);
        assert_eq!(
            panel.view().note.as_deref(),
            Some("bấm d lần nữa để xoá sonnet"),
            "the note follows the row the keys are on"
        );
        assert_eq!(
            panel.key(KeyCode::Char('d')),
            Some(Action::Delete {
                id: "sonnet".to_string()
            })
        );

        // A profile that is the only one the config holds is refused, twice over:
        // pressing again is not a second confirmation of something impossible.
        let mut solo = many(1);
        assert_eq!(solo.key(KeyCode::Char('d')), None);
        let note = solo.view().note.clone().unwrap_or_default();
        assert!(
            note.contains("duy nhất") && note.contains("m0"),
            "the note says why: {note:?}"
        );
        assert_eq!(solo.key(KeyCode::Char('d')), None);
        assert_eq!(solo.view().rows.len(), 1, "the row is still there");
    }

    /// `Ctrl+F` is the one request that leaves the dock for the network, so it
    /// says it is waiting and hands the two cells that name the endpoint to the
    /// caller.
    #[test]
    fn the_fetch_asks_the_caller_for_the_endpoints_models() {
        let mut panel = sample();
        panel.key(KeyCode::Char('e'));
        assert_eq!(
            panel.fetch(),
            Some(Action::FetchModels {
                base_url: "https://api.openai.com/v1".to_string(),
                api_key_env: "OPENAI_API_KEY".to_string(),
            })
        );
        let view = panel.view();
        assert!(view.loading, "the form says it is waiting");
        assert!(!view.picking, "there is nothing to pick from yet");
        let drawn = lines(&view, 80, 12).iter().map(shown).collect::<Vec<_>>();
        assert!(
            drawn.iter().any(|line| line.contains(loading(Lang::Vi))),
            "{drawn:?}"
        );

        // An answer with nothing in it is the one line about why, and the form
        // the reader was typing into is untouched.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.fetch();
        panel.set_fetched(
            Vec::new(),
            Some("thiếu key: biến OPENAI_API_KEY chưa được đặt".to_string()),
        );
        let view = panel.view();
        assert!(!view.loading);
        assert!(!view.picking);
        assert_eq!(view.mode, Mode::Add, "a failed fetch keeps the form");
        assert!(
            view.note
                .as_ref()
                .is_some_and(|note| note.contains("chưa được đặt")),
            "{:?}",
            view.note
        );
    }

    /// Every cell of the form is a text field, so the letter that used to ask for
    /// the endpoint's list is typed into the cell the caret is in: `flash` and
    /// `fireworks` are model ids a reader spells here, and a form that ate the
    /// `f` could not be used to write either of them down.
    #[test]
    fn f_is_a_letter_the_form_types_like_any_other() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "fla");
        assert_eq!(
            panel.view().form.id,
            "fla",
            "the letters went into the cell"
        );

        // The letter is a letter and asks for nothing: no request left the dock,
        // no list is over the body, and the caret kept the cell it was in.
        assert_eq!(panel.key(KeyCode::Char('f')), None, "`f` is not a command");
        let view = panel.view();
        assert_eq!(
            view.form.id, "flaf",
            "the `f` landed at the end of the cell"
        );
        assert_eq!(view.form.field, Field::Id, "and the caret stayed put");
        assert!(!view.loading, "nothing was asked of the endpoint");
        assert!(!view.picking, "and no list opened over the form");

        // The cell a model id is written into is the one the letter matters most
        // in, and it types it like every other letter.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        walk_to(&mut panel, Field::Model);
        assert_eq!(panel.view().form.field, Field::Model);
        typed(&mut panel, "fireworks");
        let view = panel.view();
        assert_eq!(
            view.form.model, "fireworks",
            "a model id keeps every letter it has"
        );
        assert!(!view.loading, "and the id was not taken for a request");
    }

    /// A fetch is the surface's to ask for and the panel's to describe: the two
    /// cells that name the endpoint travel as values, trimmed, and the dock says
    /// it is waiting from the moment the request leaves.
    #[test]
    fn a_fetch_reads_the_two_cells_that_name_the_endpoint() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        walk_to(&mut panel, Field::BaseUrl);
        typed(&mut panel, "  https://api.example.test/v1 ");
        walk_to(&mut panel, Field::ApiKeyEnv);
        typed(&mut panel, " EXAMPLE_KEY ");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "glm-5");
        assert_eq!(
            panel.fetch(),
            Some(Action::FetchModels {
                base_url: "https://api.example.test/v1".to_string(),
                api_key_env: "EXAMPLE_KEY".to_string(),
            }),
            "the cells travel as values, without the spaces around them"
        );
        let view = panel.view();
        assert!(view.loading, "the dock says it is waiting");
        assert!(!view.picking, "there is nothing to pick until the answer");

        // The answer that was on screen goes with the new request: the list and
        // the note both described the endpoint this one is asking again.
        panel.set_fetched(
            vec![("glm-5".to_string(), None)],
            Some("thiếu key: biến EXAMPLE_KEY chưa được đặt".to_string()),
        );
        assert!(panel.view().picking, "the last answer is over the form");
        panel.fetch();
        let view = panel.view();
        assert!(!view.picking, "a new request closes the list it replaces");
        assert_eq!(view.fetched.len(), 0, "and the ids go with it");
        assert!(
            view.note.is_none(),
            "the last refusal went too: {:?}",
            view.note
        );
        assert!(view.loading, "and the dock is waiting on this one");
    }

    /// The ids the endpoint listed stand over the form's body, narrowed by the
    /// same filter, and choosing one fills the two cells it can answer for.
    #[test]
    fn a_fetched_id_fills_the_model_cell_and_its_window() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.set_fetched(
            vec![
                ("deepseek-chat".to_string(), Some(128_000)),
                ("deepseek-reasoner".to_string(), None),
            ],
            None,
        );
        let view = panel.view();
        assert!(view.picking, "a list with ids in it is open");
        assert_eq!(view.mode, Mode::Add, "over the form, not instead of it");
        assert_eq!(view.fetched.len(), 2);
        let drawn = lines(&view, 80, 24).iter().map(shown).collect::<Vec<_>>();
        assert!(
            drawn
                .iter()
                .any(|line| line.contains("deepseek-chat") && line.contains("in 128k")),
            "{drawn:?}"
        );

        // Every letter is a letter, and the filter is the list's own.
        typed(&mut panel, "reason");
        assert_eq!(panel.view().fetched.len(), 1);
        assert_eq!(panel.key(KeyCode::Enter), None);
        let view = panel.view();
        assert!(!view.picking, "choosing closes the list");
        assert_eq!(view.mode, Mode::Add, "and keeps the form");
        assert_eq!(view.form.model, "deepseek-reasoner");
        assert_eq!(
            view.form.context, "",
            "an id the endpoint gave no window for leaves the cell as it was"
        );

        // A row is a target of its own: one press is the choice, and the window
        // it came with is the window the cell now holds.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.set_fetched(vec![("deepseek-chat".to_string(), Some(128_000))], None);
        let view = panel.view();
        let row = hits(&view, 80, 24)
            .into_iter()
            .find(|press| matches!(press.act, Act::Pick(_)))
            .expect("a fetched id is a target");
        assert_eq!(panel.press(row.act), None);
        let view = panel.view();
        assert_eq!(view.form.model, "deepseek-chat");
        assert_eq!(view.form.context, "128k");

        // The row is a band under the pointer, the way a row of the list is.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.set_fetched(
            vec![
                ("deepseek-chat".to_string(), Some(128_000)),
                ("deepseek-reasoner".to_string(), None),
            ],
            None,
        );
        let view = panel.view();
        let presses = hits(&view, 80, 24);
        let at = presses
            .iter()
            .position(|press| press.act == Act::Pick(1))
            .expect("the second id is a target");
        let lit = lines_hovered(&view, 80, 24, Some(at));
        let tint = crate::mouse::hover_style()
            .bg
            .expect("the tint is a background");
        assert_eq!(
            tinted(&lit[presses[at].row as usize], tint),
            (0, 80),
            "the hover is the whole row, gutter and fill included"
        );

        // `Esc` closes the list and not the form: the reader was choosing a
        // value for a cell, not leaving the dock.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.set_fetched(vec![("deepseek-chat".to_string(), None)], None);
        assert_eq!(panel.key(KeyCode::Esc), None);
        let view = panel.view();
        assert!(!view.picking);
        assert_eq!(view.mode, Mode::Add);
        assert_eq!(view.form.model, "", "nothing was chosen");
    }

    /// The two buttons the list grew and the one the form grew are targets like
    /// the rest: the words on the row, one run of tint under the pointer, and a
    /// press that is the key they name.
    #[test]
    fn the_new_foot_buttons_answer_a_click_and_a_hover() {
        let view = sample().view();
        let presses = hits(&view, 80, 24);
        let drawn = lines(&view, 80, 24);
        let tint = crate::mouse::hover_style()
            .bg
            .expect("the tint is a background");
        for (code, words) in [(KeyCode::Char('e'), "e sửa"), (KeyCode::Char('d'), "d xoá")] {
            let at = presses
                .iter()
                .position(|press| press.act == Act::Key(code))
                .unwrap_or_else(|| panic!("no button answers {code:?}"));
            let press = presses[at];
            assert_eq!(
                cells(&drawn[press.row as usize], press.column, press.width),
                words
            );
            let lit = lines_hovered(&view, 80, 24, Some(at));
            assert_eq!(
                tinted(&lit[press.row as usize], tint),
                (press.column, press.width),
                "the hover covers the button and nothing beside it"
            );
        }

        // A press is the key, both of them.
        let mut panel = sample();
        panel.press(keyed(&presses, KeyCode::Char('e')).act);
        assert_eq!(panel.view().mode, Mode::Edit, "`e sửa` opens the edit form");
        let mut panel = sample();
        panel.press(keyed(&presses, KeyCode::Char('d')).act);
        assert!(
            panel
                .view()
                .note
                .as_deref()
                .is_some_and(|note| note.contains("lần nữa")),
            "`d xoá` asks before it deletes"
        );

        // And the form's fetch is one of its own, over the body rather than the
        // list's foot: the button spells the chord, because the chord is the only
        // thing that asks for the list without taking a letter from the cells.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        let view = panel.view();
        let fetch = hits(&view, 80, 24)
            .into_iter()
            .find(|press| press.act == Act::Fetch)
            .expect("`Ctrl+F tải /models` is a button");
        assert_eq!(
            cells(
                &lines(&view, 80, 24)[fetch.row as usize],
                fetch.column,
                fetch.width
            ),
            "Ctrl+F tải /models"
        );
        assert_eq!(
            panel.press(fetch.act),
            Some(Action::FetchModels {
                base_url: String::new(),
                api_key_env: String::new(),
            }),
            "a new profile has no endpoint yet, and the caller says so"
        );

        // The button names the form's own request, so outside the form it asks
        // for nothing: there are no two cells to read and no list to open.
        let mut listed = sample();
        assert_eq!(listed.press(Act::Fetch), None);
        assert!(!listed.view().loading, "no request left the list");
    }

    /// The row a form draws under `label`, as characters: the marker, the label
    /// column and the value, in the columns the frame painted them on.
    ///
    /// A row is found by its name rather than by its index, because the tests that
    /// follow are about what a reader sees: five rows, and one of them holds three
    /// answers.
    fn row_chars(drawn: &[Line<'static>], label: &str) -> Vec<char> {
        drawn
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .flat_map(|span| span.content.chars())
                    .collect::<Vec<char>>()
            })
            .find(|chars| {
                let rest: String = chars.iter().collect();
                let rest = rest.trim_start().trim_start_matches('›').trim_start();
                rest.starts_with(label)
            })
            .unwrap_or_else(|| {
                panic!(
                    "no row says {label:?}: {:?}",
                    drawn.iter().map(shown).collect::<Vec<_>>()
                )
            })
    }

    /// Where a needle starts on a row, counted in columns from the panel's first.
    fn at(chars: &[char], needle: &str) -> Option<usize> {
        let wanted: Vec<char> = needle.chars().collect();
        (0..chars.len()).find(|start| {
            start + wanted.len() <= chars.len() && chars[*start..start + wanted.len()] == wanted[..]
        })
    }

    /// The same row as one string, for the assertions that read words.
    fn row_text(chars: &[char]) -> String {
        chars.iter().collect()
    }

    /// The row of the frame a form draws under `label`, as a line: what a target's
    /// colours can be read off.
    fn row_labelled(drawn: &[Line<'static>], label: &str) -> Line<'static> {
        let wanted = row_chars(drawn, label);
        drawn
            .iter()
            .find(|line| {
                let chars: Vec<char> = line
                    .spans
                    .iter()
                    .flat_map(|span| span.content.chars())
                    .collect();
                chars == wanted
            })
            .expect("the row the chars came from")
            .clone()
    }

    /// A form filled in the way a reader fills one: every cell holds something, so
    /// every row of the layout has a value to place. The cells are reached by name
    /// rather than by a count of tabs, so the helper follows the rows wherever the
    /// form puts them.
    fn filled_form() -> Panel {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        walk_to(&mut panel, Field::BaseUrl);
        typed(&mut panel, "https://api.example.com/v1");
        walk_to(&mut panel, Field::ApiKeyEnv);
        typed(&mut panel, "GLM_API_KEY");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "glm-4.6");
        walk_to(&mut panel, Field::Context);
        typed(&mut panel, "200k");
        walk_to(&mut panel, Field::Output);
        typed(&mut panel, "20k");
        panel
    }

    /// Walk the ring until the caret is in `wanted`, from wherever it is.
    fn walk_to(panel: &mut Panel, wanted: Field) {
        for _ in 0..Field::ALL.len() {
            if panel.view().form.field == wanted {
                return;
            }
            panel.key(KeyCode::Tab);
        }
        assert_eq!(panel.view().form.field, wanted, "the ring never reached it");
    }

    /// The form is a table, not a column of labels: the five rows share one value
    /// column at every width the dock can be given, so an eye can run down the edge
    /// of it. The labels sit in a column of their own, and neither column moves when
    /// the dock is narrowed.
    #[test]
    fn the_forms_two_columns_line_up_at_every_width() {
        for width in [40u16, 72, 120] {
            let view = filled_form().view();
            let drawn = lines(&view, width, 24);
            let mut columns: Vec<(String, usize)> = Vec::new();
            for (label, value) in [
                ("id", "glm "),
                ("model", "glm-4.6"),
                // The URL is the longest value in the form, and the row it is on is
                // the one a narrow dock cuts first.
                ("base url", "https://api.example.com/v1"),
                ("api key", "GLM_API_KEY"),
                ("limits", "in: 200k"),
            ] {
                let chars = row_chars(&drawn, label);
                let column =
                    at(&chars, value).unwrap_or_else(|| panic!("{label} at {width}: no {value}"));
                columns.push((label.to_string(), column));
            }
            let first = columns[0].1;
            for (label, column) in &columns {
                assert_eq!(
                    *column, first,
                    "the {label} value does not start where the id does: {columns:?} at {width}"
                );
            }
            // The gutter the panel reserves on the left is one column, and the
            // marker, the label and the gap take the rest of what is in front.
            assert_eq!(
                first,
                VALUE_COLUMN + 1,
                "the shared value column at {width}"
            );
            // And the label column is the same width on every row: the longest name
            // in it is `base url`, and no value ever starts against it.
            for label in ["id", "model", "base url", "api key", "limits"] {
                let chars = row_chars(&drawn, label);
                assert_eq!(
                    at(&chars, label),
                    Some(MARK_COLUMN + 1),
                    "{label} sits in its own column, one gutter in: {:?}",
                    row_text(&chars)
                );
            }
        }
    }

    /// The cell the keys are going into is the one the frame lights: a row with one
    /// cell is a box from the value column to the edge of the dock, and the row of
    /// three lights the one cell the caret is in and leaves its neighbours alone.
    #[test]
    fn the_cell_the_keys_are_going_into_is_the_one_that_is_lit() {
        let mut panel = filled_form();
        walk_to(&mut panel, Field::Id);
        let view = panel.view();
        let drawn = lines(&view, 60, 24);
        let id = row_labelled(&drawn, "id");
        assert_eq!(
            tinted(&id, crate::SELECT_BG.color()),
            ((VALUE_COLUMN + 1) as u16, 60 - (VALUE_COLUMN + 1) as u16),
            "the cell the keys are going into is a box that runs to the edge: {:?}",
            id.spans
                .iter()
                .map(|span| (span.content.to_string(), span.style.bg))
                .collect::<Vec<_>>()
        );
        for label in ["model", "base url", "api key", "limits"] {
            assert_eq!(
                tinted(&row_labelled(&drawn, label), crate::SELECT_BG.color()),
                (60, 0),
                "{label} is a reading while the caret is elsewhere"
            );
        }

        // The row of three: the caret says which of them it is in, and one cell of
        // the row carries the band.
        let mut panel = filled_form();
        walk_to(&mut panel, Field::Thinking);
        let view = panel.view();
        let drawn = lines(&view, 60, 24);
        let limits = row_labelled(&drawn, "limits");
        let (start, wide) = tinted(&limits, crate::SELECT_BG.color());
        assert!(wide > 0, "one of the three cells is lit: {limits:?}");
        let lit = cells(&limits, start, wide);
        assert!(
            lit.contains("thinking:"),
            "and it is the cell the caret is in: {lit:?}"
        );
        // The other two are still on the row, unlit, with their own numbers.
        let text: String = limits
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("in: 200k"), "{text:?}");
        assert!(text.contains("out: 20k"), "{text:?}");

        // The caret is a column of the cell it is in: nothing else on the row has it.
        assert!(
            lit.ends_with('▏'),
            "the caret marks where a letter would land: {lit:?}"
        );
        assert_eq!(
            text.matches('▏').count(),
            1,
            "one caret on the row: {text:?}"
        );
    }

    /// The two token cells are one row and two answers: each takes the shorthand,
    /// each is its own cell for the keys, and what leaves the form is what was typed
    /// into each — this crate does not turn words into numbers.
    #[test]
    fn the_two_token_cells_share_a_row_and_keep_what_is_typed() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "glm-4.6");
        walk_to(&mut panel, Field::Context);
        typed(&mut panel, "300k");
        // `Enter` here is not the form's: it walks to the cell beside this one.
        panel.key(KeyCode::Enter);
        assert_eq!(panel.view().form.field, Field::Output);
        typed(&mut panel, "20k");
        let view = panel.view();
        assert_eq!(view.form.context, "300k", "the window cell keeps its text");
        assert_eq!(view.form.output, "20k", "and so does the cap");

        // One row, both cells.
        let drawn = lines(&view, 80, 24);
        let text = row_text(&row_chars(&drawn, "limits"));
        assert!(text.contains("in: 300k"), "{text:?}");
        assert!(text.contains("out: 20k"), "{text:?}");
        assert_eq!(
            drawn
                .iter()
                .map(shown)
                .filter(|line| line.contains("in:") && line.contains("out:"))
                .count(),
            1,
            "the window and the cap share one row: {:?}",
            drawn.iter().map(shown).collect::<Vec<_>>()
        );

        // Each cell is a press of its own, on the row they share.
        let presses = hits(&view, 80, 24);
        let context_cell = presses
            .iter()
            .find(|press| press.act == Act::Focus(Field::Context))
            .expect("the window cell is a target");
        let output_cell = presses
            .iter()
            .find(|press| press.act == Act::Focus(Field::Output))
            .expect("the cap cell is a target");
        assert_eq!(context_cell.row, output_cell.row, "one row, two targets");
        assert!(
            context_cell.column < output_cell.column,
            "the window is left of the cap: {context_cell:?} {output_cell:?}"
        );
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.press(output_cell.act);
        assert_eq!(
            panel.view().form.field,
            Field::Output,
            "a press lands in the cell it covered"
        );
        assert_eq!(
            panel.press(context_cell.act),
            None,
            "and the cell beside it is a press of its own"
        );
        assert_eq!(panel.view().form.field, Field::Context);

        // What leaves the form is the words, not a number invented here.
        let mut panel = filled_form();
        walk_to(&mut panel, Field::Thinking);
        match panel.key(KeyCode::Enter) {
            Some(Action::Add {
                context, output, ..
            }) => assert_eq!((context.as_str(), output.as_str()), ("200k", "20k")),
            other => panic!("the form's `Enter` did not leave as an add: {other:?}"),
        }
    }

    /// The key cell prints a variable's name as itself and stars out a key pasted
    /// into the same cell, says which of the two it holds, and submits the string it
    /// was given either way: the stars are the frame's, not the value's.
    #[test]
    fn a_pasted_key_is_starred_on_screen_and_sent_whole() {
        // The rule on its own: three shapes, and only one of them is hidden.
        assert_eq!(
            key_cell("MY_KEY"),
            ("MY_KEY".to_string(), KeyShape::Env),
            "a variable's name is not a secret"
        );
        assert_eq!(
            key_cell("sk-abc123"),
            ("*".repeat(9), KeyShape::Inline),
            "one star per character, so the caret lands where it would have"
        );
        assert_eq!(key_cell("  "), (String::new(), KeyShape::Empty));
        assert_eq!(
            key_cell("9lives"),
            ("9lives".to_string(), KeyShape::Env),
            "a name cannot start with a digit, and eight characters is the floor for \
             a key: what is neither is shown as it was typed"
        );

        // A name on screen: the cell says so and prints the name.
        let mut panel = filled_form();
        walk_to(&mut panel, Field::ApiKeyEnv);
        let view = panel.view();
        let text = row_text(&row_chars(&lines(&view, 80, 24), "api key"));
        assert!(text.contains("GLM_API_KEY"), "{text:?}");
        assert!(
            text.contains("dạng env"),
            "the cell says what it holds: {text:?}"
        );
        assert!(!text.contains('*'), "{text:?}");

        // A key in the same cell: starred on screen, and the cell says which shape
        // it is holding now.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        walk_to(&mut panel, Field::ApiKeyEnv);
        typed(&mut panel, "sk-abc123");
        let view = panel.view();
        assert_eq!(
            view.form.api_key_env, "sk-abc123",
            "the value is the key, whatever the frame does with it"
        );
        let chars = row_chars(&lines(&view, 80, 24), "api key");
        let text = row_text(&chars);
        assert!(
            text.contains("*********"),
            "the key is not on screen: {text:?}"
        );
        assert!(!text.contains("sk-abc123"), "{text:?}");
        assert!(text.contains("dạng key"), "{text:?}");
        // The caret lands one column past the last star, which is where it would
        // land in the key behind them.
        let stars = at(&chars, "*****").expect("the stars");
        let caret = at(&chars, "▏").expect("the cell the keys are going into keeps a caret");
        assert_eq!(
            caret,
            stars + 9,
            "one star per character, and the caret after them: {text:?}"
        );

        // And what leaves the form is the key itself: the stars were drawing.
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "glm-4.6");
        walk_to(&mut panel, Field::Thinking);
        match panel.key(KeyCode::Enter) {
            Some(Action::Add { api_key_env, .. }) => assert_eq!(
                api_key_env, "sk-abc123",
                "the value that leaves is the string that came in"
            ),
            other => panic!("the form's `Enter` did not leave as an add: {other:?}"),
        }
    }

    /// The form asks its endpoint by itself once the reader has stopped typing, and
    /// asks once: a keystroke restarts the wait, an endpoint already asked costs no
    /// second request, and a form that names half an endpoint asks for nothing.
    #[test]
    fn the_form_asks_once_the_typing_stops() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        walk_to(&mut panel, Field::BaseUrl);
        typed(&mut panel, "https://api.example.com/v1");
        // The base URL is there and the key is not: an empty key cell on a new form
        // cannot be told apart from a form that is not finished, so nothing is asked
        // and the reader has `Ctrl+F`.
        assert_eq!(
            panel.tick(Instant::now() + FETCH_DELAY * 4),
            None,
            "half an endpoint is not an endpoint"
        );

        // Typing: the wait restarts with every letter, and nothing leaves the dock
        // while the reader is still writing.
        walk_to(&mut panel, Field::ApiKeyEnv);
        for ch in "EXAMPLE_KEY".chars() {
            panel.key(KeyCode::Char(ch));
            assert_eq!(
                panel.tick(Instant::now() + FETCH_DELAY / 2),
                None,
                "a request while the reader is typing"
            );
        }
        // The last keystroke's wait is the one that asks, and it asks once.
        assert_eq!(
            panel.tick(Instant::now() + FETCH_DELAY * 4),
            Some(Action::FetchModels {
                base_url: "https://api.example.com/v1".to_string(),
                api_key_env: "EXAMPLE_KEY".to_string(),
            }),
            "one request, for the two cells that were typed"
        );
        assert!(panel.view().loading, "and the form says it is waiting");

        // The answer lands. The same endpoint is not asked again: a form left open
        // costs one request, not one per turn of the clock.
        panel.set_fetched(vec![("glm-4.6".to_string(), None)], None);
        for _ in 0..5 {
            assert_eq!(
                panel.tick(Instant::now() + FETCH_DELAY * 4),
                None,
                "the same endpoint, asked twice"
            );
        }

        // A different endpoint is a different question.
        panel.key(KeyCode::Char('x'));
        assert_eq!(
            panel.tick(Instant::now() + FETCH_DELAY * 4),
            Some(Action::FetchModels {
                base_url: "https://api.example.com/v1".to_string(),
                api_key_env: "EXAMPLE_KEYx".to_string(),
            })
        );

        // A profile whose key cell is empty and stayed empty needs no key: the form
        // an edit opens knows that, because it was filled from the profile.
        let mut panel = sample();
        panel.set_models(
            vec![Model {
                id: "local".to_string(),
                model: "qwen3".to_string(),
                base_url: "http://localhost:1234/v1".to_string(),
                api_key_env: String::new(),
                context: Some(8_192),
                output: None,
                thinking: Thinking::Off,
            }],
            "local",
        );
        panel.key(KeyCode::Char('e'));
        assert_eq!(
            panel.tick(Instant::now() + FETCH_DELAY * 4),
            Some(Action::FetchModels {
                base_url: "http://localhost:1234/v1".to_string(),
                api_key_env: String::new(),
            }),
            "a local endpoint is asked without a key"
        );

        // And `Ctrl+F` is still the way to ask again, whatever the clock thinks.
        let mut panel = filled_form();
        panel.set_fetched(vec![("glm-4.6".to_string(), None)], None);
        assert_eq!(
            panel.fetch(),
            Some(Action::FetchModels {
                base_url: "https://api.example.com/v1".to_string(),
                api_key_env: "GLM_API_KEY".to_string(),
            }),
            "the chord asks for the same two cells, by hand"
        );
    }

    /// An answer the form asked for itself is a suggestion and not a list: it stands
    /// under the cells, takes no keys, and the reader can still type in the cell they
    /// were in. `↑`/`↓` in the model cell walk it and `Enter` fills that cell — and a
    /// click on one of its rows is the same gesture.
    #[test]
    fn the_answer_the_form_asked_for_stands_under_the_cells() {
        let mut panel = filled_form();
        walk_to(&mut panel, Field::Output);
        assert!(
            panel.tick(Instant::now() + FETCH_DELAY * 4).is_some(),
            "the form asked, because it could"
        );
        panel.set_fetched(
            vec![
                ("glm-4.6".to_string(), Some(200_000)),
                ("glm-4.5-air".to_string(), None),
            ],
            None,
        );
        let view = panel.view();
        assert!(view.suggesting, "the ids stand under the cells");
        assert!(!view.picking, "and not over them");

        // The cells are still the cells, and the ids are beneath them: the row that
        // says `ctx 200k` is the first id, and it is below the row of three.
        let drawn = lines(&view, 80, 24).iter().map(shown).collect::<Vec<_>>();
        let cells_row = drawn
            .iter()
            .position(|line| line.contains("in: 200k"))
            .expect("the row of three is drawn");
        let first_id = drawn
            .iter()
            .position(|line| line.contains("glm-4.6  in"))
            .expect("the first id is drawn");
        assert!(
            first_id > cells_row,
            "the answer is under the cells, not over them: {drawn:?}"
        );

        // Every letter is still a letter in the cell the caret is in: the answer
        // took no keys.
        typed(&mut panel, "5");
        assert_eq!(panel.view().form.output, "20k5");

        // The model cell narrows the list it stands over: `glm-4.6` is the only id
        // that says `glm-4.6`, so the arrows have one place to go.
        walk_to(&mut panel, Field::Model);
        assert_eq!(
            panel.view().fetched.len(),
            1,
            "one id says what the cell does"
        );
        // Emptied, the cell shows both again and the arrows walk them.
        for _ in 0.."glm-4.6".len() {
            panel.key(KeyCode::Backspace);
        }
        assert_eq!(panel.view().fetched.len(), 2);
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().picked, 1, "the marker moved down the list");
        assert_eq!(panel.key(KeyCode::Enter), None);
        let view = panel.view();
        assert_eq!(view.form.model, "glm-4.5-air", "`Enter` filled the cell");
        assert!(!view.suggesting, "and the list went with the choice");
        assert_eq!(
            view.form.context, "200k",
            "the window the reader typed is theirs, and this id stated none"
        );

        // A row of the list is a press of its own.
        let mut panel = filled_form();
        panel.tick(Instant::now() + FETCH_DELAY * 4);
        panel.set_fetched(
            vec![
                ("glm-4.6".to_string(), Some(200_000)),
                ("glm-4.5-air".to_string(), None),
            ],
            None,
        );
        let view = panel.view();
        let row = hits(&view, 80, 24)
            .into_iter()
            .find(|press| matches!(press.act, Act::Pick(_)))
            .expect("a suggestion is a target");
        assert_eq!(panel.press(row.act), None);
        assert_eq!(panel.view().form.model, "glm-4.6");
        assert_eq!(
            panel.view().form.context,
            "200k",
            "a window the reader typed is not overwritten by the listing"
        );
    }

    /// A fetch that fails is one short line in the form, the cells are exactly what
    /// the reader typed, and typing carries on: a model id can always be written by
    /// hand, and an endpoint that does not list what it serves is not a reason to
    /// stop.
    #[test]
    fn a_failed_fetch_is_one_line_and_keeps_the_typing() {
        let mut panel = filled_form();
        panel.tick(Instant::now() + FETCH_DELAY * 4);
        panel.set_fetched(
            Vec::new(),
            Some("tải /models quá 8s không xong: endpoint không trả lời".to_string()),
        );
        let view = panel.view();
        assert!(!view.loading, "the form stopped waiting");
        assert!(!view.picking && !view.suggesting, "and there is no list");
        assert_eq!(
            view.form.base_url, "https://api.example.com/v1",
            "the endpoint the reader typed is still there"
        );
        assert_eq!(view.form.api_key_env, "GLM_API_KEY");
        let drawn = lines(&view, 80, 24).iter().map(shown).collect::<Vec<_>>();
        let complained = drawn
            .iter()
            .filter(|line| line.contains("endpoint không trả lời"))
            .count();
        assert_eq!(complained, 1, "one line, not a paragraph: {drawn:?}");

        // Typing into the cell the caret is in still works, and a model id is still
        // a word a reader can write: the letters land at the end of what is there.
        walk_to(&mut panel, Field::Model);
        typed(&mut panel, "-x");
        assert_eq!(panel.view().form.model, "glm-4.6-x");
        // And `Esc` is still the way out of the form.
        panel.key(KeyCode::Esc);
        assert_eq!(panel.view().mode, Mode::List);
    }

    /// The row of the form a label stands on, as drawn: the marker first, then the
    /// row's own name in the column every row shares.
    fn row_of(drawn: &[String], label: &str) -> usize {
        drawn
            .iter()
            .position(|line| {
                let rest = line.trim_start();
                let rest = rest.strip_prefix('›').unwrap_or(rest).trim_start();
                rest.starts_with(label)
            })
            .unwrap_or_else(|| panic!("no row says {label:?}: {drawn:?}"))
    }

    /// The dock's own name, and the two names of its form, are the language's: the
    /// list, the form that adds a profile and the form that writes over one all say
    /// what they are in the words the reader chose.
    #[test]
    fn the_docks_name_and_the_forms_two_names_follow_the_language() {
        // The words themselves.
        assert_eq!(title(Lang::En), "Select Model");
        assert_eq!(title(Lang::Vi), "Chọn model");
        assert_eq!(lang::model::FORM_ADD.of(Lang::En), "Add model");
        assert_eq!(lang::model::FORM_ADD.of(Lang::Vi), "Thêm model");
        assert_eq!(lang::model::FORM_EDIT.of(Lang::En), "Edit model");
        assert_eq!(lang::model::FORM_EDIT.of(Lang::Vi), "Sửa model");

        // The list says the first of them on its own first row, in either
        // language: `/lang` changes a dock that is already open.
        let mut panel = sample();
        assert_eq!(shown(&lines(&panel.view(), 80, 24)[0]), title(Lang::Vi));
        panel.set_lang(Lang::En);
        assert_eq!(shown(&lines(&panel.view(), 80, 24)[0]), "Select Model");

        // The form says the other two, one for adding and one for editing.
        panel.key(KeyCode::Char('a'));
        let drawn: Vec<String> = lines(&panel.view(), 80, 24).iter().map(shown).collect();
        assert!(drawn.iter().any(|line| line == "Add model"), "{drawn:?}");
        panel.key(KeyCode::Esc);
        panel.key(KeyCode::Char('e'));
        let drawn: Vec<String> = lines(&panel.view(), 80, 24).iter().map(shown).collect();
        assert!(drawn.iter().any(|line| line == "Edit model"), "{drawn:?}");

        // And the same two forms in Vietnamese.
        panel.set_lang(Lang::Vi);
        let drawn: Vec<String> = lines(&panel.view(), 80, 24).iter().map(shown).collect();
        assert!(drawn.iter().any(|line| line == "Sửa model"), "{drawn:?}");
        panel.key(KeyCode::Esc);
        panel.key(KeyCode::Char('a'));
        let drawn: Vec<String> = lines(&panel.view(), 80, 24).iter().map(shown).collect();
        assert!(drawn.iter().any(|line| line == "Thêm model"), "{drawn:?}");
    }

    /// The form is filled in the order a profile is: the id, the endpoint it talks
    /// to, the key that endpoint asks for, the model it lists, and the row of three
    /// limits under them. The page, the ring `Tab` walks, the arrows and the press
    /// targets are one order, so what a reader reads down the left column is what
    /// the keyboard walks down.
    #[test]
    fn the_form_lists_its_cells_in_the_order_a_profile_is_filled_in() {
        // The page and the ring.
        let page: Vec<Vec<Field>> = ROWS.iter().map(|row| row.to_vec()).collect();
        assert_eq!(
            page,
            vec![
                vec![Field::Id],
                vec![Field::BaseUrl],
                vec![Field::ApiKeyEnv],
                vec![Field::Model],
                vec![Field::Context, Field::Output, Field::Thinking],
            ]
        );
        assert_eq!(Field::ALL.to_vec(), page.concat(), "the page is the ring");

        // Drawn: five rows, and the left column names them in that order.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        let drawn: Vec<String> = lines(&panel.view(), 80, 24).iter().map(shown).collect();
        let order: Vec<usize> = ["id", "base url", "api key", "model", "limits"]
            .iter()
            .map(|label| row_of(&drawn, label))
            .collect();
        assert!(
            order.windows(2).all(|pair| pair[0] < pair[1]),
            "the rows run down the frame in this order: {order:?} in {drawn:?}"
        );

        // `Tab` walks the same order, and round: seven cells, five rows.
        let mut walked = vec![panel.view().form.field];
        for _ in 1..Field::ALL.len() {
            panel.key(KeyCode::Tab);
            walked.push(panel.view().form.field);
        }
        assert_eq!(walked, Field::ALL.to_vec(), "one ring, in this order");

        // The arrows walk it too. The endpoint cell keeps them for its own list of
        // saved URLs, so it is stepped past by name and the rest are counted.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        panel.key(KeyCode::Down);
        assert_eq!(
            panel.view().form.field,
            Field::BaseUrl,
            "down from the id is the endpoint, not the model"
        );
        // The endpoint keeps both arrows for its own list of saved URLs, which is
        // the one cell where an arrow is not a step.
        panel.key(KeyCode::Down);
        assert_eq!(
            panel.view().form.field,
            Field::BaseUrl,
            "the endpoint holds the arrows it was given"
        );
        walk_to(&mut panel, Field::ApiKeyEnv);
        panel.key(KeyCode::Down);
        assert_eq!(
            panel.view().form.field,
            Field::Model,
            "past the key comes the model it lists"
        );
        panel.key(KeyCode::Down);
        assert_eq!(panel.view().form.field, Field::Context, "then the limits");

        // A press lands on the cell the frame drew there: the targets come out of
        // the same page, in the same order.
        let pressed: Vec<Field> = hits(&panel.view(), 80, 24)
            .iter()
            .filter_map(|press| match press.act {
                Act::Focus(field) => Some(field),
                _ => None,
            })
            .collect();
        assert_eq!(pressed, Field::ALL.to_vec(), "every cell, in order");
    }

    /// The key cell says which of the three shapes it holds, and says it with the
    /// space that separates it from the caret and nothing else: the `·` the rows of
    /// three cells use to divide themselves has no place behind a label column that
    /// has already said what the cell is.
    #[test]
    fn an_empty_key_cell_says_what_it_is_without_a_separator() {
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        walk_to(&mut panel, Field::ApiKeyEnv);
        let text = row_text(&row_chars(&lines(&panel.view(), 80, 24), "api key"));
        assert!(text.contains(" không cần key"), "{text:?}");
        assert!(!text.contains('·'), "no separator in front of it: {text:?}");

        // The same two facts in English, and the two other shapes on the same
        // terms: a name, then a key pasted into the same cell.
        let mut panel = sample();
        panel.set_lang(Lang::En);
        panel.key(KeyCode::Char('a'));
        walk_to(&mut panel, Field::ApiKeyEnv);
        let text = row_text(&row_chars(&lines(&panel.view(), 80, 24), "api key"));
        assert!(text.contains(" no key needed"), "{text:?}");
        assert!(!text.contains('·'), "{text:?}");

        typed(&mut panel, "MY_KEY");
        let text = row_text(&row_chars(&lines(&panel.view(), 80, 24), "api key"));
        assert!(text.contains(" env name"), "{text:?}");
        assert!(!text.contains('·'), "{text:?}");

        let mut panel = sample();
        panel.set_lang(Lang::En);
        panel.key(KeyCode::Char('a'));
        walk_to(&mut panel, Field::ApiKeyEnv);
        typed(&mut panel, "sk-abc123");
        let text = row_text(&row_chars(&lines(&panel.view(), 80, 24), "api key"));
        assert!(text.contains(" key inline"), "{text:?}");
        assert!(!text.contains('·'), "{text:?}");
    }
}
