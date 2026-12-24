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
//! title, the list, the note and the key lines, so a click target can never
//! name a row the frame does not draw. The list keeps two key lines and the form
//! has one foot of its own. Every row is clipped to the width it was handed, and
//! a dock too small to hold everything drops the key lines first and then the
//! list from the bottom, because the list is what the reader opened.
//!
//! One limitation is worth stating where it is enforced: [`Panel::key`] takes a
//! bare [`KeyCode`], which cannot carry modifiers, so the `Ctrl+Enter` the panel
//! documents is unreachable from that signature — crossterm hands it over as
//! `KeyCode::Enter` and nothing here can tell the two apart. `Enter` on the last
//! field (`Thinking`) is therefore the way to submit the form, and `Enter` on an
//! earlier field moves on to the next one, which is what a reader pressing it
//! early wants anyway.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What the dock calls itself.
pub const TITLE: &str = "Select Model";

/// The one line the panel says when the list it would draw is empty.
pub const NO_MATCH: &str = "không có model nào khớp";

/// The two key lines of the list's foot, in the order they are drawn and the
/// order the height keeps them.
const KEYS: [&str; 2] = [
    "↑↓/jk di chuyển · / tìm kiếm · Enter áp dụng và lưu · s chỉ phiên này · Esc đóng",
    "a thêm model · c context window · t thinking",
];

/// The form's own foot. The list's keys are not the form's — `j` is a letter
/// here, not a row — so the dock says what the six fields answer to instead.
const FORM_KEYS: &str = "Tab/↑↓ chuyển ô · Enter lưu · Esc quay lại";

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
        }
    }

    /// One key while the dock is open.
    ///
    /// Returns an [`Action`] once the reader has finished deciding something:
    /// the two modes, the search line and the context prompt each take their own
    /// keys, and a key that only moves the panel returns `None`.
    pub fn key(&mut self, code: KeyCode) -> Option<Action> {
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
    /// panel selects exactly the row the pointer landed on and nothing else: a
    /// click on the title, the note or the foot is not a click on a model.
    pub fn click(&mut self, y: u16, rows_at: &[(u16, usize)]) -> Option<usize> {
        let index = rows_at
            .iter()
            .find(|(row, _)| *row == y)
            .map(|(_, index)| *index)?;
        if index >= self.rows().len() {
            return None;
        }
        self.selected = index;
        Some(index)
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

    fn begin_add(&mut self) {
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
            // `Tab`: a reader who reached for ↓ instead of Tab is not wrong.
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
        // what removes it again if the write failed.
        self.models.push(Model {
            id,
            model,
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
                self.begin_add();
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
/// `body` the rows of the list (or of the form), `note` the refusal line, `keys`
/// how many of the key lines survived the height — two in the list, at most one
/// for the form's single foot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Plan {
    head: usize,
    body: usize,
    note: bool,
    keys: usize,
}

/// The split for a dock `height` rows tall.
///
/// The title always survives, the key lines are the first thing a short dock
/// loses, and above three body rows the second key line comes back. The list is
/// what the reader opened, so a dock between five and eight rows tall spends one
/// row on keys and the rest on the list rather than the other way round. The
/// form says everything its foot has to say in one line, so it never spends a
/// second row on keys — that row belongs to a field.
fn plan(height: usize, has_note: bool, form: bool) -> Plan {
    if height == 0 {
        return Plan {
            head: 0,
            body: 0,
            note: false,
            keys: 0,
        };
    }
    let head = height.min(2);
    let rest = height - head;
    let keys = if form {
        usize::from(rest >= 3)
    } else if rest >= 5 {
        2
    } else if rest >= 3 {
        1
    } else {
        0
    };
    let note = has_note && rest > keys;
    Plan {
        head,
        body: rest - keys - usize::from(note),
        note,
        keys,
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

/// The title row, as the dock states itself.
fn title_line() -> Line<'static> {
    Line::from(Span::styled(
        TITLE,
        Style::default()
            .fg(crate::ASSIST_TEXT.color())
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
/// The chosen row keeps the session's mark as its background rather than as its
/// text colour, so it reads as a band across the dock at any window size, and the
/// profile running right now keeps its `•` whether or not it is chosen — they are
/// two different facts and both can be true.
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
    if let Some(context) = row.context {
        spans.push(Span::styled(
            format!("  ctx {}", window_label(context)),
            Style::default().fg(crate::CYAN.color()),
        ));
    }
    if !row.thinking.label().is_empty() {
        spans.push(Span::styled(
            format!("  [{}]", row.thinking.label()),
            Style::default().fg(crate::PROMPT.color()),
        ));
    }
    let line = Line::from(spans);
    if selected {
        line.style(Style::default().bg(crate::SELECT_BG.color()))
    } else {
        line
    }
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

fn key_line(text: &'static str) -> Line<'static> {
    Line::from(Span::styled(text, Style::default().fg(crate::NOTE.color())))
}

/// The dock's rows, clipped to `width` and cut to `height`.
///
/// Nothing here indexes into a buffer or assumes a size: a one-column dock draws
/// ellipses, a dock one row tall draws only its title, and a dock with no room at
/// all draws nothing.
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
        out.push(clip(title_line(), width));
    }
    if plan.head >= 2 {
        out.push(clip(second_line(view), width));
    }
    match view.mode {
        Mode::List => {
            let first = first_visible(view, plan.body);
            for (at, row) in view.rows.iter().enumerate().skip(first).take(plan.body) {
                out.push(clip(row_line(row, at == view.selected), width));
            }
        }
        Mode::Add => {
            let first = first_field(view.form.field, plan.body);
            for field in Field::ALL.iter().skip(first).take(plan.body) {
                out.push(clip(field_line(&view.form, *field), width));
            }
        }
    }
    if let Some(note) = view.note.as_ref().filter(|_| plan.note) {
        out.push(clip(note_line(note), width));
    }
    // The form states its own foot instead of the list's: outside the form the
    // two list lines come back untouched.
    if form {
        if plan.keys > 0 {
            out.push(clip(key_line(FORM_KEYS), width));
        }
    } else {
        for text in KEYS.iter().take(plan.keys) {
            out.push(clip(key_line(text), width));
        }
    }
    out.truncate(height);
    out
}

/// Which frame row is which row of the list, for the caller's click and hover
/// targets: `(screen_row, index)`, index into [`View::rows`].
///
/// `top` is the frame row the dock starts on. The form is not a list of models,
/// so a form on screen answers with no targets at all: a click there would
/// otherwise select a profile the reader cannot see.
pub fn rows_at(view: &View, width: u16, height: u16, top: u16) -> Vec<(u16, usize)> {
    if width == 0 || height == 0 || view.mode == Mode::Add {
        return Vec::new();
    }
    let plan = plan(height as usize, view.note.is_some(), false);
    if plan.body == 0 {
        return Vec::new();
    }
    let first = first_visible(view, plan.body);
    let visible = view.rows.len().saturating_sub(first).min(plan.body);
    (0..visible)
        .map(|offset| {
            let row = top
                .saturating_add(plan.head as u16)
                .saturating_add(offset as u16);
            (row, first + offset)
        })
        .collect()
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
                    context: Some(200_000),
                    thinking: Thinking::High,
                },
                Model {
                    id: "gpt".to_string(),
                    model: "gpt-5".to_string(),
                    context: None,
                    thinking: Thinking::Off,
                },
                Model {
                    id: "sonnet".to_string(),
                    model: "claude-sonnet-4".to_string(),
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

    fn widest(lines: &[Line<'_>]) -> usize {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(0)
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

        // Nothing matches: no rows, no selection, and the panel says why.
        let mut panel = sample();
        panel.key(KeyCode::Char('/'));
        typed(&mut panel, "zzz");
        let view = panel.view();
        assert!(view.rows.is_empty());
        assert_eq!(view.selected, 0);
        assert_eq!(view.note.as_deref(), Some(NO_MATCH));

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

    /// (6) Every size: no panic, no line wider than the dock, no more lines than
    /// it is tall.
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
                        drawn.iter().map(text_of).collect::<Vec<_>>()
                    );
                    // The title survives every size with room for one row.
                    assert_eq!(text_of(&drawn[0]), TITLE);
                    // And its own targets agree with what it drew.
                    let targets = rows_at(view, width, height, 0);
                    assert!(targets.iter().all(|(row, index)| {
                        (*row as usize) < drawn.len()
                            && (*index) < view.rows.len()
                            && matches!(view.mode, Mode::List)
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
        let texts = drawn.iter().map(text_of).collect::<Vec<_>>();
        assert_eq!(texts[texts.len() - 2], KEYS[0]);
        assert_eq!(texts[texts.len() - 1], KEYS[1]);
        // Three rows of dock is the title, the second line and one row of list: a
        // key line there would leave nothing of the list.
        assert_eq!(lines(&views[0], 80, 3).len(), 3);
        assert!(lines(&views[0], 80, 3)
            .iter()
            .map(text_of)
            .all(|text| text != KEYS[0]));

        // A cut row says it was cut.
        let narrow = lines(&views[0], 20, 12);
        assert!(
            narrow.iter().map(text_of).any(|text| text.ends_with('…')),
            "a row that does not fit ends in an ellipsis"
        );

        // The form's foot is its own line, and the list's keys are not on it:
        // `j` is a letter there, so the dock may not offer it as a move.
        let form = lines(&adding.view(), 80, 24);
        let texts = form.iter().map(text_of).collect::<Vec<_>>();
        assert_eq!(texts[texts.len() - 1], FORM_KEYS);
        assert!(
            texts.iter().all(|text| text != KEYS[0] && text != KEYS[1]),
            "the list's keys stay out of the form: {texts:?}"
        );
        // One key line at most: the row a second one would take is a field.
        assert_eq!(
            texts.iter().filter(|text| text.contains("Esc")).count(),
            1,
            "{texts:?}"
        );
    }

    /// (7) `rows_at` names exactly the frame rows `lines` drew the list in.
    #[test]
    fn rows_at_names_the_model_rows_of_the_frame() {
        let top = 5u16;
        let view = sample().view();
        let (width, height) = (40u16, 12u16);
        let drawn = lines(&view, width, height);
        let targets = rows_at(&view, width, height, top);
        assert_eq!(targets.len(), view.rows.len(), "every row is a target");
        assert_eq!(targets[0], (top + 2, 0), "the list starts under the title");
        for (screen, index) in &targets {
            let at = (*screen - top) as usize;
            let text = text_of(&drawn[at]);
            assert!(
                text.contains(&view.rows[*index].id),
                "frame row {screen} is {text:?}, not row {index}"
            );
        }
        // The chosen row is the one with the marker, and it is the only one.
        let marked = targets
            .iter()
            .filter(|(screen, _)| text_of(&drawn[(*screen - top) as usize]).starts_with('›'))
            .map(|(_, index)| *index)
            .collect::<Vec<_>>();
        assert_eq!(marked, vec![view.selected]);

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
        assert_eq!(
            targets.last().copied(),
            Some((top + 2 + targets.len() as u16 - 1, 19)),
            "the chosen row is the last one on screen"
        );
        assert!(
            targets
                .iter()
                .all(|(screen, index)| text_of(&drawn[(*screen - top) as usize])
                    .contains(&view.rows[*index].id)),
            "every scrolled row still names its own model"
        );
        assert_eq!(targets.len(), plan(12, false, false).body);

        // The form is not a list of models: no targets while it is open.
        let mut panel = sample();
        panel.key(KeyCode::Char('a'));
        let view = panel.view();
        let drawn = lines(&view, width, 12);
        assert!(rows_at(&view, width, 12, top).is_empty());
        assert!(drawn.iter().map(text_of).any(|text| text == "Add model"));

        // A dock with no room for the list answers with nothing rather than a row
        // it did not draw.
        assert!(rows_at(&sample().view(), 40, 2, top).is_empty());
    }

    /// A click selects the row the pointer landed on, and a click elsewhere
    /// selects nothing.
    #[test]
    fn a_click_selects_the_row_under_the_pointer() {
        let mut panel = sample();
        let view = panel.view();
        let targets = rows_at(&view, 40, 12, 5);
        assert_eq!(targets[1], (8, 1));
        assert_eq!(panel.click(8, &targets), Some(1));
        assert_eq!(panel.view().selected, 1);
        assert_eq!(panel.click(5, &targets), None, "the title is not a row");
        assert_eq!(panel.view().selected, 1, "and the click changed nothing");
        assert_eq!(panel.click(99, &targets), None);
        // A stale target from a longer list is refused, not clamped onto some
        // other model.
        assert_eq!(panel.click(7, &[(7, 9)]), None);
        assert_eq!(panel.view().selected, 1);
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
                    context: None,
                    thinking: Thinking::Off,
                },
                Model {
                    id: "sonnet".to_string(),
                    model: "claude-sonnet-4".to_string(),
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
        // The keys that do not need a row still work.
        assert_eq!(panel.key(KeyCode::Char('a')), None);
        assert_eq!(panel.view().mode, Mode::Add);
        assert_eq!(panel.view().note, None, "the form is not an empty list");
    }

    /// The windows the panel writes back are the ones it would accept again.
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
                drawn.iter().map(text_of).any(|line| line.contains(label)),
                "{text} is drawn as {label}"
            );
        }
    }
}
