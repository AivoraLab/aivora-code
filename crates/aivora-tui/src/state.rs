use super::*;

/// What the run is doing that is worth a number on the status row.
///
/// Only what the binary really holds: a session whose agent never wrote a todo
/// list has `None`, and a run with no command in the background says nothing at
/// all rather than `0 jobs`. The surface draws these and invents nothing, so an
/// empty row means an empty run — not a build that forgot to ask.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Activity {
    /// `(finished, total)` from the last todo list the agent wrote.
    pub todos: Option<(usize, usize)>,
    /// Commands still running that outlived the `shell` timeout that started
    /// them.
    pub jobs: usize,
}

impl Activity {
    /// The summary the status row carries, or empty when there is nothing to
    /// say: `todos 3/7 · 2 jobs`.
    pub fn summary(&self, lang: Lang) -> String {
        lang::transcript::activity(lang, self.todos, self.jobs)
    }
}

/// One step of the plan the agent wrote with `update_todos`.
///
/// The counts in [`Activity`] are the same list summed up; this is the list
/// itself, item by item, because the bar above the composer names the step being
/// worked on and the open checklist prints every step. Both come from the same
/// call — `update_todos` replaces the whole list — so there is nothing to merge
/// and nothing for the surface to invent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    /// What the step is, as the agent wrote it.
    pub content: String,
    pub status: TodoStatus,
}

/// The three states a step can be in, as the tool's own schema spells them.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum TodoStatus {
    /// Not started.
    #[default]
    Pending,
    /// The step the agent says it is working on now.
    InProgress,
    /// Done.
    Completed,
}

impl TodoStatus {
    /// The state a written word names.
    ///
    /// Anything else reads as `pending`: the arguments reach the surface before
    /// the gate validates them, so a word no schema offers has to land on the one
    /// state that claims nothing. A step guessed into `completed` would tick a
    /// box the run never closed.
    pub fn parse(word: &str) -> Self {
        match word {
            "completed" => TodoStatus::Completed,
            "in_progress" => TodoStatus::InProgress,
            _ => TodoStatus::Pending,
        }
    }
}

#[derive(Clone, Default)]
pub struct HeaderInfo {
    pub version: String,
    pub model: String,
    /// The profile this run selected, by the id the config lists it under, or
    /// empty when the run named a model rather than a profile.
    ///
    /// The name on the border is the model — what answers — and this is the
    /// table a change to its thinking level has to reach. The two are different
    /// strings, and sending the first where the second belongs was a change that
    /// could only miss.
    pub profile: String,
    /// How much the running profile thinks: `low`, `medium`, `high`, or empty
    /// for a profile that sends no effort at all. It rides beside the model's
    /// name on the composer's border.
    pub thinking: String,
    pub mode: String,
    pub cwd: String,
    pub worktree: String,
    pub branch: String,
    pub issue_pr: String,
    /// The session this surface is driving: the row the page marks `◉`, and the
    /// one an open is a no-op for.
    pub session: String,
}

/// What the surface needs from config, beyond the header.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Pin the prompt that opens the section over the top of the page while the
    /// reader is scrolled up. On unless `enable_sticky_prompt = false`.
    pub sticky_prompt: bool,
    /// The model's window in tokens, as the binary settled it: zero means
    /// nobody knows it, which hides the context gauge instead of inventing a
    /// limit. The binary resolves the window from four tiers before the screen
    /// opens, so this is the number compaction measures against.
    pub context_limit: u64,
    /// The language the interface speaks, as the binary read it from the config
    /// file. [`Lang::En`] when nobody chose: an installation that has configured
    /// nothing has not chosen a language either.
    pub language: Lang,
    /// Whether a finished turn is closed with the line that says what it cost.
    /// On unless the config file says `turn_line = false`: the numbers are a fact
    /// about the run, and a reader has to be told to stop reading them.
    pub turn_line: bool,
}

impl Default for Options {
    fn default() -> Self {
        // A surface that was handed nothing still pins, still says nothing
        // about a window it was not told about, speaks English, and closes a turn
        // with what it cost.
        Options {
            sticky_prompt: true,
            context_limit: 0,
            language: Lang::default(),
            turn_line: true,
        }
    }
}

/// The postures `Shift+Tab`, the mode label and `/plan` turn through, in the
/// order a reader walks them.
///
/// The default gate comes first the way a session starts, then the posture that
/// plans without touching anything — one step from the default, because it is
/// the change a reader makes most often mid-task — then the two that let more
/// through, and the strictest last: a full circle should be a deliberate trip,
/// not one keystroke away from the default.
pub(crate) const MODES: [&str; 5] = ["ask", "plan", "accept-edits", "full-access", "read-only"];

/// The posture after `mode`; the first of the ring when this build does not know
/// the word the binary reported.
///
/// A word nobody here recognises is not a reason to stay put: the label has to
/// answer a press with something, and landing on the default is the one answer
/// that never widens what the gate lets through by accident.
pub(crate) fn next_mode(mode: &str) -> &'static str {
    match MODES.iter().position(|word| *word == mode) {
        Some(at) => MODES[(at + 1) % MODES.len()],
        None => MODES[0],
    }
}

pub(crate) struct App {
    pub(crate) header: HeaderInfo,
    /// What config asked for: the pin, and the window the gauge measures.
    pub(crate) options: Options,
    /// The transcript in arrival order. Wrapping happens at draw time, so
    /// the scroll arithmetic and the wrapping agree on the line count.
    pub(crate) entries: Vec<Entry>,
    pub(crate) input: String,
    pub(crate) busy: bool,
    pub(crate) tokens_in: u64,
    pub(crate) tokens_out: u64,
    /// What the turn in progress has spent so far, and whether the provider said
    /// anything at all: the session totals above cannot be read back out of a
    /// part of them, and a turn that reported nothing must not be drawn as a row
    /// of zeros. Both are cleared when a turn opens.
    pub(crate) turn_in: u64,
    pub(crate) turn_out: u64,
    pub(crate) turn_reported: bool,
    pub(crate) status: String,
    pub(crate) approval: Option<(String, String, Sender<ApprovalChoice>, usize)>,
    pub(crate) shark_error_until: Option<Instant>,
    /// The streamed entry still receiving fragments, when the last one is.
    /// Consecutive deltas append to it instead of opening a line per chunk.
    pub(crate) open_block: Option<OpenBlock>,
    /// First transcript line on screen, and how many the last frame could
    /// show. Only meaningful while `follow` is off.
    pub(crate) top: usize,
    pub(crate) viewport: usize,
    pub(crate) total: usize,
    /// Follow the tail until the reader scrolls away from it.
    pub(crate) follow: bool,
    /// Action groups folded down to their summary, keyed by the index of the
    /// group's first entry. A finished turn folds; Ctrl+E opens them again.
    pub(crate) folded: std::collections::BTreeSet<usize>,
    /// Items folded inside an open group, keyed by their entry index.
    pub(crate) folded_items: std::collections::BTreeSet<usize>,
    /// How long each finished turn's activity took, keyed by the entry that
    /// opens it, so its summary line can end with `· 12s`.
    pub(crate) durations: std::collections::BTreeMap<usize, std::time::Duration>,
    /// When the running turn started, so the loading line can say how long it
    /// has been going. `None` while nothing runs.
    pub(crate) busy_since: Option<Instant>,
    /// Mouse regions from the last frame: what was drawn is what a click can
    /// land on, so the two can never disagree.
    pub(crate) regions: Regions,
    /// The drag-selection the reader is making, painted over the finished
    /// frame so it reads on top of whatever it covers.
    pub(crate) selection: Option<Selection>,
    /// Screen row of each header from the last frame, and what it does.
    /// Every block on screen, as `(first row, last row, what a click does)`.
    pub(crate) headers: Vec<(u16, u16, transcript::Header)>,
    /// The chat area and the text on it, kept from the frame that was drawn so
    /// a released drag copies exactly what the reader saw.
    pub(crate) chat_area: Rect,
    pub(crate) chat_rows: Vec<String>,
    /// Where the mouse went down, so a release on the same header is a click
    /// and a drag is not.
    pub(crate) pressed: Option<(u16, u16)>,
    /// Every slash command and skill the run can offer, fixed at start-up.
    pub(crate) commands: Vec<palette::Item>,
    /// The popup, while the composer holds a command being typed.
    pub(crate) palette: Option<palette::Palette>,
    /// The rectangle the popup was drawn in on the last frame, while it was
    /// drawn at all: a press on one of its rows is a press on that row, so the
    /// box the frame used is what the next mouse event is measured against.
    /// `None` when the popup was closed or the frame was too short for it.
    pub(crate) palette_link: Option<Rect>,
    /// The last request's usage, which is what the context gauge measures: the
    /// totals beside it are the session's, and a window is not filled by them.
    pub(crate) last_usage: Option<(u64, u64)>,
    /// Whether the turn in progress has already shown the prompt that opened
    /// it. A user message after that was steered into the turn, not asked
    /// before it.
    pub(crate) turn_opened: bool,
    /// What this start has to say about itself rather than about the turn: the
    /// update check's one line, in the words the binary chose for it.
    ///
    /// It is the banner's, not the conversation's: it rides in a box beside the
    /// banner while the page is wide enough for one, so it never pushes the first
    /// answer down the page, and it is absent on almost every run, where it costs
    /// the frame no row at all.
    pub(crate) notice: Option<String>,
    /// The pin drawn over the last frame: the entry it stands for and where it
    /// landed, so a click can act on what the reader pointed at.
    pub(crate) sticky: Option<(usize, Rect)>,
    /// Page row of each prompt on the last frame, so a click on the pin scrolls
    /// to the question it names.
    pub(crate) prompt_rows: Vec<(usize, usize)>,
    /// The `← sessions` hint on the last frame, when it was painted.
    pub(crate) sessions_link: Option<Rect>,
    /// The `ctx` gauge on the last frame, when it painted one: a click there
    /// asks for the `/context` panel the way typing the command does.
    pub(crate) ctx_link: Option<Rect>,
    /// The model's name on the composer's top border, when the last frame drew
    /// one: the other way into the `/model` panel, and the only thing a reader
    /// can click to change which model answers.
    pub(crate) model_link: Option<Rect>,
    /// The `[high]` bracket beside that name, when the frame drew one: a press
    /// walks the thinking level, and the name keeps opening the panel.
    pub(crate) thinking_link: Option<Rect>,
    /// The gate's posture at the right of that border, when the frame drew one:
    /// a press turns the ring the way `Shift+Tab` does.
    pub(crate) mode_link: Option<Rect>,
    /// The `Ctrl+C huỷ` button on the running line, while a turn runs. A press
    /// there stops the turn, which is what a reader reaching for the line with a
    /// pointer means.
    pub(crate) cancel_link: Option<Rect>,
    /// The `↓ Jump to bottom` chip, while the last frame drew one: a press there
    /// takes the reader back to the tail, which is the trip `End` makes. `None`
    /// at the tail, where the chip is not drawn at all.
    pub(crate) jump_link: Option<Rect>,
    /// Messages typed while a turn ran, oldest first. Nothing is injected into a
    /// running turn behind the reader's back any more: the turn finishes, then
    /// the queue has its say.
    pub(crate) queue: queue::Queue,
    /// Where the queue strip drew its two buttons and its rows on the last
    /// frame, so a press lands on the cells the reader pointed at.
    pub(crate) queue_hits: Vec<(Rect, queue::Slot)>,
    /// A press asked to stop the turn. The press is answered deep inside the
    /// surface, where the channel that stops a turn is not in reach, so it
    /// leaves a flag and the event loop makes the same request `Ctrl+C` does.
    pub(crate) cancel_requested: bool,
    /// A press asked to send the head of the queue into the running turn: the
    /// same flag, for the same reason, and the same door as `Enter` on an empty
    /// composer.
    pub(crate) steer_queued: bool,
    /// A press asked for the trip out: the row of the `/` popup that ends the
    /// surface, which the loop leaves by the door `/quit` leaves by. Like the
    /// two above, the press is answered where the loop is not in reach.
    pub(crate) leave_requested: bool,
    /// The "Select Model" dock, while it is open over the composer.
    pub(crate) models: Option<model_panel::Panel>,
    /// The dock's model rows on the last frame, so a click selects the one the
    /// reader pointed at — or opens the form, when the row it landed on is the
    /// line that adds one.
    pub(crate) model_rows: Vec<(u16, model_panel::Hit)>,
    /// The dock's foot and form targets on the last frame: each button's cells
    /// on screen and what a press there does. The panel says where they are and
    /// what they mean; this module only turns a pointer into one of them.
    pub(crate) model_hits: Vec<(Rect, model_panel::Act)>,
    /// Where the `/context` dock drew its one button, while it is open.
    pub(crate) context_hits: Vec<Rect>,
    /// The "Skills" dock, while it is open over the composer.
    pub(crate) skills: Option<skills_panel::Panel>,
    /// The dock's skill rows and foot buttons on the last frame, so a click
    /// lands where the frame drew: the row under the pointer, and the button
    /// whose cells it fell in.
    pub(crate) skill_rows: Vec<(u16, skills_panel::Hit)>,
    /// Each button of the dock's foot on screen and what a press there asks for.
    pub(crate) skills_hits: Vec<(Rect, skills_panel::Act)>,
    /// The screen column the `●`/`○` stands on, while the dock drew one: the
    /// mark is a button of its own, so a press there toggles at once instead of
    /// taking the choosing press the rest of the row needs.
    pub(crate) skills_mark: Option<u16>,
    /// The switches this dock has made since it opened, by name: what `Enter`
    /// and `s` write down. A filter can hide the row that changed, so the
    /// decisions cannot be read back off the frame that is on screen.
    pub(crate) skill_pending: std::collections::BTreeMap<String, bool>,
    /// The "MCP" dock, while it is open over the composer.
    pub(crate) mcp: Option<mcp_panel::Panel>,
    /// The dock's server rows and foot buttons on the last frame, so a click lands
    /// where the frame drew: the row under the pointer, and the button whose cells
    /// it fell in.
    pub(crate) mcp_rows: Vec<(u16, mcp_panel::Hit)>,
    /// Each button of the dock's foot on screen and what a press there asks for.
    pub(crate) mcp_hits: Vec<(Rect, mcp_panel::Act)>,
    /// The screen column the `[x]`/`[ ]` stands on, while the dock drew one: the
    /// mark is a button of its own, so a press there toggles at once instead of
    /// taking the choosing press the rest of the row needs.
    pub(crate) mcp_mark: Option<u16>,
    /// The "Settings" dock, while it is open over the composer.
    pub(crate) settings: Option<settings_panel::Panel>,
    /// The dock's setting rows and foot buttons on the last frame, so a click lands
    /// where the frame drew: the row under the pointer, and the button whose cells
    /// it fell in.
    pub(crate) settings_rows: Vec<(u16, settings_panel::Hit)>,
    /// Each button of the dock's foot on screen and what a press there asks for.
    pub(crate) settings_hits: Vec<(Rect, settings_panel::Act)>,
    /// Where the model's window went, while the panel is open. The numbers are
    /// the binary's: the surface draws them and asks nothing else.
    pub(crate) context: Option<ContextBreakdown>,
    /// The todo list and the background jobs the status row sums up.
    pub(crate) activity: Activity,
    /// The session's plan, item by item, as the last `update_todos` wrote it.
    /// The bar above the composer names the step it holds as in progress, and the
    /// checklist that bar opens prints every step; [`Activity`] carries the same
    /// list summed up for the status row.
    pub(crate) plan: todo_bar::Plan,
    /// The `≡ x/y` bar on the last frame, while the run held a list: a press
    /// there opens the checklist, and a second press folds it again — the trip
    /// `Ctrl+T` makes. `None` when there is no plan, where no row is spent.
    pub(crate) todo_link: Option<Rect>,
    /// The plan the agent offered, while it is waiting for an answer: the words it
    /// used, the steps it recorded and the three choices. `None` when there is no
    /// offer, where the composer keeps the slot.
    pub(crate) plan_offer: Option<plan_panel::Panel>,
    /// The three answer areas of that panel on the last frame, so a press lands on
    /// the cells the reader pointed at: the panel says where they are and what
    /// they mean, and this module only turns a pointer into one of them.
    pub(crate) plan_hits: Vec<(Rect, plan_panel::Act)>,
    /// What the pointer is over, if it is over something that answers a click.
    /// Only a change here asks for a frame: a mouse crossing the screen would
    /// otherwise repaint the whole page for every cell it passed.
    pub(crate) hovered: Option<Hover>,
    /// A command the surface itself asked for — a click on a link — waiting for
    /// the event loop to hand it over as if it had been typed.
    pub(crate) pending_line: Option<String>,
    /// The Sessions page, while it is open over the conversation.
    pub(crate) page: Option<sessions::Page>,
    /// What the page painted last frame: the session rows and the folder rows
    /// a click can land on, and where the preview stood.
    pub(crate) page_rows: Vec<(u16, usize)>,
    pub(crate) page_folders: Vec<(u16, usize)>,
    pub(crate) page_folders_area: Rect,
    pub(crate) page_list: Rect,
    pub(crate) page_preview: Rect,
    /// The preview's conversation rows: the only part of the page a drag can
    /// select, and the only part whose rows are a click target.
    pub(crate) page_preview_text: Rect,
    /// The way back to the binary: the page's questions travel this channel,
    /// because the surface reads no store.
    pub(crate) requests: Option<Sender<UiRequest>>,
    /// The other way back: the answer to a plan the agent offered. It has a
    /// channel of its own because a decision is not a question about the store —
    /// it is an answer to the turn that just ended, and the loop that owns the
    /// turn waits on it the way it waits on a typed line.
    pub(crate) answers: Option<Sender<Decision>>,
    /// The preview the surface last asked for, so a held key on one row cannot
    /// queue the same question twice.
    pub(crate) preview_asked: Option<String>,
}

/// Which stream a run of deltas belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenBlock {
    Assistant,
    Thought,
}
