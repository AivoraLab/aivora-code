//! The "Select Model" dock: the profiles a config offers, the four things the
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
//! early wants anyway.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What the dock calls itself. It is said once, at the top of the panel, in the
/// accent colour; the frame around the dock says nothing of its own.
pub const TITLE: &str = "Select Model";

/// The one line the panel says when the list it would draw is empty.
pub const NO_MATCH: &str = "không có model nào khớp";

/// The last line of the list: the form without the `a` key. It is drawn even
/// when the list is empty, because an empty config is exactly the one that needs
/// a way to add to it.
pub const ADD_ROW: &str = "+ Thêm model / provider mới";

/// One key of a foot: what to press, and what it does.
struct Key(&'static str, &'static str);

/// The list's foot, in the order it is drawn and the order the height keeps it:
/// the four keys of the first line, then the four of the second.
const KEYS: [Key; 8] = [
    Key("↑↓/jk", "di chuyển"),
    Key("Enter", "áp dụng và lưu"),
    Key("s", "chỉ phiên này"),
    Key("/", "tìm kiếm"),
    Key("Esc", "đóng"),
    Key("a", "thêm model"),
    Key("c", "context window"),
    Key("t", "thinking"),
];

/// The first key line of the list draws the leading half of [`KEYS`]; the second
/// draws the rest.
const KEYS_FIRST_LINE: usize = 4;

/// The form's own foot. The list's keys are not the form's — `j` is a letter
/// here, not a row — so the dock says what the six fields answer to instead.
const FORM_KEYS: [Key; 3] = [
    Key("Tab/↑↓", "chuyển ô"),
    Key("Enter", "lưu"),
    Key("Esc", "quay lại"),
];

/// The form's foot while the caret is on the base URL cell and the config holds
/// a URL to offer: `↑`/`↓` walk those instead of walking the fields.
const FORM_KEYS_BASE_URL: [Key; 4] = [
    Key("↑↓", "chọn base url có sẵn"),
    Key("Tab", "ô sau"),
    Key("Enter", "lưu"),
    Key("Esc", "quay lại"),
];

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
    /// A context window the profile states, or `None` to size from the
    /// endpoint. `None` is the honest default and the common case.
    pub context: Option<u64>,
    pub thinking: Thinking,
}

/// One row of the list, as it is drawn.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub id: String,
    pub model: String,
    pub context: Option<u64>,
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
    /// `c` and a typed window: `None` clears the override so the run sizes
    /// itself from the endpoint.
    SetContext { id: String, window: Option<u64> },
    /// `t`: one turn of the thinking ring for the chosen row.
    SetThinking { id: String, thinking: Thinking },
    /// `a` and a filled form: a new profile. `context` is `None` when the field
    /// was left blank.
    Add {
        id: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: Option<u64>,
        thinking: Thinking,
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

/// The six cells of the add form, in tab order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Id,
    Model,
    BaseUrl,
    ApiKeyEnv,
    Context,
    Thinking,
}

impl Field {
    /// Every field, in the order `Tab` walks them.
    const ALL: [Field; 6] = [
        Field::Id,
        Field::Model,
        Field::BaseUrl,
        Field::ApiKeyEnv,
        Field::Context,
        Field::Thinking,
    ];

    /// The name in the form's left column. Every one is short enough to sit in a
    /// fixed column, so the values line up under each other.
    pub fn label(self) -> &'static str {
        match self {
            Field::Id => "id",
            Field::Model => "model",
            Field::BaseUrl => "base url",
            Field::ApiKeyEnv => "api key env",
            Field::Context => "context",
            Field::Thinking => "thinking",
        }
    }

    /// Where it sits in [`Field::ALL`], for the tab ring and the scrolling.
    fn index(self) -> usize {
        match self {
            Field::Id => 0,
            Field::Model => 1,
            Field::BaseUrl => 2,
            Field::ApiKeyEnv => 3,
            Field::Context => 4,
            Field::Thinking => 5,
        }
    }
}

/// The add form: six values, the field the keys are going into, and the reason
/// the last `Enter` was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Form {
    pub id: String,
    pub model: String,
    pub base_url: String,
    pub api_key_env: String,
    /// A window as typed — `200000`, `128k`, `1m`, or blank for none. It stays
    /// text until `Enter`, so a half-typed window is not a half-applied one.
    pub context: String,
    pub thinking: Thinking,
    pub field: Field,
    pub note: Option<String>,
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
            thinking: Thinking::Off,
            field: Field::Id,
            note: None,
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

    /// What the form's right column shows for `field`.
    fn value(&self, field: Field) -> String {
        match field {
            Field::Id => self.id.clone(),
            Field::Model => self.model.clone(),
            Field::BaseUrl => self.base_url.clone(),
            Field::ApiKeyEnv => self.api_key_env.clone(),
            Field::Context => self.context.clone(),
            // The blank `Off` label would read as an empty cell, so the form
            // spells it out; the list's `[high]` bracket keeps the blank out of
            // the rows instead.
            Field::Thinking => match self.thinking {
                Thinking::Off => "off".to_string(),
                other => other.label().to_string(),
            },
        }
    }
}

/// Which surface the keys are going into.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Mode {
    List,
    Add,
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
    /// The row the last click landed on, while it is still the same click.
    ///
    /// A click on a row selects it and a second click on the *same* row applies
    /// it, which is the two-step the sessions page makes. Keeping the row the
    /// last click named — rather than asking whether the row was already chosen —
    /// is what stops the first click on the row the panel opened with from
    /// applying it: a keyboard move clears this, so the pair has to be a pair.
    clicked: Option<usize>,
}

impl Panel {
    /// A panel over `models`, with the row whose id is `current` chosen.
    ///
    /// A `current` that names no profile — a config edited while the binary
    /// looked the other way — leaves the first row chosen rather than none,
    /// because a list with no selection is a list `Enter` cannot act on.
    pub fn new(models: Vec<Model>, current: &str) -> Panel {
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
            clicked: None,
        };
        panel.selected = panel.rows().iter().position(|row| row.current).unwrap_or(0);
        panel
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
        // An empty list says why it is empty. The form is not the list and does
        // not borrow its words: a half-filled form over an empty config still
        // shows the form, not "no model matched".
        let empty = if self.mode == Mode::List && rows.is_empty() {
            Some(NO_MATCH.to_string())
        } else {
            None
        };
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
        // A half-typed window takes every key it is given: it sits on top of
        // whichever mode opened it, and `c` is reachable from both.
        if self.inserting_context {
            return self.key_context(code);
        }
        match self.mode {
            Mode::Add => self.key_form(code),
            Mode::List if self.searching => self.key_search(code),
            Mode::List => self.key_list(code),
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
                return Some(Click::Add);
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
                thinking: model.thinking,
                current: model.id == self.current,
            })
            .collect()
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
            // typable to be refused with a message that can name it.
            KeyCode::Char(ch) if !ch.is_control() && self.context_text.chars().count() < 12 => {
                self.context_text.push(ch);
                self.note = None;
                None
            }
            _ => None,
        }
    }

    /// `Enter` in the context prompt: a window, or a refusal that keeps what was
    /// typed so the reader can fix one character instead of starting over.
    fn commit_context(&mut self) -> Option<Action> {
        let row = self.chosen()?;
        match parse_window(&self.context_text) {
            Ok(window) => {
                self.inserting_context = false;
                self.context_text.clear();
                self.note = None;
                if let Some(model) = self.models.iter_mut().find(|model| model.id == row.id) {
                    model.context = window;
                }
                Some(Action::SetContext { id: row.id, window })
            }
            Err(why) => {
                self.note = Some(why);
                None
            }
        }
    }

    /// Open the add form: `a`, and the click on [`ADD_ROW`], are the same door.
    pub fn open_form(&mut self) {
        self.mode = Mode::Add;
        self.form = Form::empty();
        self.note = None;
    }

    /// The form's own keys.
    fn key_form(&mut self, code: KeyCode) -> Option<Action> {
        match code {
            KeyCode::Esc => {
                self.mode = Mode::List;
                self.form = Form::empty();
                self.note = None;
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
                None
            }
            _ => None,
        }
    }

    /// `Enter` on the last field: the new profile, or the reason it is not one.
    ///
    /// The checks are the ones the config file would enforce anyway — a key has
    /// to be spellable as `[providers.<id>]` and the id has to be free — and they
    /// are done here so the form keeps what was typed instead of losing it to a
    /// write that was never going to land.
    fn submit_form(&mut self) -> Option<Action> {
        let id = self.form.id.trim().to_string();
        let model = self.form.model.trim().to_string();
        if id.is_empty() {
            self.note = Some("id không được để trống".to_string());
            return None;
        }
        if model.is_empty() {
            self.note = Some("model không được để trống".to_string());
            return None;
        }
        if !id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            self.note = Some(format!("id {id:?} chỉ dùng a-z, 0-9, - và _"));
            return None;
        }
        if self.models.iter().any(|existing| existing.id == id) {
            self.note = Some(format!("id {id:?} đã có trong cấu hình"));
            return None;
        }
        let window = match parse_window(&self.form.context) {
            Ok(window) => window,
            Err(why) => {
                self.note = Some(why);
                return None;
            }
        };
        let action = Action::Add {
            id: id.clone(),
            model: model.clone(),
            base_url: self.form.base_url.trim().to_string(),
            api_key_env: self.form.api_key_env.trim().to_string(),
            context: window,
            thinking: self.form.thinking,
        };
        // Optimistic: the row appears before the caller answers, so the reader
        // sees what they added. The answer replaces the list anyway, which is
        // what removes it again if the write failed. The endpoint comes along so
        // the next profile can pick it instead of typing it again.
        self.models.push(Model {
            id,
            model,
            base_url: self.form.base_url.trim().to_string(),
            context: window,
            thinking: self.form.thinking,
        });
        let selected = self.rows().len().saturating_sub(1);
        self.mode = Mode::List;
        self.form = Form::empty();
        self.note = None;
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

/// A typed context window: `200000`, `128k`, `1m`, or blank for "no override".
///
/// Decimal multipliers, not binary ones: this is the number the reader typed and
/// will read back, and 128k means 128_000 wherever else they have typed it.
/// Anything else — a word, a stray letter, zero — is refused with the reason,
/// because a window of zero would silently silence a model rather than resize it.
pub fn parse_window(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    // The last byte is ASCII in every branch, so slicing it off stays on a char
    // boundary whatever the digits in front of it are.
    let (digits, multiplier) = match text.as_bytes().last() {
        Some(b'k' | b'K') => (&text[..text.len() - 1], 1_000u64),
        Some(b'm' | b'M') => (&text[..text.len() - 1], 1_000_000u64),
        _ => (text, 1u64),
    };
    let refuse = |why: &str| {
        format!(
            "{text:?} không phải context window: {why}. Gõ số token (200000) hoặc số kèm k/m \
             (128k = 128000, 1m = 1000000); để trống để bỏ override."
        )
    };
    let Ok(count) = digits.trim_end().parse::<u64>() else {
        return Err(refuse("nó không phải một số"));
    };
    let Some(window) = count.checked_mul(multiplier) else {
        return Err(refuse("nó nhiều token hơn một window có thể là"));
    };
    if window == 0 {
        return Err(refuse("0 token không phải một window"));
    }
    Ok(Some(window))
}

/// How a window is written back into a row: `128k`, `1m`, or the plain number
/// when it is neither. The inverse of [`parse_window`] for everything the panel
/// would have accepted as a round number, and honest for the rest.
fn window_label(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}m", tokens / 1_000_000)
    } else if tokens >= 1_000 && tokens.is_multiple_of(1_000) {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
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

/// The first field of the form on screen: a short dock follows the field the keys
/// are going into instead of cutting the form off above it.
fn first_field(field: Field, room: usize) -> usize {
    if room == 0 {
        return 0;
    }
    field
        .index()
        .saturating_sub(room - 1)
        .min(Field::ALL.len().saturating_sub(room))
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
fn title_line() -> Line<'static> {
    Line::from(Span::styled(
        TITLE,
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
                "ctx window ",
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
    if view.mode == Mode::Add {
        return Line::from(Span::styled(
            "Add model",
            Style::default()
                .fg(crate::PROMPT.color())
                .add_modifier(Modifier::BOLD),
        ));
    }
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
            " Search models",
            Style::default()
                .fg(crate::NOTE.color())
                .add_modifier(Modifier::DIM),
        ));
    }
    Line::from(spans)
}

/// One model row: `› opus  claude-opus-4  ctx 200k  [high]`.
///
/// Every row says the same four things in the same order, so the column a reader
/// is looking for is in the same place on every line: the profile id (what
/// `--provider` takes), the model it sends, the window it is sized against, and
/// the effort it asks for. A window the profile does not state is `ctx —` rather
/// than nothing at all, because a row with a gap in it reads as a row still
/// loading. The chosen row takes the session's mark and a band behind it.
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
    spans.push(Span::styled(
        match row.context {
            Some(context) => format!("  ctx {}", window_label(context)),
            None => "  ctx —".to_string(),
        },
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

/// The last line of the list: the way into the form for a reader who is holding
/// the mouse and not the keyboard.
fn add_line() -> Line<'static> {
    Line::from(vec![
        Span::styled("+", Style::default().fg(crate::CYAN.color())),
        Span::styled(
            // `ADD_ROW` starts with the `+` this line paints in the accent.
            ADD_ROW[1..].to_string(),
            Style::default().fg(crate::NOTE.color()),
        ),
    ])
}

/// One field of the form: its name in a fixed column, its value, and a caret on
/// the field the keys are going into.
fn field_line(form: &Form, field: Field) -> Line<'static> {
    let active = form.field == field;
    let mut spans = vec![
        Span::styled(
            if active { "› " } else { "  " },
            Style::default().fg(crate::CYAN.color()),
        ),
        // Two columns wider than the longest label, so the value never starts
        // against the last letter of "api key env".
        Span::styled(
            format!("{:<13}", field.label()),
            Style::default()
                .fg(crate::NOTE.color())
                .add_modifier(if active {
                    Modifier::empty()
                } else {
                    Modifier::DIM
                }),
        ),
        Span::styled(
            form.value(field),
            Style::default().fg(if active {
                crate::ASSIST_TEXT.color()
            } else {
                crate::NOTE.color()
            }),
        ),
    ];
    if active {
        spans.push(Span::styled(
            "▏",
            Style::default().fg(crate::PROMPT.color()),
        ));
    }
    Line::from(spans)
}

/// The note row. The "nothing matched" line is information and takes the muted
/// grey; every other note this panel writes is a refusal about something the
/// reader typed, and takes the error colour.
fn note_line(text: &str) -> Line<'static> {
    let color = if text == NO_MATCH {
        crate::NOTE.color()
    } else {
        crate::ERR.color()
    };
    Line::from(Span::styled(text.to_string(), Style::default().fg(color)))
}

/// A foot: the keys in the accent, what they do in the quiet grey, separated by a
/// dot that belongs to neither.
fn key_line(keys: &[Key]) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(keys.len() * 2);
    for (at, Key(key, what)) in keys.iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(
                " · ",
                Style::default().fg(crate::NOTE.color()),
            ));
        }
        spans.push(Span::styled(
            (*key).to_string(),
            Style::default()
                .fg(crate::CYAN.color())
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {what}"),
            Style::default().fg(crate::NOTE.color()),
        ));
    }
    Line::from(spans)
}

/// The foot of the form, which changes with the one cell that has answers to
/// offer: on the base URL the arrows pick a URL the config already holds instead
/// of walking the fields, and the foot says so at the moment it is true.
fn form_key_line(view: &View) -> Line<'static> {
    if view.form.field == Field::BaseUrl && !view.base_urls.is_empty() {
        key_line(&FORM_KEYS_BASE_URL)
    } else {
        key_line(&FORM_KEYS)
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
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let width = width as usize;
    let height = height as usize;
    let form = view.mode == Mode::Add;
    let plan = plan(height, view.note.is_some(), form);
    let mut out: Vec<Line<'static>> = Vec::with_capacity(height);
    if plan.head >= 1 {
        out.push(gutter(title_line(), width, None));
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
                    out.push(gutter(note_line(note), width, None));
                    noted = true;
                }
            }
            for (at, row) in view.rows.iter().enumerate().skip(first).take(room) {
                let selected = at == view.selected;
                let band = selected.then(|| crate::SELECT_BG.color());
                out.push(gutter(row_line(row, selected), width, band));
            }
            if add {
                out.push(gutter(add_line(), width, None));
            }
        }
        Mode::Add => {
            let first = first_field(view.form.field, plan.body);
            for field in Field::ALL.iter().skip(first).take(plan.body) {
                out.push(gutter(field_line(&view.form, *field), width, None));
            }
        }
    }
    if let Some(note) = view.note.as_ref().filter(|_| plan.note && !noted) {
        out.push(gutter(note_line(note), width, None));
    }
    if plan.key_gap {
        out.push(blank_line(width));
    }
    // The form states its own foot instead of the list's: outside the form the
    // two list lines come back untouched.
    if form {
        if plan.keys > 0 {
            out.push(gutter(form_key_line(view), width, None));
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
            out.push(gutter(key_line(keys), width, None));
        }
    }
    out.truncate(height);
    out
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
    if width == 0 || height == 0 || view.mode == Mode::Add {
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

    fn sample() -> Panel {
        Panel::new(
            vec![
                Model {
                    id: "opus".to_string(),
                    model: "claude-opus-4".to_string(),
                    base_url: "https://api.anthropic.com/v1".to_string(),
                    context: Some(200_000),
                    thinking: Thinking::High,
                },
                Model {
                    id: "gpt".to_string(),
                    model: "gpt-5".to_string(),
                    base_url: "https://api.openai.com/v1".to_string(),
                    context: None,
                    thinking: Thinking::Off,
                },
                Model {
                    id: "sonnet".to_string(),
                    model: "claude-sonnet-4".to_string(),
                    // The same endpoint as `opus`, so the base URL picker has one
                    // URL to offer twice and must offer it once.
                    base_url: "https://api.anthropic.com/v1".to_string(),
                    context: Some(1_000_000),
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
                context: None,
                thinking: Thinking::Off,
            })
            .collect();
        Panel::new(models, "m0")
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
        assert_eq!(view.note.as_deref(), Some(NO_MATCH));
        let drawn = lines(&view, 40, 12);
        assert!(
            drawn.iter().map(shown).any(|line| line == ADD_ROW),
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

    /// (3) A typed window: blank drops the override, `k` and `m` multiply, a bare
    /// number is tokens, and rubbish is refused without losing the typing.
    #[test]
    fn typed_context_parses_or_is_refused_in_place() {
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
                window: None,
            })
        );
        assert_eq!(
            panel
                .view()
                .rows
                .iter()
                .find(|row| row.id == "gpt")
                .and_then(|row| row.context),
            None,
            "the row forgets a window the file would no longer state"
        );

        let (panel, action) = enter("128k");
        assert_eq!(
            action,
            Some(Action::SetContext {
                id: "gpt".to_string(),
                window: Some(128_000),
            })
        );
        assert!(!panel.view().inserting_context);
        assert_eq!(
            panel
                .view()
                .rows
                .iter()
                .find(|row| row.id == "gpt")
                .and_then(|row| row.context),
            Some(128_000)
        );

        let (_, action) = enter("1m");
        assert_eq!(
            action,
            Some(Action::SetContext {
                id: "gpt".to_string(),
                window: Some(1_000_000),
            })
        );

        let (_, action) = enter("200000");
        assert_eq!(
            action,
            Some(Action::SetContext {
                id: "gpt".to_string(),
                window: Some(200_000),
            })
        );

        // Rubbish: no action, a note that names it, and the typing is kept so one
        // character can be fixed instead of all of them retyped.
        let (panel, action) = enter("abc");
        assert_eq!(action, None);
        let view = panel.view();
        assert!(view.inserting_context, "the prompt stays open to retype");
        assert_eq!(view.context_text, "abc");
        let note = view.note.expect("a refusal has words");
        assert!(
            note.contains("\"abc\""),
            "the note names what it read: {note}"
        );

        // The same refusal for a window of zero, which is not a window.
        let (_, action) = enter("0");
        assert_eq!(action, None);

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

    /// (5) The form: `Tab` walks the fields, the refused submissions keep the
    /// form, and the accepted one carries all six values.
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
        assert_eq!(panel.view().form.field, Field::Model);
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
        panel.key(KeyCode::Tab);
        typed(&mut panel, "gpt-5");
        assert_eq!(submit(&mut panel), None);
        assert!(panel.view().note.is_some_and(|note| note.contains("đã có")));

        // And an id that cannot be a table key.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "GPT 5");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "gpt-5");
        assert_eq!(submit(&mut panel), None);
        assert_eq!(panel.view().mode, Mode::Add);
        assert!(panel.view().note.is_some_and(|note| note.contains("a-z")));

        // A filled form submits with every field the caller needs.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "glm");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "glm-4.6");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "https://api.example.com/v1");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "GLM_API_KEY");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "200k");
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
                context: Some(200_000),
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
        panel.key(KeyCode::Tab);
        typed(&mut panel, "qwen3");
        assert_eq!(
            submit(&mut panel),
            Some(Action::Add {
                id: "local".to_string(),
                model: "qwen3".to_string(),
                base_url: String::new(),
                api_key_env: String::new(),
                context: None,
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
        assert_eq!(panel.view().form.field, Field::Context);

        // The picked URL is what the form submits and what the row keeps.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        typed(&mut panel, "local");
        panel.key(KeyCode::Tab);
        typed(&mut panel, "qwen3");
        panel.key(KeyCode::Tab);
        panel.key(KeyCode::Down);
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
                context: None,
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
                    assert_eq!(shown(&drawn[0]), TITLE);
                    assert_eq!(
                        shown(&drawn[0]),
                        TITLE,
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
        assert_eq!(second, vec!["Esc", "a", "c", "t"]);
        // Every key of the panel is offered, and each one is offered once.
        let mut keys: Vec<String> = first.into_iter().chain(second).collect();
        keys.sort();
        let mut wanted: Vec<String> = ["↑↓/jk", "Enter", "s", "a", "c", "t", "/", "Esc"]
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
            vec!["Tab/↑↓", "Enter", "Esc"]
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
        picking.key(KeyCode::Tab);
        assert_eq!(picking.view().form.field, Field::BaseUrl);
        let form = lines(&picking.view(), 80, 24);
        assert_eq!(
            accent(&form[form.len() - 1]),
            vec!["↑↓", "Tab", "Enter", "Esc"]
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
            vec!["Tab/↑↓", "Enter", "Esc"]
        );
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
            assert_eq!(shown(&drawn[row as usize]), ADD_ROW);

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
        assert_eq!(shown(&drawn[row as usize]), ADD_ROW);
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
                Hit::Add => assert_eq!(text, ADD_ROW, "frame row {screen}"),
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
        assert!(drawn.iter().map(shown).any(|text| text == "Add model"));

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
                    context: None,
                    thinking: Thinking::Off,
                },
                Model {
                    id: "sonnet".to_string(),
                    model: "claude-sonnet-4".to_string(),
                    base_url: String::new(),
                    context: Some(128_000),
                    thinking: Thinking::Off,
                },
            ],
            "opus",
        );
        let view = panel.view();
        assert_eq!(view.rows[view.selected].id, "sonnet");
        assert_eq!(view.rows[view.selected].context, Some(128_000));
        assert!(view.rows[0].current, "the answer moves the session's mark");
        assert_eq!(view.note, None);

        // A chosen row the answer no longer holds falls back to the session's own
        // profile rather than to the top.
        panel.set_models(
            vec![Model {
                id: "opus".to_string(),
                model: "claude-opus-4".to_string(),
                base_url: String::new(),
                context: None,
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
        assert_eq!(panel.view().note.as_deref(), Some(NO_MATCH));
        assert_eq!(panel.key(KeyCode::Enter), None);
        assert_eq!(panel.key(KeyCode::Char('s')), None);
        assert_eq!(panel.key(KeyCode::Char('t')), None);
        // The keys that do not need a row still work, `a` among them.
        assert_eq!(panel.key(KeyCode::Char('a')), None);
        assert_eq!(panel.view().mode, Mode::Add);
        assert_eq!(panel.view().note, None, "the form is not an empty list");
    }

    /// The windows the panel writes back are the ones it would accept again, and a
    /// row with no window says so instead of saying nothing.
    #[test]
    fn a_window_reads_back_as_it_was_typed() {
        for (text, label) in [
            ("128k", "128k"),
            ("1m", "1m"),
            ("200000", "200k"),
            ("131072", "131072"),
            ("1000000", "1m"),
        ] {
            let window = parse_window(text)
                .expect("the panel accepts what it labels")
                .expect("a typed window is a window");
            assert_eq!(window_label(window), label);

            let mut panel = sample();
            panel.key(KeyCode::Char('c'));
            typed(&mut panel, text);
            panel.key(KeyCode::Enter);
            let drawn = lines(&panel.view(), 80, 12);
            assert!(
                drawn.iter().map(shown).any(|line| line.contains(label)),
                "{text} is drawn as {label}"
            );
        }

        // Every row says all four things, and a row without a window says `ctx —`
        // rather than leaving a hole where a number belongs.
        let drawn = lines(&sample().view(), 80, 12);
        let gpt = drawn
            .iter()
            .map(shown)
            .find(|line| line.contains("gpt-5"))
            .expect("the row is drawn");
        assert!(gpt.contains("ctx —"), "{gpt}");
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
            opus.contains("ctx 200k") && opus.contains("[high]"),
            "{opus}"
        );
    }
}
