use super::*;

// ---------------------------------------------------------------------
// Live interface: real agent events over channels, no demo script.
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ApprovalChoice {
    Once,
    Always,
    Deny,
}

/// What the reader decided about the plan the agent offered.
///
/// Three answers rather than an approval, because they lead to three different
/// turns: running a plan executes it, revising it plans again with these words, and
/// cancelling runs nothing at all. The surface names the decision in its own
/// vocabulary and the binary spells it in the protocol's, so this crate learns
/// neither the wire's names nor what starting a turn costs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Decision {
    /// Execute the plan the agent offered.
    Run,
    /// Plan again, with the reader's own words in front of the model.
    Revise { feedback: String },
    /// Drop it: nothing runs, and the posture the session is in stands.
    Cancel,
}

/// What the surface asks the binary for while the Sessions page is open.
///
/// The TUI is the last crate in the chain and reads no store, so everything the
/// page shows travels one way and every question travels the other.
pub enum UiRequest {
    /// Send the stored sessions: the page was opened, or refreshed.
    List,
    /// Send the stored conversation of `id` for the page's right column.
    Preview(String),
    /// Open `id` here, or start a fresh session when the id is empty.
    Open(String),
    /// Put `id` in the drawer, or take it out: the store keeps the timestamp.
    Archive { id: String, archived: bool },
    /// Give `id` the reader's own name, which the store must remember so a
    /// title taken from its first message cannot win over it later.
    Rename { id: String, name: String },
    /// Mark `id` read or unread, for the `●` the list shows.
    Read { id: String, read: bool },
    /// Send the breakdown of the window for the `/context` panel: what the four
    /// fixed parts hold, what is spent on the conversation, and the reserve the
    /// agent compacts at.
    Context,
    /// Send the configured models, with the profile the session is running, for
    /// the `/model` panel.
    Models,
    /// Run the profile `id` in this session; `save` writes the choice to the
    /// config file, and `false` keeps it for this session only.
    ApplyModel {
        id: String,
        thinking: model_panel::Thinking,
        save: bool,
    },
    /// State `id`'s context window, or drop the override with an empty cell. The
    /// count travels as it was typed — `200000`, `128k`, blank — because what it
    /// means is the config crate's parse, and the surface has no second copy of it.
    SetContext { id: String, window: String },
    /// Set `id`'s thinking level.
    SetThinking {
        id: String,
        thinking: model_panel::Thinking,
    },
    /// Add a profile from the panel's form. `context` and `output` are the two
    /// token cells as typed, for the same reason [`UiRequest::SetContext`]'s window
    /// is.
    AddModel {
        id: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: String,
        output: String,
        thinking: model_panel::Thinking,
    },
    /// Write the panel's form over the profile the file already holds: `original`
    /// is the table the edit was filled from and `id` is what it is called
    /// afterwards, because an edit can rename it.
    UpdateModel {
        id: String,
        original: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: String,
        output: String,
        thinking: model_panel::Thinking,
    },
    /// Remove profile `id` from the config file.
    DeleteModel { id: String },
    /// Ask the endpoint at `base_url` what models it lists, authorised with the
    /// key `api_key_env` names. The surface resolves neither a URL nor an
    /// environment variable: both are the binary's, and the answer comes back as
    /// [`UiEvent::ModelsFetched`].
    FetchModels {
        base_url: String,
        api_key_env: String,
    },
    /// Send the discovered skills, with the one switch that decides whether each
    /// rides in the system prompt, for the `/skills` panel.
    Skills,
    /// Switch `name` on or off. `save` writes the decision to the config file,
    /// and `false` keeps it for this session only — the prompt still changes
    /// either way, which is what makes the row's tokens worth reading.
    SetSkill { name: String, on: bool, save: bool },
    /// Send the configured MCP servers, with the state each one is in and the tools
    /// each one offers, for the `/mcp` panel.
    Mcp,
    /// Switch server `id` on or off for this session: it is connected, or stopped
    /// and its tools taken off the surface, before the answer comes back. The config
    /// file is left alone — [`UiRequest::SaveMcp`] is what writes it down.
    SetMcp { id: String, on: bool },
    /// Write every switch the panel is showing into the config file, atomically, and
    /// apply the ones the session has not taken yet.
    ///
    /// The whole table travels rather than the rows the reader moved, because the
    /// panel holds what the session really is: a switch applied by an earlier
    /// `Space` and never written is exactly the row this has to pick up.
    SaveMcp { switches: Vec<(String, bool)> },
    /// List server `id`'s tools again, connecting it first if it is not connected:
    /// the dock's `r`.
    ReloadMcp { id: String },
    /// Send the four settings the `/settings` dock draws, as the config file and the
    /// gate hold them.
    Settings,
    /// Set one of them. `key` names the row — `language`, `auto_update`, `co_author`,
    /// `mode`, which is [`settings_panel::Item::key`] — and `value` is the word the
    /// config file spells the choice with.
    ///
    /// One request for the four rather than a variant each: the panel, the listing
    /// and the file name a setting the same way, so a row that moved and a key that
    /// was written cannot be two different rows.
    SetSetting { key: String, value: String },
    /// Set the gate's posture to `mode`, spelled the way the config file spells
    /// it: `ask`, `plan`, `accept-edits`, `full-access`, `read-only`.
    ///
    /// The surface cannot set it itself: the gate belongs to the agent, and the
    /// agent belongs to the binary. It says which word it wants and the binary
    /// answers with the one now in force as [`UiEvent::Mode`] — a title that
    /// named a posture the gate never took would be worse than no title.
    SetMode { mode: String },
}

pub enum UiEvent {
    /// A user message, as the agent received it: the prompt that opened the
    /// turn, or one steered in while it ran.
    User(String),
    Line(String),
    /// One line about the run itself, such as what the update check found.
    ///
    /// It is the banner's, not the conversation's: the surface draws it in a box
    /// beside the banner, so it says what it has to say without pushing the first
    /// answer down the page and without reading as something the agent wrote.
    /// A start with nothing to say sends nothing, and the box is not drawn at all.
    Notice(String),
    Thought(String),
    Assistant(String),
    /// A tool call (`ok: None`, `detail` is the raw arguments object) or its
    /// result (`ok: Some`, `detail` is the full output, summarized at draw).
    Tool {
        name: String,
        detail: String,
        ok: Option<bool>,
    },
    Usage {
        input: u64,
        output: u64,
    },
    Status(String),
    Approval {
        tool: String,
        arguments: String,
        reply: Sender<ApprovalChoice>,
    },
    /// The model answering changed, so the title over the composer can say
    /// which one it is now: `/model` used to leave the old name on screen.
    Model(String),
    /// The profile the session is really running, and how much that profile
    /// thinks, after `/model` moved the session to another one or renamed the
    /// one it was running.
    ///
    /// The name on the border is the model — what answers — and the bracket
    /// beside it is the level. The table a press on that bracket writes to is
    /// this profile's, so the surface has to be told which id is running: an
    /// id the session has already left is a change that is written and reaches
    /// nothing.
    Profile {
        id: String,
        thinking: String,
    },
    /// The stored sessions, newest first, for the page's folder and list
    /// columns.
    Sessions(Vec<sessions::Row>),
    /// The stored conversation of one session, for the page's right column.
    SessionPreview(sessions::Preview),
    /// Where the model's window went, for the `/context` panel.
    Context(ContextBreakdown),
    /// The configured models, and the profile this session is running: the
    /// panel marks that row, and the title over the composer reads it.
    Models {
        models: Vec<model_panel::Model>,
        current: String,
    },
    /// What the binary did with one of the panel's asks. `note` is the one line
    /// the panel prints back — what was written, or why it was refused — and
    /// the [`UiEvent::Models`] that follows carries whatever the write changed.
    ModelsApplied {
        id: String,
        note: Option<String>,
    },
    /// What the endpoint listed when the form asked: the model ids, each with the
    /// context window the endpoint stated for it, and the one line to print when
    /// there is something to say instead of a list — a missing key, an endpoint
    /// that does not offer the listing, a timeout, a body that is not a listing.
    ModelsFetched {
        ids: Vec<(String, Option<u32>)>,
        note: Option<String>,
    },
    /// The window the gauge and `/context` measure against, when the panel
    /// changed it: the footer cannot keep measuring a window nobody uses.
    ContextWindow(u64),
    /// The discovered skills, each with the switch that decides whether it
    /// rides in the system prompt, for the `/skills` panel.
    Skills {
        skills: Vec<skills_panel::Skill>,
    },
    /// What the binary did with the `/skills` panel's last ask. `note` is the
    /// one line the panel prints back — what was written, or why it was refused
    /// — and the [`UiEvent::Skills`] before it carries the new switches.
    SkillsApplied {
        note: Option<String>,
    },
    /// The configured MCP servers, each with its state and the tools it offers, for
    /// the `/mcp` panel.
    Mcp {
        servers: Vec<mcp_panel::Server>,
    },
    /// What the binary did with the `/mcp` panel's last ask. `note` is the one line
    /// the panel prints back — what was written, or why it was refused — and the
    /// [`UiEvent::Mcp`] before it carries the states it left behind.
    McpApplied {
        note: Option<String>,
    },
    /// The four settings the `/settings` dock draws, as the config file and the gate
    /// hold them: every change the dock makes is answered with this, so a row can only
    /// show a value the file really holds.
    Settings {
        values: settings_panel::Settings,
    },
    /// What the binary did with the `/settings` dock's last ask: `note` is the one
    /// line that says a change did not land — a write that failed, or a posture the
    /// gate kept for the turn in hand — and a change that landed says nothing, because
    /// the value on its row has already moved.
    SettingsApplied {
        note: Option<String>,
    },
    /// What the run is doing that deserves a number: the todo list and the
    /// background jobs, both as the binary reads them.
    Activity(Activity),
    /// The todo list itself, as the last `update_todos` wrote it.
    ///
    /// [`UiEvent::Activity`] says how far the run is; this says at what, because
    /// the bar above the composer names the step in hand and its checklist prints
    /// every step. It is sent on the calls that can change the list, including the
    /// one that empties it: an empty list is how a session says it has no plan,
    /// and the surface draws no bar at all for one.
    Todos(Vec<TodoItem>),
    /// A plan the agent finished writing and is offering: its words, and the steps
    /// it recorded, so the panel drawn from this has both halves of what the agent
    /// proposed rather than an answer it has to pair with a tool call.
    ///
    /// The plan waits for an answer — run it, revise it, drop it — and the surface
    /// asks nobody: a surface with no way to ask never receives this, and its turn
    /// ends where the offer would have arrived.
    Plan {
        plan: String,
        todos: Vec<TodoItem>,
    },
    /// A line the page says back, such as why an open was refused.
    PageNotice(String),
    /// One session's name, read after the list was sent: the page opens
    /// naming only the rows it could afford to read, and fills in the rest as
    /// they land.
    SessionName {
        id: String,
        name: String,
    },
    /// The agent moved to another session: the surface starts its page over
    /// with this header, because the conversation it was showing is not this
    /// session's any more.
    Session(HeaderInfo),
    /// The stored conversation of the session that just opened, so the reader
    /// sees where they are instead of an empty page. Sent right after
    /// [`UiEvent::Session`], in the same kinds the preview uses.
    SessionReplay(Vec<sessions::PreviewLine>),
    /// The thinking level the run is really at, after [`UiRequest::SetThinking`]
    /// named no profile: there is no table for a list to read it back from, so
    /// the binary says what the session's next request will send.
    Thinking(String),
    /// The posture the agent says it is running under, which is not always the one
    /// asked for: a turn that owns the gate keeps the posture it started with, and
    /// the title has to say so.
    ///
    /// The label over the composer draws this word and nothing else: no keystroke
    /// of this surface's own may name a posture, because the only thing that knows
    /// what the gate will let through is the agent that changed it.
    Mode(String),
    /// The language the interface speaks, after `/lang`. The binary owns the
    /// config file the choice is written to; this is the half that says the
    /// choice landed, so the next frame is drawn in it.
    Language(Lang),
    TurnDone,
}
