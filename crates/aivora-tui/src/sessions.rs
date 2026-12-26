//! The Sessions page: what a stored session looks like to the surface, and the
//! state of the page that lists them.
//!
//! The TUI is the last crate in the chain and imports nothing from the
//! workspace, so the binary hands it sessions in these words — [`Row`], with a
//! [`Preview`] on request — and this module owns everything that is true
//! without a terminal: which folder a session belongs to, what a search keeps,
//! where the selection is, and what a key means.
//!
//! Nothing here reads the store, knows a pid or draws a cell.

use crate::lang::{self, Lang};

/// What a session is doing, as far as the surface can tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// No live turn, nothing stored to report: `○`.
    #[default]
    Idle,
    /// A turn is running — this surface's own, or another process's: `◉`.
    Working,
    /// The process driving it stopped mid-turn: `⊗`.
    Failed,
}

/// One session as the page lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    /// The title to show; the binary sends the store's display title.
    pub title: String,
    /// The directory the session was created in, as stored.
    pub cwd: String,
    /// The model it last ran with, empty when the store never recorded one.
    pub model: String,
    /// Messages in the store.
    pub messages: u64,
    /// Seconds since the Unix epoch of the last write, for the relative time.
    pub updated: i64,
    pub state: State,
    /// The pid whose lease is fresh, when another live process holds it: `◐`.
    pub open_elsewhere: Option<u32>,
    /// Its working directory is not on this disk any more. Hidden unless the
    /// reader asks for gone folders: a session whose project was deleted is
    /// noise in a list of projects.
    pub gone: bool,
    /// The reader has not looked at it since its last turn ended: `●`.
    ///
    /// The store owns this bit because it outlives the process: a turn that
    /// finishes while the page is closed still leaves the reader something to
    /// come back to, and only the store can remember that. Opening the session
    /// clears it.
    pub unread: bool,
    /// Archived: filed away rather than deleted. Nothing about the session or
    /// its conversation changes, so it can be got back whole.
    pub archived: bool,
    /// The session that started this one, when the store recorded one.
    ///
    /// `None` means the store never recorded a starter, which is every session
    /// today: the page draws such a row at the top, and never guesses a parent
    /// from a title that happens to look like another session's.
    pub parent: Option<String>,
    /// The git branch of its working directory, empty when the store has none.
    /// A directory outside a repository has no branch, and a session recorded
    /// before the store kept one has none either, so empty is the honest answer
    /// for both and the preview leaves the line out.
    pub branch: String,
    /// The input and output tokens the provider reported for it, summed over
    /// its turns: `None` when the store never recorded any.
    ///
    /// Never `Some((0, 0))` for a session that has not reported: a reader
    /// reading zero would believe the session ran for free instead of not
    /// knowing.
    pub tokens: Option<(u64, u64)>,
}

/// How much attention a session is asking for, most first.
///
/// The variants are declared in Vibe's order and the derived `Ord` is what
/// ranks them, so the order of the lines below *is* the rule: the first variant
/// is the loudest. Every place that needs the worst of several marks takes the
/// minimum, and the derived order is what makes `.min()` mean "the loudest".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attention {
    /// Another live process holds the lease: `◐`. Nothing here can drive it.
    OpenElsewhere,
    /// The current session is waiting on the reader — an approval or a
    /// question is open — so the reader is the one being waited for: `◎`.
    ///
    /// This is a fact about the surface, not about the row: the store has no
    /// column for it. [`Page::attention`] puts it on the current session while
    /// the surface says it is waiting, and [`Row::attention`] never answers it.
    Waiting,
    /// A turn is running: `◉`.
    Working,
    /// The process driving it stopped mid-turn: `⊗`.
    Failed,
    /// The turn ended and the reader has not looked since: `●`.
    Unread,
    /// Nothing to report: `○`.
    NothingNew,
}

impl Attention {
    pub fn glyph(self) -> char {
        match self {
            Attention::OpenElsewhere => '◐',
            Attention::Waiting => '◎',
            Attention::Working => '◉',
            Attention::Failed => '⊗',
            Attention::Unread => '●',
            Attention::NothingNew => '○',
        }
    }
}

impl Row {
    /// The glyph that says what the session is doing.
    ///
    /// This answers from the row alone, so a waiting current session — which
    /// only the page can know about — reads here as it does in the store. The
    /// view asks [`Page::glyph`] instead, which is the same ladder with the
    /// page's own state on top.
    pub fn glyph(&self) -> char {
        self.attention().glyph()
    }

    /// What this session is asking of the reader, from the row alone, most
    /// attention first.
    pub fn attention(&self) -> Attention {
        // A session another process holds cannot be driven here whatever it is
        // doing over there, so it outranks every state of its own.
        if self.open_elsewhere.is_some() {
            return Attention::OpenElsewhere;
        }
        match self.state {
            State::Working => Attention::Working,
            State::Failed => Attention::Failed,
            // A finished turn the reader has not seen is worth a mark; a
            // finished turn they have seen is worth nothing.
            State::Idle if self.unread => Attention::Unread,
            State::Idle => Attention::NothingNew,
        }
    }

    /// The name the page shows.
    ///
    /// The id is never a name: the binary sends the store's title, else the
    /// first line of the session's first message, else [`UNTITLED`], so a row
    /// reads as something a person wrote.
    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() {
            UNTITLED
        } else {
            &self.title
        }
    }

    /// The last component of its directory: which project this session is in,
    /// in one word, the way the middle column names it.
    pub fn folder(&self) -> String {
        self.cwd
            .split(['/', '\\'])
            .rfind(|part| !part.is_empty())
            .map(str::to_string)
            .unwrap_or_default()
    }
}

/// What the right-hand column shows about the selected session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub id: String,
    /// `(label, value)` in the order the page prints them. The binary leaves out
    /// what the store never recorded rather than inventing it.
    pub facts: Vec<(String, String)>,
    /// The stored conversation, oldest first.
    pub lines: Vec<PreviewLine>,
}

/// One stored line, with what wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewLine {
    pub kind: Kind,
    pub text: String,
}

/// Who wrote a line of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A prompt the reader sent: drawn with `>`.
    User,
    /// A prompt spoken into a turn that was already running: drawn with `↳`, the
    /// same mark the transcript gives it. The store keeps it as an ordinary user
    /// message, so this is a reading of where it landed — a message that arrived
    /// after the turn had already done something is a steer, not a new question.
    Steer,
    /// The agent's answer.
    Agent,
    /// One step the agent took. Steps in a row fold into one row.
    Tool,
    /// What a step answered. It folds with its call, and is not a step of its
    /// own: a summary that counted both would tell the reader it did twice the
    /// work it did.
    ToolResult,
    /// Anything the harness wrote.
    Note,
}

/// A row of the preview as it is drawn: a stored line, or a run of tool steps
/// folded into one row the reader can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewRow {
    Line {
        kind: Kind,
        text: String,
    },
    /// A run of consecutive tool steps, from `first` line and `count` long.
    Steps {
        first: usize,
        count: usize,
        open: bool,
    },
}

/// Which column the keys act on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Column {
    Folders,
    #[default]
    Sessions,
}

/// What a key asks the page to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Move the selection in the active column.
    Step(isize),
    /// Go to the folder column.
    ToFolders,
    /// Go back to the session list.
    ToSessions,
    /// Open the selected session.
    Open,
    /// Start a new session.
    New,
    /// Start typing a search.
    Search,
    /// Close the page.
    Close,
}

/// One line of the left column: a folder and how many sessions it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    /// `None` is the row that stands for every directory; `Some("")` would be a
    /// session with no directory, which the store never writes.
    pub path: Option<String>,
    /// The project's own name, which nobody translates. The row that stands for
    /// every directory carries a placeholder here and is named by the view, in
    /// the language the page speaks, because a row that means "all of them" is
    /// the page's word rather than a folder's.
    pub label: String,
    pub count: usize,
    /// The most attention any session inside is asking for, which is what the
    /// mark before the count says.
    pub attention: Attention,
}

/// What a session with no title and no conversation is called.
pub const UNTITLED: &str = "Untitled session";

/// What the filter line under the search offers, and how the list is ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filters {
    pub sort: Sort,
    /// Show the archived sessions and only them, the way Vibe's `. archived`
    /// does: the list is either the work in front of the reader or the drawer
    /// they filed things into, never a mixture where a stale session hides
    /// among the live ones.
    pub archived: bool,
    /// Only the sessions of the folder this process runs in.
    pub this_folder: bool,
    /// Sessions whose directory is not on this disk any more.
    pub gone: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Filters {
            sort: Sort::Activity,
            archived: false,
            this_folder: false,
            gone: false,
        }
    }
}

/// How the middle column is ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// Newest write first, which is what a reader wants of a work list.
    Activity,
    /// By name, for finding one that is known.
    Name,
}

/// Where a session row sits among its family.
///
/// A session that another session started is drawn one level in, under the one
/// that started it, with the branch mark that says whether it is the last of
/// them: the reader's eye follows a group by its marks, not by guessing which
/// indented row belongs to which parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A top-level row: nobody started it, or the starter is not listed.
    Root,
    /// Under its parent, with a sibling still to come: `├`.
    Middle,
    /// Under its parent, and the last of its siblings: `└`.
    Last,
}

impl Place {
    /// Whether the row is drawn one level in. The view asks this rather than
    /// matching on the three cases when all it needs is the indent.
    pub fn indented(self) -> bool {
        !matches!(self, Place::Root)
    }
}

/// One line of the middle column: a group's header, or a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListLine {
    Header {
        label: String,
        count: usize,
    },
    Session {
        /// An index into [`Page::visible`].
        at: usize,
        /// Where the row sits in its family, which decides its indent and its
        /// `├` or `└`.
        place: Place,
        /// Children folded away under this row, for the `+N` it carries: zero
        /// when it has none, and zero while its group is open because then they
        /// are drawn on lines of their own.
        hidden: usize,
    },
}

/// Put one block of visible sessions in drawing order: every session that
/// nobody in the block started, and then the ones it did start, or nothing of
/// them while the reader has the group folded.
///
/// A block is the whole list, or the sessions of one folder. A session is a
/// child only when the session that started it is in the same block and is not
/// itself a child, which gives three rules worth spelling out:
///
/// - One level. A session started by a session that was itself started is drawn
///   at the top: Aivora has no fork or clone action yet, so a chain that deep
///   cannot be made here, and a guessed depth would be a fiction.
/// - A parent that is not in the block does not exist as far as the list is
///   concerned, so its children are drawn as ordinary rows. This covers the
///   parent being filtered out by a search, archived, or in another folder's
///   group: an indent under a row that is not on screen says nothing.
/// - Where two sessions name each other, neither is a child and both are drawn
///   at the top. The page cannot tell which is the parent, and putting one under
///   the other would invent the answer.
///
/// The folded set is by id, so a group stays folded across a refresh that
/// reorders the list under it.
fn place_families(
    visible: &[&Row],
    block: &[usize],
    folded: &std::collections::BTreeSet<String>,
) -> Vec<(usize, Place, usize)> {
    let parent_at: Vec<Option<usize>> = block
        .iter()
        .map(|at| {
            let row = visible[*at];
            // A session cannot have started itself; that is a store fault, and
            // an indent under itself would draw a session twice.
            let id = row.parent.as_deref().filter(|id| *id != row.id)?;
            block.iter().position(|other| visible[*other].id == id)
        })
        .collect();
    // One level: a parent that is itself a child is not a parent here.
    let parent_at: Vec<Option<usize>> = (0..block.len())
        .map(|pos| parent_at[pos].filter(|parent| parent_at[*parent].is_none()))
        .collect();

    let mut out: Vec<(usize, Place, usize)> = Vec::new();
    for pos in 0..block.len() {
        if parent_at[pos].is_some() {
            continue;
        }
        // Children keep the order the list is sorted in, so the group reads the
        // same way as the rows around it.
        let children: Vec<usize> = (0..block.len())
            .filter(|candidate| parent_at[*candidate] == Some(pos))
            .collect();
        let closed = folded.contains(&visible[block[pos]].id);
        out.push((
            block[pos],
            Place::Root,
            if closed { children.len() } else { 0 },
        ));
        if closed {
            continue;
        }
        for (nth, child) in children.iter().enumerate() {
            // The last child carries `└` and the others `├`, so the group's foot
            // is where its last row is.
            let place = match nth + 1 == children.len() {
                true => Place::Last,
                false => Place::Middle,
            };
            out.push((block[*child], place, 0));
        }
    }
    out
}

/// The page's state: what the binary sent, what the reader typed, and where the
/// selection is.
#[derive(Clone, Debug, Default)]
pub struct Page {
    rows: Vec<Row>,
    /// The session this process is driving: `this folder` filters by its
    /// directory, and the list marks its row.
    current: String,
    filters: Filters,
    query: String,
    searching: bool,
    column: Column,
    /// The chosen folder, by `cwd`; `None` is `All`.
    folder: Option<String>,
    /// Index into the folder column's rows.
    folder_at: usize,
    /// Index into the visible sessions.
    selected: usize,
    /// First visible session row.
    top: usize,
    preview: Option<Preview>,
    /// Runs of tool steps the reader opened, keyed by the line they start on.
    open_steps: std::collections::BTreeSet<usize>,
    /// First visible preview line.
    preview_top: usize,
    /// Rows the session list can show, from the last frame.
    viewport: usize,
    notice: Option<String>,
    /// The surface is waiting on the reader for the current session: an
    /// approval or a question is open. Only the surface knows this, so it says
    /// so through [`Page::set_waiting`] and the page puts `◎` on that one row.
    waiting: bool,
    /// Whether the default folds have been applied, so a refresh does not undo
    /// a group the reader opened by hand.
    folded_once: bool,
    /// Parents whose children the reader folded away, by session id. Held by id
    /// rather than by position because a refresh reorders the list under it,
    /// and a fold that moved to another session would be worse than no fold.
    folded: std::collections::BTreeSet<String>,
    /// The rename field while it is open: the session it renames, and what the
    /// reader has typed so far.
    rename: Option<(String, String)>,
    /// Names the reader gave on this page, by session id. A refresh re-sends
    /// the store's title, and a session whose first prompt could not be read
    /// comes back as the placeholder; the reader's own name outranks both, so
    /// it is kept here and put back over a placeholder.
    named: std::collections::BTreeMap<String, String>,
    /// Whether the key help is unfolded over the page.
    help: bool,
    /// The language this page speaks.
    ///
    /// The page owns it rather than being handed one per frame because two of
    /// its surfaces read it at different moments: the view draws the key line
    /// and the help screen from it, and a refusal a key press leaves behind is
    /// worded from it long after the frame that drew the key was gone. English
    /// until a caller says otherwise, which is the language an installation
    /// that configured nothing reads.
    lang: Lang,
}

impl Page {
    /// A page showing `rows`, with the selection on `current` when it is
    /// there: the session the reader came from is what they see first.
    pub fn new(rows: Vec<Row>, current: &str) -> Page {
        let mut page = Page {
            rows,
            current: current.to_string(),
            ..Page::default()
        };
        page.select_current(current);
        if page.rows.iter().any(|row| row.parent.is_some()) {
            page.fold_families();
        }
        page
    }

    /// The language this page speaks.
    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// Speak `lang` from now on: the key line, the help screen, the words each
    /// mark is explained with and the refusals the page says back all follow it
    /// from the next frame, without the list being read again.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    /// The same page, speaking `lang`: what a caller that opens it and knows the
    /// run's language uses, so nothing is drawn in the default language first.
    pub fn with_lang(mut self, lang: Lang) -> Page {
        self.lang = lang;
        self
    }

    /// Name a row whose name arrived after the list did. A session the binary
    /// could not afford to read when the page opened is listed as
    /// [`UNTITLED`] and named here once the read lands, so a reader is never
    /// left looking at a placeholder for a session that has a name.
    ///
    /// A name the reader gave on this page outranks a placeholder that arrives
    /// afterwards: the two can cross when a rename is persisted while the list
    /// is still reading first prompts, and the name the reader chose is the one
    /// they asked for. Any other name lands here, because a title the store
    /// really holds is news whatever the page thinks it knows.
    pub fn rename(&mut self, id: &str, name: String) {
        if name.trim().is_empty() {
            return;
        }
        let placeholder = name.trim() == UNTITLED;
        if placeholder && self.named.contains_key(id) {
            return;
        }
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.title = name;
        }
    }

    /// Put a name the reader confirmed in place of the store's title.
    ///
    /// This is [`Page::rename`] plus the page remembering that the choice was
    /// the reader's: the row reads as the new name from here on, and a
    /// placeholder that lands later — because the binary re-read the list and
    /// could not afford this session's first prompt — is not allowed to undo
    /// it. A blank name names nothing and is refused, so a stray Enter cannot
    /// wipe a title; [`UNTITLED`] is refused too, being the page's own word for
    /// "no name", and the binary is still the one that persists whatever this
    /// puts on the row.
    pub fn apply_rename(&mut self, id: &str, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() || name == UNTITLED {
            return;
        }
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.title = name.clone();
            self.named.insert(id.to_string(), name);
        }
    }

    /// Replace the list, keeping the reader where they were: a session that is
    /// still listed stays selected, and one that vanished falls back to its
    /// neighbour.
    pub fn set_rows(&mut self, rows: Vec<Row>, current: &str) {
        let was = self.selected_row().map(|row| row.id.clone());
        self.rows = rows;
        self.current = current.to_string();
        // A refresh re-sends the store's titles, and the rows the binary could
        // not afford to read come back as the placeholder. A name the reader
        // gave on this page is the one they asked for, so it goes back on top:
        // the list must not undo a rename because it re-read itself.
        for (id, name) in &self.named {
            if let Some(row) = self.rows.iter_mut().find(|row| row.id == *id) {
                if row.title.trim().is_empty() || row.title.trim() == UNTITLED {
                    row.title = name.clone();
                }
            }
        }
        match was.and_then(|id| self.visible().iter().position(|row| row.id == id)) {
            Some(at) => self.selected = at,
            None => self.select_current(current),
        }
        self.clamp();
        if !self.folded_once && self.rows.iter().any(|row| row.parent.is_some()) {
            self.fold_families();
        }
    }

    /// Point the selection at `current`, in whichever folder it lives.
    pub fn select_current(&mut self, current: &str) {
        self.current = current.to_string();
        self.folder = None;
        self.folder_at = 0;
        match self.visible().iter().position(|row| row.id == current) {
            Some(at) => self.selected = at,
            None => self.selected = 0,
        }
        self.clamp();
    }

    /// What the session is asking of the reader, with the one thing only the
    /// page knows on top: while the surface is waiting on the reader, the
    /// current session is the one being waited for, and `◎` says so.
    ///
    /// The ladder is Vibe's, and it is applied here rather than in [`Row`]
    /// because the store cannot record it: an approval or a question lives in
    /// this process and dies with it. A session another process holds still
    /// outranks it — nobody here can answer for a session this process does not
    /// drive.
    pub fn attention(&self, row: &Row) -> Attention {
        if row.open_elsewhere.is_some() {
            return Attention::OpenElsewhere;
        }
        if self.waiting && row.id == self.current {
            return Attention::Waiting;
        }
        row.attention()
    }

    /// The mark the list draws before the session: [`Page::attention`] as one
    /// character, so the mark and the status line under it cannot disagree.
    pub fn glyph(&self, row: &Row) -> char {
        self.attention(row).glyph()
    }

    /// Say whether the surface is waiting on the reader for the current
    /// session. The surface calls this on every frame it draws the page, so a
    /// gate that opens or closes while the page is up is painted at once.
    pub fn set_waiting(&mut self, waiting: bool) {
        self.waiting = waiting;
    }

    /// Whether the surface is waiting on the reader; what the view paints `◎`
    /// from.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// The list the binary sent, newest first as it arrives.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The session this process is driving.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// The filters as they stand.
    pub fn filters(&self) -> Filters {
        self.filters
    }

    /// The sessions the page shows: the chosen folder and this folder's own
    /// filter, then whether gone folders are wanted, then the archived drawer,
    /// then the search, then the sort.
    ///
    /// The archived flag cuts both ways, as it does in Vibe: off, the list is
    /// the work in front of the reader and nothing filed away; on, it is the
    /// drawer and nothing else. The current session can therefore be absent
    /// from the list while the drawer is open, which is the honest answer —
    /// it is not in the drawer.
    pub fn visible(&self) -> Vec<&Row> {
        let query = self.query.trim().to_lowercase();
        let mine = self
            .rows
            .iter()
            .find(|row| row.id == self.current)
            .map(|row| row.cwd.clone());
        let mut rows: Vec<&Row> = self
            .rows
            .iter()
            .filter(|row| match &self.folder {
                Some(dir) => &row.cwd == dir,
                None => true,
            })
            .filter(|row| match (&self.filters.this_folder, &mine) {
                (true, Some(dir)) => &row.cwd == dir,
                (true, None) => false,
                (false, _) => true,
            })
            // A session whose project is not on disk any more is noise in a
            // list of projects, so it waits for the reader to ask for it.
            .filter(|row| !row.gone || self.filters.gone)
            .filter(|row| row.archived == self.filters.archived)
            .filter(|row| {
                query.is_empty()
                    || row.name().to_lowercase().contains(&query)
                    || row.id.to_lowercase().contains(&query)
                    || row.folder().to_lowercase().contains(&query)
            })
            .collect();
        match self.filters.sort {
            Sort::Activity => rows.sort_by_key(|row| std::cmp::Reverse(row.updated)),
            Sort::Name => rows.sort_by_key(|row| row.name().to_lowercase()),
        }
        rows
    }

    /// The folder column: `All` first, then every directory with its count and
    /// its mark, most sessions first and ties broken by name so the order is
    /// stable.
    ///
    /// The count and the mark are of everything the store holds, like the
    /// search: the column says which project has work in it, and a folder whose
    /// count fell to zero because a filter was on would read as a project
    /// nobody ever worked in. The marks are taken through [`Page::attention`],
    /// so the current session waiting on the reader marks its folder as well as
    /// its row.
    pub fn folders(&self) -> Vec<Folder> {
        let mut folders: Vec<Folder> = Vec::new();
        let mut by_dir: Vec<(String, usize, Attention)> = Vec::new();
        for row in &self.rows {
            let attention = self.attention(row);
            match by_dir.iter_mut().find(|(dir, _, _)| *dir == row.cwd) {
                Some((_, count, mark)) => {
                    *count += 1;
                    *mark = (*mark).min(attention);
                }
                None => by_dir.push((row.cwd.clone(), 1, attention)),
            }
        }
        let all = self
            .rows
            .iter()
            .map(|row| self.attention(row))
            .min()
            .unwrap_or(Attention::NothingNew);
        folders.push(Folder {
            path: None,
            label: "All".to_string(),
            count: self.rows.len(),
            attention: all,
        });
        by_dir.sort_by(|(a_dir, a_count, _), (b_dir, b_count, _)| {
            b_count.cmp(a_count).then_with(|| {
                let a = a_dir
                    .split(['/', '\\'])
                    .rfind(|part| !part.is_empty())
                    .unwrap_or(a_dir);
                let b = b_dir
                    .split(['/', '\\'])
                    .rfind(|part| !part.is_empty())
                    .unwrap_or(b_dir);
                a.cmp(b)
            })
        });
        folders.extend(by_dir.into_iter().map(|(dir, count, attention)| {
            Folder {
                label: dir
                    .split(['/', '\\'])
                    .rfind(|part| !part.is_empty())
                    .unwrap_or(&dir)
                    .to_string(),
                path: Some(dir),
                count,
                attention,
            }
        }));
        folders
    }

    /// The middle column as it is drawn: a folder's sessions, each group under
    /// its own header while the page is showing more than one folder, and each
    /// session's children under it.
    pub fn lines(&self) -> Vec<ListLine> {
        let visible = self.visible();
        if self.folder.is_some() || self.filters.this_folder {
            let block: Vec<usize> = (0..visible.len()).collect();
            return self.placed(&visible, &block);
        }
        let mut out: Vec<ListLine> = Vec::new();
        // The folders in the order the left column shows them, so a reader can
        // follow one list down and the other across.
        for folder in self.folders().into_iter().skip(1) {
            let label = folder.path.clone().unwrap_or_default();
            let members: Vec<usize> = visible
                .iter()
                .enumerate()
                .filter(|(_, row)| row.cwd == label)
                .map(|(at, _)| at)
                .collect();
            if members.is_empty() {
                continue;
            }
            out.push(ListLine::Header {
                label: folder.label,
                count: members.len(),
            });
            out.extend(self.placed(&visible, &members));
        }
        out
    }

    /// The lines of one block of the list — the whole list, or one folder's
    /// sessions — with each family together and the `+N` of a folded group.
    fn placed(&self, visible: &[&Row], block: &[usize]) -> Vec<ListLine> {
        place_families(visible, block, &self.folded)
            .into_iter()
            .map(|(at, place, hidden)| ListLine::Session { at, place, hidden })
            .collect()
    }

    /// The visible sessions the list actually draws, in the order it draws
    /// them. A child folded away under its parent is not among them, so nothing
    /// that moves the cursor may land on one.
    fn drawn(&self) -> Vec<usize> {
        self.lines()
            .into_iter()
            .filter_map(|line| match line {
                ListLine::Session { at, .. } => Some(at),
                ListLine::Header { .. } => None,
            })
            .collect()
    }

    /// Which line of the list the selected session sits on.
    pub fn selected_line(&self) -> usize {
        self.lines()
            .iter()
            .position(|line| matches!(line, ListLine::Session { at, .. } if *at == self.selected))
            .unwrap_or(0)
    }

    /// The header of the group the row at line `line` belongs to, and the line
    /// that header was written on: the view pins it while its group is in view.
    pub fn header_for(&self, line: usize) -> Option<(usize, String, usize)> {
        let lines = self.lines();
        let mut header: Option<(usize, String, usize)> = None;
        for (at, entry) in lines.iter().enumerate() {
            match entry {
                ListLine::Header { label, count } => {
                    header = Some((at, label.clone(), *count));
                }
                ListLine::Session { .. } if at >= line => {
                    return header;
                }
                ListLine::Session { .. } => {}
            }
        }
        header
    }

    /// The session under the cursor, if the list has one.
    pub fn selected_row(&self) -> Option<&Row> {
        let visible = self.visible();
        visible.get(self.selected).copied()
    }

    /// Where the cursor is, in the visible sessions.
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// How far the list is scrolled, in lines.
    pub fn top(&self) -> usize {
        self.top
    }

    /// How far the preview is scrolled.
    pub fn preview_top(&self) -> usize {
        self.preview_top
    }

    /// The search text as typed.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether the search field has the keys.
    pub fn searching(&self) -> bool {
        self.searching
    }

    /// Which column the keys act on.
    pub fn column(&self) -> Column {
        self.column
    }

    /// The chosen folder's row in the left column.
    pub fn folder_at(&self) -> usize {
        self.folder_at
    }

    /// The conversation of the session under the cursor, when the binary has
    /// sent it.
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// One line of feedback at the foot of the page.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Replace the notice: the binary's answer to an open, or a refusal.
    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    /// Send the preview the binary loaded. A preview for a session the reader
    /// has already left is dropped, so a slow load cannot speak for the wrong
    /// row.
    pub fn set_preview(&mut self, preview: Preview) {
        let wanted = self.selected_row().map(|row| row.id.clone());
        if wanted.as_deref() == Some(preview.id.as_str()) || wanted.is_none() {
            self.preview_top = 0;
            self.preview = Some(preview);
        }
    }

    /// Whether the selected session still needs its preview: the binary asks
    /// for one when this says so.
    pub fn wants_preview(&self) -> Option<&str> {
        let row = self.selected_row()?;
        match &self.preview {
            Some(preview) if preview.id == row.id => None,
            _ => Some(row.id.as_str()),
        }
    }

    /// Move the selection, clamped instead of wrapping so a held key cannot
    /// leave the list looking alive while going nowhere. Headers are not rows:
    /// the cursor steps over them.
    ///
    /// The step counts sessions in the order the list is sorted in, and a child
    /// whose group is folded is skipped in the direction the reader was going:
    /// the cursor must not land on a row that is not on screen, and the arrow
    /// keys must move it as many rows as the reader pressed.
    pub fn step(&mut self, by: isize) {
        match self.column {
            Column::Folders => {
                let last = self.folders().len().saturating_sub(1);
                self.folder_at = (self.folder_at as isize + by).clamp(0, last as isize) as usize;
            }
            Column::Sessions => {
                let drawn = self.drawn();
                if drawn.is_empty() {
                    return;
                }
                let last = self.visible().len().saturating_sub(1) as isize;
                let direction = by.signum();
                let mut next = (self.selected as isize + by).clamp(0, last) as usize;
                while !drawn.contains(&next) {
                    let candidate = next as isize + direction;
                    if direction == 0 || candidate < 0 || candidate > last {
                        // Nothing drawn left in that direction: the cursor stops
                        // on the row it would have been settled on anyway.
                        next = self.anchor(&drawn);
                        break;
                    }
                    next = candidate as usize;
                }
                let before = self.selected;
                self.selected = next;
                if self.selected != before {
                    // The preview answered for the row that was under the
                    // cursor, not for this one: dropping it is what keeps the
                    // right column from describing the previous session.
                    self.preview = None;
                }
                self.clamp();
            }
        }
    }

    /// Choose the folder under the cursor and show its sessions.
    pub fn enter_folder(&mut self) {
        let folders = self.folders();
        let chosen = folders.get(self.folder_at).cloned();
        self.folder = chosen.and_then(|folder| folder.path);
        self.selected = 0;
        self.top = 0;
        self.column = Column::Sessions;
        self.preview = None;
        self.clamp();
    }

    /// A click on a folder row of the left column: choose it and show its
    /// sessions, exactly as `Enter` would.
    pub fn click_folder(&mut self, at: usize) {
        if at < self.folders().len() {
            self.folder_at = at;
            self.enter_folder();
        }
    }

    /// A click on a session row of the middle column. Answers whether it was
    /// already the selected session, which is the caller's cue to open it: a
    /// click selects, a second click goes in.
    pub fn click_session(&mut self, at: usize) -> bool {
        if at >= self.visible().len() {
            return false;
        }
        let again = at == self.selected && self.column == Column::Sessions;
        if !again {
            self.preview = None;
        }
        self.selected = at;
        self.column = Column::Sessions;
        self.clamp();
        again
    }

    /// Go back to the folder column.
    pub fn to_folders(&mut self) {
        self.column = Column::Folders;
    }

    /// Go to the session list, keeping the folder.
    pub fn to_sessions(&mut self) {
        self.column = Column::Sessions;
    }

    /// Cycle the sort between activity and name.
    pub fn toggle_sort(&mut self) {
        self.filters.sort = match self.filters.sort {
            Sort::Activity => Sort::Name,
            Sort::Name => Sort::Activity,
        };
        self.selected = 0;
        self.top = 0;
        self.preview = None;
        self.clamp();
    }

    /// Show or hide the sessions of the folder this process runs in.
    pub fn toggle_this_folder(&mut self) {
        self.filters.this_folder = !self.filters.this_folder;
        self.selected = 0;
        self.top = 0;
        self.preview = None;
        self.clamp();
    }

    /// Show or hide folders that are not on this disk any more.
    pub fn toggle_gone(&mut self) {
        self.filters.gone = !self.filters.gone;
        self.selected = 0;
        self.top = 0;
        self.preview = None;
        self.clamp();
    }

    /// Switch the list between the work in front of the reader and the drawer
    /// of sessions they filed away.
    ///
    /// This is not a flag that hides nothing: turning it on takes the archived
    /// sessions out of the ordinary list and shows only them, and turning it off
    /// puts them back. Nothing is stored or dropped here — the page only reads
    /// the `archived` the binary sends.
    pub fn toggle_archived(&mut self) {
        self.filters.archived = !self.filters.archived;
        self.selected = 0;
        self.top = 0;
        // Every filter that re-cuts the list drops the preview: it answered for
        // the row that used to be under the cursor.
        self.preview = None;
        self.clamp();
    }

    /// The rename field as it stands, while it is open: what the reader has
    /// typed so far. `None` says the list has the keys.
    pub fn rename_input(&self) -> Option<&str> {
        self.rename.as_ref().map(|(_, text)| text.as_str())
    }

    /// Open the rename field on the session under the cursor.
    ///
    /// It starts filled with the name the session has, so a reader correcting one
    /// word does not retype the line, and empty when the row has no name yet —
    /// the placeholder is the page's word for "no name", not something to edit.
    /// With nothing selected there is nothing to rename and the field stays
    /// shut, which is why this answers whether it opened.
    pub fn begin_rename(&mut self) -> bool {
        let Some(row) = self.selected_row() else {
            return false;
        };
        let id = row.id.clone();
        let title = row.title.trim();
        let text = match title.is_empty() || title == UNTITLED {
            true => String::new(),
            false => title.to_string(),
        };
        self.rename = Some((id, text));
        true
    }

    /// Add a character to the rename field. A title is one line, and the field is
    /// only open while [`Page::begin_rename`] said so, so a stray key with the
    /// field shut types nothing.
    pub fn type_rename(&mut self, character: char) {
        if let Some((_, text)) = self.rename.as_mut() {
            text.push(character);
        }
    }

    /// Remove the last character of the rename field.
    ///
    /// An emptied field stays open, unlike the search: the reader is editing one
    /// name and may be about to type another, and closing the field on them
    /// would take their keys away mid-word. `Esc` is how they say "not now".
    pub fn backspace_rename(&mut self) {
        if let Some((_, text)) = self.rename.as_mut() {
            text.pop();
        }
    }

    /// Close the rename field and keep the name the session had.
    pub fn cancel_rename(&mut self) {
        self.rename = None;
    }

    /// The reader pressed Enter: hand the binary the `(id, name)` to persist, or
    /// nothing when there is nothing to save.
    ///
    /// A blank name is not a name and is not saved; the field stays open so the
    /// reader can fix what they typed instead of losing it. The name is trimmed,
    /// because trailing spaces in a title are invisible and travel with it.
    /// Applying it to the row is [`Page::apply_rename`], once the binary says the
    /// store took it.
    pub fn take_rename(&mut self) -> Option<(String, String)> {
        let (id, text) = self.rename.as_ref()?;
        let name = text.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let id = id.clone();
        self.rename = None;
        Some((id, name))
    }

    /// Land the unread bit the store recorded, so a turn that ended while the
    /// page was open shows `●` without the whole list being re-sent.
    pub fn set_unread(&mut self, id: &str, unread: bool) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.unread = unread;
        }
    }

    /// The selected session's id and the unread state it should end up in, for
    /// the binary to persist. `None` with nothing selected.
    ///
    /// The page does not flip the bit itself: it is the store's, the binary is
    /// the one that writes it, and painting the new state before it is stored
    /// would make a failed write look like a success.
    pub fn toggle_unread(&mut self) -> Option<(String, bool)> {
        let row = self.selected_row()?;
        Some((row.id.clone(), !row.unread))
    }

    /// Land the archived bit the store recorded.
    pub fn set_archived(&mut self, id: &str, archived: bool) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.archived = archived;
        }
    }

    /// The reader pressed `a`: the selected session's id and whether it should
    /// end up archived, for the binary to persist. `None` when the page refuses.
    ///
    /// Two sessions are refused, and the wording of the notice says which, in
    /// the same breath as the key press:
    ///
    /// - The session this process is driving. It is the conversation the reader
    ///   is in, and filing it away would hide the thing they are looking at; the
    ///   page does not offer it. While the surface is waiting on them the notice
    ///   says so, because that is the moment they are least likely to mean it.
    /// - A session another live process holds. This page cannot act on it at all:
    ///   it cannot drive it, and it must not move it out from under the process
    ///   that has it open. Vibe refuses both, for the same reasons.
    ///
    /// Unarchiving is refused on the same two, so the rule is one rule: a session
    /// this process cannot act on is not acted on. The page does not flip the bit
    /// — [`Page::set_archived`] lands what the store says — so a write that fails
    /// cannot leave the list showing something the store never agreed to. What it
    /// says back is in the language the page speaks, which is the same one its
    /// key line is drawn in.
    pub fn toggle_archive(&mut self, waiting: bool) -> Option<(String, bool)> {
        let row = self.selected_row()?;
        if row.id == self.current {
            let notice = match waiting {
                true => lang::sessions::NO_ARCHIVE_WAITING,
                false => lang::sessions::NO_ARCHIVE_OPEN,
            };
            self.notice = Some(notice.of(self.lang).to_string());
            return None;
        }
        if row.open_elsewhere.is_some() {
            self.notice = Some(lang::sessions::NO_ARCHIVE_HELD.of(self.lang).to_string());
            return None;
        }
        Some((row.id.clone(), !row.archived))
    }

    /// Open or close the group of sessions the selected one started.
    ///
    /// The cursor is on the parent when this is pressed, so folding cannot hide
    /// the row it acts on; while closed, that row carries `+N` for the rows it
    /// holds. A session with no children has nothing to fold and the call does
    /// nothing, so `Space` on an ordinary row is not a no-op that moved
    /// something.
    pub fn fold_children(&mut self) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let id = row.id.clone();
        // Whether there is anything to fold is a question about the list, not
        // about the store: a child a search filtered out is not a row to fold
        // now, and a session with no children is not a group.
        let visible = self.visible();
        let block: Vec<usize> = (0..visible.len()).collect();
        let unfolded = place_families(&visible, &block, &std::collections::BTreeSet::new());
        let has_children = unfolded
            .iter()
            .position(|(at, _, _)| visible[*at].id == id)
            .and_then(|start| unfolded.get(start + 1))
            .is_some_and(|(at, place, _)| {
                place.indented() && visible[*at].parent.as_deref() == Some(id.as_str())
            });
        // A closed group is always allowed to open, so the fold can be undone
        // even if its children have since been filtered away.
        if !has_children && !self.folded.contains(&id) {
            return;
        }
        if !self.folded.remove(&id) {
            self.folded.insert(id);
        }
        self.clamp();
    }

    /// Fold every family, the way the reference page opens: a group starts
    /// folded, and only the one the reader is in starts open, because folding
    /// that one would hide where they are.
    ///
    /// Runs once, when the first list arrives: a refresh after an archive or a
    /// rename must not close a group the reader opened by hand.
    fn fold_families(&mut self) {
        self.folded.clear();
        let visible = self.visible();
        let block: Vec<usize> = (0..visible.len()).collect();
        let placed = place_families(&visible, &block, &std::collections::BTreeSet::new());
        let mut parents: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (pos, (_, place, _)) in placed.iter().enumerate() {
            if !place.indented() {
                continue;
            }
            // A child hangs from the nearest row above it that is not one.
            if let Some((parent, _, _)) = placed[..pos]
                .iter()
                .rev()
                .find(|(_, place, _)| !place.indented())
            {
                parents.insert(visible[*parent].id.clone());
            }
        }
        // The family the reader is in stays open, whichever side of it they
        // are on.
        if let Some(row) = visible.iter().find(|row| row.id == self.current) {
            parents.remove(&row.id);
            if let Some(parent) = &row.parent {
                parents.remove(parent);
            }
        }
        self.folded = parents.into_iter().collect();
        self.folded_once = true;
        self.clamp();
    }

    /// Open or close the key help. The text is the view's, which is why the page
    /// keeps only the flag: what a key does belongs next to the key it draws.
    pub fn toggle_help(&mut self) {
        self.help = !self.help;
    }

    /// Whether the key help is open.
    pub fn help(&self) -> bool {
        self.help
    }

    /// Start typing a search: the field takes the keys from here.
    pub fn begin_search(&mut self) {
        self.searching = true;
        self.query.clear();
    }

    /// Add a character to the search.
    pub fn type_search(&mut self, character: char) {
        if !self.searching {
            self.searching = true;
        }
        self.query.push(character);
        self.selected = 0;
        self.top = 0;
        self.preview = None;
        self.clamp();
    }

    /// Remove the last character of the search. An empty field is no longer
    /// being typed into, so the keys go back to the list: erasing everything
    /// is how a reader says "show me all of them again".
    pub fn backspace_search(&mut self) {
        if self.query.pop().is_none() || self.query.is_empty() {
            self.searching = false;
        }
        self.selected = 0;
        self.top = 0;
        self.preview = None;
        self.clamp();
    }

    /// Leave the search field without clearing what it found.
    pub fn end_search(&mut self) {
        self.searching = false;
    }

    /// The preview as it is drawn: runs of tool steps folded into one row each,
    /// unless the reader opened them.
    pub fn preview_rows(&self) -> Vec<PreviewRow> {
        let Some(preview) = &self.preview else {
            return Vec::new();
        };
        let mut rows: Vec<PreviewRow> = Vec::new();
        let mut at = 0;
        while at < preview.lines.len() {
            let line = &preview.lines[at];
            if !matches!(line.kind, Kind::Tool | Kind::ToolResult) {
                // A message spoken into a running turn stands on its own: one
                // blank row in front of it, so it reads as something the reader
                // said rather than as one more step of the block above it.
                if matches!(line.kind, Kind::Steer) && !rows.is_empty() {
                    rows.push(PreviewRow::Line {
                        kind: Kind::Note,
                        text: String::new(),
                    });
                }
                rows.push(PreviewRow::Line {
                    kind: line.kind,
                    text: line.text.clone(),
                });
                at += 1;
                continue;
            }
            let first = at;
            while at < preview.lines.len()
                && matches!(preview.lines[at].kind, Kind::Tool | Kind::ToolResult)
            {
                at += 1;
            }
            // What the reader counts as work is the calls, not their answers.
            let calls = preview.lines[first..at]
                .iter()
                .filter(|line| line.kind == Kind::Tool)
                .count();
            let count = calls.max(1);
            let open = calls <= 1 || self.open_steps.contains(&first);
            rows.push(PreviewRow::Steps { first, count, open });
            if open {
                // The lines themselves, not their indices: each keeps the kind
                // it was stored with, so a step's answer still reads as one.
                for line in &preview.lines[first..at] {
                    rows.push(PreviewRow::Line {
                        kind: line.kind,
                        text: line.text.clone(),
                    });
                }
            }
        }
        rows
    }

    /// A click on a row of the preview: a folded run of steps opens or closes,
    /// and anything else is not a thing to click. Answers whether it took the
    /// click.
    pub fn click_preview(&mut self, row: usize) -> bool {
        let Some(PreviewRow::Steps { first, count, .. }) = self.preview_rows().get(row).cloned()
        else {
            return false;
        };
        if count < 2 {
            return false;
        }
        if !self.open_steps.remove(&first) {
            self.open_steps.insert(first);
        }
        // The rows below changed, so the scroll has to be sane again.
        let last = self.preview_rows().len().saturating_sub(1);
        self.preview_top = self.preview_top.min(last);
        true
    }

    /// Scroll the preview by `by` rows, clamped to what it holds.
    pub fn scroll_preview(&mut self, by: isize) {
        let rows = self.preview_rows().len();
        let last = rows.saturating_sub(1);
        self.preview_top = (self.preview_top as isize + by).clamp(0, last as isize) as usize;
    }

    /// Keep the selection visible in `height` lines, and inside the list.
    pub fn clamp_to(&mut self, height: usize) {
        self.viewport = height.max(1);
        self.clamp();
    }

    /// The lines the session list can show.
    pub fn viewport(&self) -> usize {
        self.viewport
    }

    fn clamp(&mut self) {
        let drawn = self.drawn();
        if drawn.is_empty() {
            self.selected = 0;
            self.top = 0;
            return;
        }
        // A fold, a filter or a refresh can take the row under the cursor off
        // the screen, so the cursor is settled before the window is worked out.
        self.selected = self.anchor(&drawn);
        let line = self.selected_line();
        let rows = self.viewport.max(1);
        if line < self.top {
            self.top = line;
        }
        if line >= self.top + rows {
            self.top = line + 1 - rows;
        }
        let max_top = self.lines().len().saturating_sub(rows);
        self.top = self.top.min(max_top);
    }

    /// The drawn row the cursor belongs on: the selected one while it is drawn,
    /// and otherwise the nearest drawn row above it — which, for a folded group,
    /// is the parent that hid it. The reader is never left steering a row they
    /// cannot see.
    fn anchor(&self, drawn: &[usize]) -> usize {
        if drawn.contains(&self.selected) {
            return self.selected;
        }
        let mut best: Option<usize> = None;
        for at in drawn {
            if *at <= self.selected && best.is_none_or(|current| *at > current) {
                best = Some(*at);
            }
        }
        best.or_else(|| drawn.iter().copied().min())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: &str, cwd: &str, updated: i64) -> Row {
        Row {
            id: id.to_string(),
            title: title.to_string(),
            cwd: cwd.to_string(),
            updated,
            ..Row::default()
        }
    }

    fn registry() -> Vec<Row> {
        vec![
            row("s1", "quét dự án", "/d/Kaiyo/Project/aivora-code", 30),
            row("s2", "sửa footer", "/d/Kaiyo/Project/aivora-code", 20),
            row("s3", "thử router", "/d/Kaiyo/Project/aivora-router", 10),
            row("s4", "bot zalo", "/d/Kaiyo/Project/zalo-bot-js", 5),
        ]
    }

    /// The page opens on the session the reader came from, wherever it sits.
    #[test]
    fn the_page_opens_on_the_current_session() {
        let page = Page::new(registry(), "s3");
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("s3"));
        assert_eq!(page.folder_at(), 0, "the folder column starts on All");
    }

    /// The left column is `All` and then every directory with its count, the
    /// busiest first and ties broken by name.
    #[test]
    fn the_folders_count_their_sessions() {
        let page = Page::new(registry(), "s1");
        let folders = page.folders();
        assert_eq!(folders[0].label, "All");
        assert_eq!(folders[0].count, 4);
        assert_eq!(folders[1].label, "aivora-code");
        assert_eq!(folders[1].count, 2);
        let names: Vec<&str> = folders[2..].iter().map(|f| f.label.as_str()).collect();
        assert_eq!(names, vec!["aivora-router", "zalo-bot-js"], "ties by name");
    }

    /// Choosing a folder filters the list to it, and `All` brings everything
    /// back.
    #[test]
    fn a_folder_filters_the_list() {
        let mut page = Page::new(registry(), "s1");
        page.to_folders();
        page.step(1);
        page.enter_folder();
        let ids: Vec<&str> = page.visible().iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2"]);
        assert_eq!(
            page.column(),
            Column::Sessions,
            "the list takes the keys back"
        );

        page.to_folders();
        page.step(-1);
        page.enter_folder();
        assert_eq!(page.visible().len(), 4);
    }

    /// A search reads the name, the id and the folder, and is not case
    /// sensitive.
    #[test]
    fn a_search_narrows_by_name_id_and_folder() {
        let mut page = Page::new(registry(), "s1");
        page.begin_search();
        for ch in "ROUTER".chars() {
            page.type_search(ch);
        }
        let ids: Vec<&str> = page.visible().iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["s3"], "the folder matches too");

        page.backspace_search();
        assert_eq!(page.query(), "ROUTE", "the field keeps what was typed");
        assert_eq!(
            page.visible().len(),
            1,
            "`ROUTE` still finds the router row"
        );
        while !page.query().is_empty() {
            page.backspace_search();
        }
        assert!(!page.searching(), "an empty field gives the keys back");
        assert_eq!(page.visible().len(), 4);
    }

    /// The selection stays inside the list at both ends instead of wrapping,
    /// so a held key cannot look busy while going nowhere.
    #[test]
    fn the_selection_stops_at_both_ends() {
        let mut page = Page::new(registry(), "s1");
        page.step(-5);
        assert_eq!(page.selected(), 0);
        page.step(99);
        assert_eq!(page.selected(), 3);
        page.step(1);
        assert_eq!(page.selected(), 3);
    }

    /// Scrolling the list keeps the selection on screen: the window follows it
    /// down and back up. Line numbers, not session numbers — under `All` the
    /// group headers take lines of their own.
    #[test]
    fn the_list_scrolls_to_keep_the_selection_visible() {
        let mut page = Page::new(registry(), "s1");
        page.clamp_to(2);
        page.step(2);
        assert_eq!(page.selected(), 2);
        let line = page.selected_line();
        assert!(
            (page.top()..page.top() + 2).contains(&line),
            "line {line} is inside the window that starts at {}",
            page.top()
        );
        page.step(-2);
        assert_eq!(
            page.top(),
            page.selected_line(),
            "scrolling back stops on the selected row, header or no header"
        );
    }

    /// A refresh keeps the reader where they were, and falls back to their own
    /// session when the row they were on is gone.
    #[test]
    fn a_refresh_keeps_the_selection_when_it_can() {
        let mut page = Page::new(registry(), "s1");
        page.step(2);
        let kept = page.selected_row().map(|row| row.id.clone());
        page.set_rows(registry(), "s1");
        assert_eq!(page.selected_row().map(|row| row.id.clone()), kept);

        let mut fewer = registry();
        fewer.retain(|row| row.id != "s3");
        page.set_rows(fewer, "s1");
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("s1"));
    }

    /// The glyph says what the session is doing, and a session another process
    /// holds wins: it cannot be driven here whatever it is doing over there.
    #[test]
    fn the_glyph_says_what_the_session_is_doing() {
        let mut row = row("s1", "t", "/p", 0);
        assert_eq!(row.glyph(), '○');
        row.state = State::Working;
        assert_eq!(row.glyph(), '◉');
        row.state = State::Failed;
        assert_eq!(row.glyph(), '⊗');
        row.open_elsewhere = Some(4242);
        assert_eq!(row.glyph(), '◐');
        // An unread turn is quieter than a broken one and louder than nothing.
        row.open_elsewhere = None;
        row.state = State::Idle;
        row.unread = true;
        assert_eq!(row.glyph(), '●');
    }

    /// The attention ladder is Vibe's, and the derived `Ord` is what ranks it:
    /// the declaration order is the ranking, so every `.min()` in the page takes
    /// the loudest mark in the group it is given.
    #[test]
    fn the_attention_order_is_vibes_and_the_derive_is_what_ranks_it() {
        let order = [
            Attention::OpenElsewhere,
            Attention::Waiting,
            Attention::Working,
            Attention::Failed,
            Attention::Unread,
            Attention::NothingNew,
        ];
        for pair in order.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{:?} is meant to outrank {:?}",
                pair[0],
                pair[1]
            );
        }
        let glyphs: String = order.iter().map(|mark| mark.glyph()).collect();
        assert_eq!(glyphs, "◐◎◉⊗●○", "Vibe's marks, in Vibe's order");
        assert_eq!(
            order.iter().copied().min(),
            Some(Attention::OpenElsewhere),
            "the first variant is the worst of them"
        );
        assert_eq!(
            [Attention::Unread, Attention::Failed].into_iter().min(),
            Some(Attention::Failed),
            "a broken turn outranks one waiting to be read"
        );
    }

    /// A finished turn the reader has not looked at asks for them; a turn that
    /// is still running asks louder, and one they have seen asks for nothing.
    #[test]
    fn a_finished_turn_the_reader_has_not_seen_is_marked_unread() {
        let mut row = row("s1", "t", "/p", 0);
        row.unread = true;
        assert_eq!(row.attention(), Attention::Unread);
        row.state = State::Working;
        assert_eq!(row.attention(), Attention::Working, "running beats unread");
        row.state = State::Failed;
        assert_eq!(row.attention(), Attention::Failed, "so does broken");
        row.state = State::Idle;
        row.unread = false;
        assert_eq!(row.attention(), Attention::NothingNew);
    }

    /// `◎` belongs to the page, not to the row: the surface says it is waiting
    /// on the reader, and the current session — only the current one — is the
    /// one being waited for. Its folder carries the mark too, and the row on its
    /// own still knows nothing about it.
    #[test]
    fn the_page_puts_waiting_on_the_current_session_and_its_folder() {
        let mut rows = registry();
        rows[2].state = State::Working;
        let mut page = Page::new(rows, "s1");
        page.set_waiting(true);
        assert!(page.waiting());

        let current = page.selected_row().expect("s1 is selected");
        assert_eq!(page.attention(current), Attention::Waiting);
        assert_eq!(page.glyph(current), '◎');
        assert_eq!(
            current.glyph(),
            '○',
            "the row alone cannot know what only the surface knows"
        );

        // A session of another folder that is working keeps saying so, and one
        // that is waiting on the reader outranks a running turn only where it
        // is true: on the current row.
        let elsewhere = page.visible()[2].clone();
        assert_eq!(page.glyph(&elsewhere), '◉');

        let folders = page.folders();
        assert_eq!(folders[0].label, "All");
        assert_eq!(
            folders[0].attention,
            Attention::Waiting,
            "the worst anywhere"
        );
        assert_eq!(folders[1].label, "aivora-code");
        assert_eq!(
            folders[1].attention,
            Attention::Waiting,
            "the current session's folder carries the mark"
        );
        assert_eq!(folders[2].label, "aivora-router");
        assert_eq!(folders[2].attention, Attention::Working);

        page.set_waiting(false);
        assert_eq!(
            page.glyph(page.selected_row().expect("s1")),
            '○',
            "the ladder falls back once the reader has answered"
        );
    }

    /// The archived flag cuts both ways: off, the list is the work in front of
    /// the reader; on, it is the drawer of what was filed away, and never a
    /// mixture of the two.
    #[test]
    fn the_archived_filter_shows_the_drawer_and_only_the_drawer() {
        let mut rows = registry();
        rows[1].archived = true;
        let mut page = Page::new(rows, "s1");
        let ids: Vec<&str> = page.visible().iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s3", "s4"], "the filed one is off the desk");

        page.toggle_archived();
        assert!(page.filters().archived);
        let ids: Vec<&str> = page.visible().iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["s2"], "the drawer holds the archived ones only");

        // Filing is a move, not a deletion: the row is still there for the desk.
        page.toggle_archived();
        assert_eq!(page.visible().len(), 3, "the desk comes back without it");
        assert_eq!(page.rows().len(), 4, "nothing was deleted");
    }

    /// A preview that arrives for a row the reader has already left is dropped,
    /// and one for the row under the cursor is kept.
    #[test]
    fn a_late_preview_cannot_speak_for_the_wrong_row() {
        let mut page = Page::new(registry(), "s1");
        assert_eq!(page.wants_preview(), Some("s1"));

        page.set_preview(Preview {
            id: "s2".to_string(),
            facts: Vec::new(),
            lines: vec![PreviewLine {
                kind: Kind::Agent,
                text: "không phải phiên này".to_string(),
            }],
        });
        assert!(page.preview().is_none(), "s2 is not the selected row");
        assert_eq!(page.wants_preview(), Some("s1"), "and it still wants one");

        page.set_preview(Preview {
            id: "s1".to_string(),
            facts: vec![("Folder".to_string(), "/p".to_string())],
            lines: vec![PreviewLine {
                kind: Kind::Agent,
                text: "dòng".to_string(),
            }],
        });
        assert_eq!(page.preview().map(|p| p.id.as_str()), Some("s1"));
        assert_eq!(page.wants_preview(), None, "no second request");
    }

    /// Moving off a row clears the preview, so the right column never keeps
    /// describing the row above the one that is selected.
    #[test]
    fn moving_to_another_session_asks_for_its_preview() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(Preview {
            id: "s1".to_string(),
            facts: Vec::new(),
            lines: Vec::new(),
        });
        page.step(1);
        assert_eq!(page.wants_preview(), Some("s2"));
    }

    /// A session with no name is never called by its id: the binary sends the
    /// first line of its first message when the store kept no title, and this
    /// is the floor when it kept neither. The folder is the last component of
    /// the directory, whichever slash the platform uses.
    #[test]
    fn a_session_without_a_title_is_not_called_by_its_id() {
        let blank = row("s9", "  ", r"D:\Kaiyo\Project\aivora-code", 0);
        assert_eq!(blank.name(), UNTITLED);
        assert_eq!(blank.folder(), "aivora-code");
        let titled = row("s9", "quét dự án", "", 0);
        assert_eq!(titled.name(), "quét dự án");
        assert_eq!(titled.folder(), "");
    }

    /// A folder's mark is the most attention any session inside is asking for,
    /// and `All` is the most attention anywhere: an open session outranks a
    /// working one, which outranks a failed one, which outranks an ordinary one.
    #[test]
    fn every_folder_carries_the_most_attention_inside_it() {
        let mut rows = registry();
        rows[1].state = State::Failed;
        let page = Page::new(rows, "s1");
        let folders = page.folders();
        assert_eq!(folders[0].label, "All");
        assert_eq!(
            folders[0].attention,
            Attention::Failed,
            "the worst anywhere"
        );
        assert_eq!(folders[1].label, "aivora-code");
        assert_eq!(folders[1].attention, Attention::Failed);
        assert_eq!(folders[2].attention, Attention::NothingNew);

        let mut rows = registry();
        rows[2].open_elsewhere = Some(4242);
        rows[0].state = State::Working;
        let page = Page::new(rows, "s1");
        let folders = page.folders();
        assert_eq!(
            folders[0].attention,
            Attention::OpenElsewhere,
            "open elsewhere wins over working"
        );
        assert_eq!(
            folders[0].attention.glyph(),
            '◐',
            "and the mark is the glyph the list uses"
        );
    }

    /// A session whose project is gone waits for `g gone folders`: it is
    /// hidden, never deleted, and the count follows the filter.
    #[test]
    fn gone_folders_wait_for_the_g_key() {
        let mut rows = registry();
        rows[3].gone = true;
        let mut page = Page::new(rows, "s1");
        assert_eq!(page.visible().len(), 3, "the gone one is hidden");
        page.toggle_gone();
        assert!(page.filters().gone);
        assert_eq!(page.visible().len(), 4, "and comes back when asked");
        assert_eq!(page.rows().len(), 4, "nothing was removed from the store");
    }

    /// The filter line's other three: sorting by name, this folder only, and
    /// the archived flag, which now really cuts the list both ways.
    #[test]
    fn the_filter_keys_cut_the_list_the_way_their_labels_say() {
        let mut rows = registry();
        rows[2].title = "aaa first".to_string();
        let mut page = Page::new(rows, "s1");
        assert_eq!(page.filters().sort, Sort::Activity);

        page.toggle_sort();
        assert_eq!(page.filters().sort, Sort::Name);
        let names: Vec<&str> = page.visible().iter().map(|row| row.name()).collect();
        assert_eq!(names.first(), Some(&"aaa first"), "by name now");

        page.toggle_this_folder();
        let ids: Vec<&str> = page.visible().iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2"], "the current session's folder only");

        // Nothing in this registry is archived, so the drawer is empty: the
        // filter hides the desk rather than merely painting a flag.
        page.toggle_archived();
        assert!(page.filters().archived);
        assert!(page.visible().is_empty(), "nothing is archived");
        assert_eq!(page.rows().len(), 4, "and nothing was taken from the store");
    }

    /// Under `All` the list is grouped by folder with a header per group; under
    /// one folder there is nothing to group.
    #[test]
    fn all_groups_the_list_under_folder_headers() {
        let mut page = Page::new(registry(), "s1");
        let lines = page.lines();
        let headers: Vec<&str> = lines
            .iter()
            .filter_map(|line| match line {
                ListLine::Header { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            headers,
            vec!["aivora-code", "aivora-router", "zalo-bot-js"],
            "one header per folder, in the folders' order"
        );
        assert!(matches!(lines[0], ListLine::Header { count: 2, .. }));

        page.to_folders();
        page.step(1);
        page.enter_folder();
        assert!(
            page.lines()
                .iter()
                .all(|line| matches!(line, ListLine::Session { .. })),
            "one folder needs no header"
        );
        assert!(page.header_for(0).is_none(), "and nothing to pin above it");
    }

    /// The header of the group the top line belongs to is the one the view
    /// pins, and it knows the line it was written on.
    #[test]
    fn the_header_for_a_line_knows_which_group_it_is_in() {
        let page = Page::new(registry(), "s1");
        let (at, label, count) = page.header_for(2).expect("a group above line 2");
        assert_eq!(at, 0);
        assert_eq!(label, "aivora-code");
        assert_eq!(count, 2);

        let (at, label, _) = page.header_for(4).expect("the second group");
        assert_eq!(at, 3);
        assert_eq!(label, "aivora-router");
    }

    /// A run of tool steps folds into one row, and clicking that row opens it;
    /// a single step is already a row of its own and folds nothing.
    #[test]
    fn a_run_of_tool_steps_folds_and_the_click_opens_it() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview_with(&[
            (Kind::User, "quét dự án"),
            (Kind::Tool, "read_file src/main.rs"),
            (Kind::Tool, "shell cargo test"),
            (Kind::Tool, "shell cargo clippy"),
            (Kind::Agent, "xong"),
        ]));
        // user, one folded run, answer.
        assert_eq!(page.preview_rows().len(), 3);
        assert!(matches!(
            page.preview_rows()[1],
            PreviewRow::Steps {
                count: 3,
                open: false,
                ..
            }
        ));

        assert!(page.click_preview(1), "the summary row takes the click");
        assert_eq!(page.preview_rows().len(), 6, "the three steps are drawn");
        assert!(matches!(
            page.preview_rows()[1],
            PreviewRow::Steps {
                count: 3,
                open: true,
                ..
            }
        ));
        assert!(page.click_preview(1), "and the click closes it again");
        assert_eq!(page.preview_rows().len(), 3);

        // A row that is not a folded run is not a thing to click.
        assert!(!page.click_preview(0), "the prompt row folds nothing");
        assert!(
            !page.click_preview(9),
            "and neither does a row that is not there"
        );
    }

    /// A message steered into a running turn keeps a row of its own, with a blank
    /// row in front of it, and never becomes part of the run of steps above: the
    /// count is what the turn did before the reader spoke, and the two are read
    /// as two things said rather than one block.
    #[test]
    fn a_steered_message_is_drawn_apart_from_the_steps_it_interrupted() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview_with(&[
            (Kind::User, "quét dự án"),
            (Kind::Tool, "shell cargo test"),
            (Kind::Tool, "shell cargo clippy"),
            (Kind::Steer, "thôi bỏ qua"),
            (Kind::Tool, "shell ls"),
        ]));
        let rows = page.preview_rows();
        // The prompt, the folded run, the gap, the steered line, then the one step
        // that came after it — a lone step is already a row of its own.
        assert_eq!(rows.len(), 6, "{rows:?}");
        assert!(matches!(
            rows[1],
            PreviewRow::Steps {
                count: 2,
                open: false,
                ..
            }
        ));
        assert!(
            matches!(&rows[2], PreviewRow::Line { kind, text }
                if *kind == Kind::Note && text.is_empty()),
            "the blank row that sets the message apart: {:?}",
            rows[2]
        );
        assert!(
            matches!(&rows[3], PreviewRow::Line { kind, text }
                if *kind == Kind::Steer && text == "thôi bỏ qua"),
            "{:?}",
            rows[3]
        );
        // Opening the run does not swallow the message: the steps stay the steps,
        // and the message keeps the row it was given, one blank row clear of them.
        assert!(page.click_preview(1));
        let rows = page.preview_rows();
        let steer = rows
            .iter()
            .position(|row| matches!(row, PreviewRow::Line { kind, .. } if *kind == Kind::Steer))
            .expect("the steered line is still there");
        assert!(
            matches!(&rows[steer - 1], PreviewRow::Line { kind, text }
                if *kind == Kind::Note && text.is_empty()),
            "still set apart: {:?}",
            rows[steer - 1]
        );
    }

    /// A step and its answer are one step: the summary counts the calls, not
    /// both halves, or it would tell the reader it did twice the work.
    #[test]
    fn a_call_and_its_result_count_as_one_step() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview_with(&[
            (Kind::Tool, "read_file"),
            (Kind::ToolResult, "42 dòng"),
            (Kind::Tool, "shell"),
            (Kind::ToolResult, "xong"),
            (Kind::Agent, "đã xong"),
        ]));
        let rows = page.preview_rows();
        assert_eq!(rows.len(), 2, "one summary and the answer");
        assert!(
            matches!(rows[0], PreviewRow::Steps { count: 2, .. }),
            "two calls, four lines: {rows:?}"
        );
        assert!(page.click_preview(0), "the pair folds and opens as one");
        assert_eq!(
            page.preview_rows().len(),
            6,
            "opened: summary, two calls and their two answers, the answer"
        );
    }

    /// A lone tool step is its own row: folding one line into one line would
    /// cost a click and gain nothing.
    #[test]
    fn a_single_tool_step_is_its_own_row() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview_with(&[
            (Kind::Tool, "read_file src/main.rs"),
            (Kind::Agent, "xong"),
        ]));
        assert!(matches!(
            page.preview_rows()[0],
            PreviewRow::Steps {
                count: 1,
                open: true,
                ..
            }
        ));
        assert!(!page.click_preview(0), "one step does not fold");
    }

    /// Scrolling the preview counts drawn rows, so an opened run moves the
    /// scroll further than a folded one.
    #[test]
    fn the_preview_scroll_counts_drawn_rows() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview_with(&[
            (Kind::Tool, "một"),
            (Kind::Tool, "hai"),
            (Kind::Tool, "ba"),
        ]));
        page.scroll_preview(99);
        assert_eq!(page.preview_top(), 0, "one folded row has nowhere to go");
        page.click_preview(0);
        page.scroll_preview(99);
        assert_eq!(
            page.preview_top(),
            3,
            "four drawn rows, three of them below"
        );
    }

    /// Build a preview from `(kind, text)` pairs.
    fn preview_with(lines: &[(Kind, &str)]) -> Preview {
        Preview {
            id: "s1".to_string(),
            facts: Vec::new(),
            lines: lines
                .iter()
                .map(|(kind, text)| PreviewLine {
                    kind: *kind,
                    text: (*text).to_string(),
                })
                .collect(),
        }
    }

    /// A name read after the list was sent replaces the placeholder, and a
    /// blank one names nothing.
    #[test]
    fn a_name_that_arrives_late_replaces_the_placeholder() {
        let mut rows = registry();
        rows[0].title = UNTITLED.to_string();
        let mut page = Page::new(rows, "s1");
        assert_eq!(
            page.visible()[0].name(),
            UNTITLED,
            "the row starts as a placeholder"
        );

        page.rename("s1", "quét dự án".to_string());
        assert_eq!(page.visible()[0].name(), "quét dự án");

        page.rename("s1", "   ".to_string());
        assert_eq!(
            page.visible()[0].name(),
            "quét dự án",
            "a blank name changes nothing"
        );
        page.rename("không có", "x".to_string());
        assert_eq!(page.rows().len(), 4, "an unknown id adds no row");
    }

    /// A click selects; a second click on the same session is the page's cue to
    /// open it.
    #[test]
    fn a_second_click_on_the_selected_session_opens_it() {
        let mut page = Page::new(registry(), "s1");
        assert!(!page.click_session(2), "the first click only selects");
        assert_eq!(page.selected(), 2);
        assert!(page.click_session(2), "the second click means open");
        assert!(!page.click_session(9), "a click past the list does nothing");
    }

    /// The rename field opens on the name the session has, hands the new one to
    /// the binary when the reader confirms, and leaves the row named once the
    /// binary's answer lands.
    #[test]
    fn a_confirmed_rename_reaches_the_binary_and_the_row() {
        let mut page = Page::new(registry(), "s1");
        assert!(page.rename_input().is_none(), "the list has the keys");

        assert!(page.begin_rename());
        assert_eq!(
            page.rename_input(),
            Some("quét dự án"),
            "it opens on the name, so one word can be corrected"
        );
        for character in " mới".chars() {
            page.type_rename(character);
        }
        page.backspace_rename();
        assert_eq!(page.rename_input(), Some("quét dự án mớ"));

        let (id, name) = page.take_rename().expect("a name to save");
        assert_eq!((id.as_str(), name.as_str()), ("s1", "quét dự án mớ"));
        assert!(page.rename_input().is_none(), "the field closed on Enter");

        page.apply_rename("s1", name);
        assert_eq!(page.visible()[0].name(), "quét dự án mớ");
        assert_eq!(page.preview_top(), 0, "the page is otherwise untouched");
    }

    /// Nothing is saved for a blank name and `Esc` is how a reader changes their
    /// mind; the placeholder is not a name to edit, and with no row selected
    /// there is nothing to rename.
    #[test]
    fn an_empty_name_is_not_saved_and_esc_cancels() {
        let mut page = Page::new(registry(), "s1");
        assert!(page.begin_rename());
        while page.rename_input().is_some_and(|text| !text.is_empty()) {
            page.backspace_rename();
        }
        assert_eq!(page.rename_input(), Some(""), "the field is open and empty");
        assert!(page.take_rename().is_none(), "a blank name is not saved");
        assert_eq!(
            page.rename_input(),
            Some(""),
            "and it is still open, so the typo can be fixed"
        );
        page.type_rename('x');
        page.cancel_rename();
        assert!(page.rename_input().is_none());
        assert_eq!(
            page.visible()[0].name(),
            "quét dự án",
            "Esc kept the name the session had"
        );

        // A row that has no name starts with an empty field: the placeholder is
        // the page's word for "no name", not a line to edit.
        let mut rows = registry();
        rows[0].title = UNTITLED.to_string();
        let mut untitled = Page::new(rows, "s1");
        assert!(untitled.begin_rename());
        assert_eq!(untitled.rename_input(), Some(""));

        let mut empty = Page::new(Vec::new(), "");
        assert!(!empty.begin_rename(), "nothing is selected");
        assert!(empty.rename_input().is_none());
    }

    /// The unread key hands the binary the state the store should hold; the page
    /// waits for the store to say it took it before painting the mark.
    #[test]
    fn the_unread_key_hands_the_binary_the_state_it_should_store() {
        let mut page = Page::new(registry(), "s1");
        assert_eq!(
            page.toggle_unread(),
            Some(("s1".to_string(), true)),
            "an unseen turn becomes an unread one"
        );
        assert_eq!(
            page.glyph(page.selected_row().expect("s1")),
            '○',
            "nothing is painted before the store agrees"
        );

        page.set_unread("s1", true);
        assert_eq!(page.glyph(page.selected_row().expect("s1")), '●');
        assert_eq!(
            page.toggle_unread(),
            Some(("s1".to_string(), false)),
            "and the key says so the other way"
        );
        page.set_unread("s1", false);
        assert_eq!(page.glyph(page.selected_row().expect("s1")), '○');

        let mut empty = Page::new(Vec::new(), "");
        assert_eq!(
            empty.toggle_unread(),
            None,
            "nothing selected, nothing to do"
        );
    }

    /// The session this process is driving is not filed away, and the notice
    /// says why — more sharply while the surface is waiting on the reader for it.
    #[test]
    fn archiving_the_current_session_is_refused_with_a_notice() {
        let mut page = Page::new(registry(), "s1").with_lang(Lang::Vi);
        assert_eq!(page.toggle_archive(false), None);
        assert_eq!(page.notice(), Some("Không lưu trữ phiên đang mở."));

        assert_eq!(page.toggle_archive(true), None);
        let notice = page.notice().expect("a notice");
        assert!(
            notice.contains("đang chờ bạn trả lời"),
            "the notice names the moment: {notice:?}"
        );
        assert_eq!(
            page.selected_row().map(|row| row.archived),
            Some(false),
            "and nothing was filed"
        );

        // The same refusal in the other language: the rule is the page's, the
        // words are the reader's.
        let mut page = Page::new(registry(), "s1");
        assert_eq!(page.lang(), Lang::En, "English until a caller says so");
        assert_eq!(page.toggle_archive(false), None);
        assert_eq!(page.notice(), Some("The open session is not archived."));
        assert_eq!(page.toggle_archive(true), None);
        let notice = page.notice().expect("a notice");
        assert!(
            notice.contains("waiting for your answer"),
            "the sharpened notice in English: {notice:?}"
        );
    }

    /// A session another live process holds is not filed away either: this page
    /// cannot drive it, so it does not move it out from under that process.
    #[test]
    fn archiving_a_session_open_in_another_process_is_refused() {
        let mut rows = registry();
        rows[1].open_elsewhere = Some(4242);
        let mut page = Page::new(rows, "s1").with_lang(Lang::Vi);
        page.step(1);
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("s2"));

        assert_eq!(page.toggle_archive(false), None);
        let notice = page.notice().expect("a notice");
        assert!(
            notice.contains("tiến trình Aivora khác"),
            "the notice says where it is open: {notice:?}"
        );
        assert_eq!(page.selected_row().map(|row| row.archived), Some(false));

        // Any other row is handed over with the state the store should hold, and
        // the drawer follows once the binary's answer lands.
        page.step(1);
        assert_eq!(
            page.toggle_archive(false),
            Some(("s3".to_string(), true)),
            "filing a session takes it out of the ordinary list"
        );
        page.set_archived("s3", true);
        let ids: Vec<&str> = page.visible().iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2", "s4"]);

        // Unfiling is the same key in the drawer, and answers with the state it
        // should end up in rather than a flip.
        page.toggle_archived();
        assert_eq!(page.toggle_archive(false), Some(("s3".to_string(), false)));
        page.set_archived("s3", false);
        assert!(page.visible().is_empty(), "the drawer is empty again");
    }

    /// A session another session started is drawn under it, one level in, with
    /// the mark that says whether a sibling follows; it is not also drawn at the
    /// top, and a row whose starter is not in the list is drawn as an ordinary
    /// row instead of under a parent nobody can see.
    #[test]
    fn a_child_is_drawn_under_the_session_that_started_it() {
        let page = Page::new(family(), "p");
        assert_eq!(
            drawn(&page),
            vec![
                ("p".to_string(), Place::Root, 0),
                ("c1".to_string(), Place::Middle, 0),
                ("c2".to_string(), Place::Last, 0),
                ("x".to_string(), Place::Root, 0),
            ],
            "the children follow their parent, and the orphan is a root"
        );
        assert!(
            Place::Middle.indented() && Place::Last.indented() && !Place::Root.indented(),
            "only the children are drawn one level in"
        );

        // A child is drawn once: under its parent, not under its parent and at
        // the top as well.
        let listed = drawn(&page);
        assert_eq!(listed.iter().filter(|(id, ..)| id == "c1").count(), 1);

        // With the parent filtered out there is no parent to draw under, so the
        // child is an ordinary row: it is never lost, and never indented under
        // nothing.
        let mut page = Page::new(family(), "p");
        page.begin_search();
        for character in "con".chars() {
            page.type_search(character);
        }
        assert_eq!(
            drawn(&page),
            vec![
                ("c1".to_string(), Place::Root, 0),
                ("c2".to_string(), Place::Root, 0),
            ],
            "a filtered-out parent is not a parent"
        );
    }

    /// A family starts folded, the way the reference page opens, and the one
    /// that holds the session the reader is in starts open: folding that would
    /// hide where they are.
    #[test]
    fn a_family_starts_folded_unless_it_holds_the_current_session() {
        let folded = Page::new(family(), "x");
        assert!(
            drawn(&folded)
                .iter()
                .any(|(id, _, hidden)| id == "p" && *hidden == 2),
            "the group away from the reader says +2: {:?}",
            drawn(&folded)
        );

        let open = Page::new(family(), "c1");
        assert_eq!(
            drawn(&open),
            vec![
                ("p".to_string(), Place::Root, 0),
                ("c1".to_string(), Place::Middle, 0),
                ("c2".to_string(), Place::Last, 0),
                ("x".to_string(), Place::Root, 0),
            ],
            "the family the reader is in is open"
        );
    }

    /// Two sessions that name each other are both drawn at the top: the page
    /// cannot tell which started which, and indenting one under the other would
    /// invent the answer.
    #[test]
    fn two_sessions_that_name_each_other_are_drawn_side_by_side() {
        let mut rows = vec![row("a", "a", "/p/một", 20), row("b", "b", "/p/một", 10)];
        rows[0].parent = Some("b".to_string());
        rows[1].parent = Some("a".to_string());
        let page = Page::new(rows, "a");
        assert_eq!(
            drawn(&page),
            vec![
                ("a".to_string(), Place::Root, 0),
                ("b".to_string(), Place::Root, 0),
            ]
        );
    }

    /// `Space` folds the selected session's children away: they leave the list,
    /// the parent carries `+N` for the rows it holds, and the cursor steps over
    /// them instead of landing on a row that is not on screen.
    #[test]
    fn folding_a_parent_hides_its_children_and_says_how_many() {
        let mut page = Page::new(family(), "p");
        page.fold_children();
        assert_eq!(
            drawn(&page),
            vec![
                ("p".to_string(), Place::Root, 2),
                ("x".to_string(), Place::Root, 0),
            ],
            "the two children are hidden and counted"
        );
        assert_eq!(
            page.lines().len(),
            drawn(&page).len() + 1,
            "one header, one line per drawn session"
        );

        // The cursor walks the rows that are drawn: down from the parent is the
        // session below the whole group, not a child that is not there.
        page.step(1);
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("x"));
        page.step(-1);
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("p"));

        // A click that lands on a folded-away row puts the cursor on the parent
        // that hid it, rather than on something the reader cannot see.
        page.click_session(1);
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("p"));

        page.fold_children();
        assert_eq!(drawn(&page).len(), 4, "the same key opens the group again");
        assert!(
            drawn(&page).iter().all(|(_, _, hidden)| *hidden == 0),
            "an open group hides nothing"
        );

        // A session that started nobody has nothing to fold.
        let mut page = Page::new(family(), "p");
        page.step(1);
        page.step(1);
        page.step(1);
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("x"));
        page.fold_children();
        assert_eq!(drawn(&page).len(), 4, "an ordinary row folds nothing");
    }

    /// The key help is the view's text and the page's flag: flipping it moves no
    /// cursor, cuts no list and drops no preview.
    #[test]
    fn the_help_flag_flips_and_the_list_is_left_alone() {
        let mut page = Page::new(registry(), "s1");
        page.set_preview(preview_with(&[(Kind::Agent, "dòng")]));
        let before = page.lines();
        assert!(!page.help());

        page.toggle_help();
        assert!(page.help());
        assert_eq!(page.selected(), 0, "the cursor has not moved");
        assert_eq!(page.lines(), before, "the list is the same list");
        assert!(page.preview().is_some(), "and the preview is still there");
        assert_eq!(page.filters(), Filters::default());

        page.toggle_help();
        assert!(!page.help());
    }

    /// A name the reader gave survives a placeholder from the store: the list
    /// must not undo a rename because it re-read itself, while a title the store
    /// really holds is still news.
    #[test]
    fn a_name_the_reader_gave_outlives_a_placeholder_from_a_refresh() {
        let mut page = Page::new(registry(), "s1");
        page.apply_rename("s1", "  việc của tôi  ".to_string());
        assert_eq!(page.visible()[0].name(), "việc của tôi", "trimmed");

        page.rename("s1", UNTITLED.to_string());
        assert_eq!(
            page.visible()[0].name(),
            "việc của tôi",
            "a placeholder cannot undo the reader's name"
        );

        let mut fresh = registry();
        fresh[0].title = UNTITLED.to_string();
        page.set_rows(fresh, "s1");
        assert_eq!(
            page.visible()[0].name(),
            "việc của tôi",
            "nor can a list that could not read the session"
        );

        page.rename("s1", "tên khác".to_string());
        assert_eq!(
            page.visible()[0].name(),
            "tên khác",
            "a title the store holds is still news"
        );

        // The page's own word for "no name" is not a name to give either.
        page.apply_rename("s1", UNTITLED.to_string());
        assert_eq!(page.visible()[0].name(), "tên khác");
        page.apply_rename("s1", "   ".to_string());
        assert_eq!(page.visible()[0].name(), "tên khác");
    }

    /// One folder of sessions, one of which started two others, plus a row whose
    /// starter is not in the list: the shape the family tests read.
    fn family() -> Vec<Row> {
        let mut rows = vec![
            row("p", "chủ nhóm", "/p/aivora", 40),
            row("c1", "con một", "/p/aivora", 30),
            row("c2", "con hai", "/p/aivora", 20),
            row("x", "mồ côi", "/p/aivora", 10),
        ];
        rows[1].parent = Some("p".to_string());
        rows[2].parent = Some("p".to_string());
        rows[3].parent = Some("không có trong danh sách".to_string());
        rows
    }

    /// What the session list draws, as `(id, place, hidden)` in drawing order.
    fn drawn(page: &Page) -> Vec<(String, Place, usize)> {
        let visible = page.visible();
        page.lines()
            .into_iter()
            .filter_map(|line| match line {
                ListLine::Session { at, place, hidden } => {
                    Some((visible[at].id.clone(), place, hidden))
                }
                ListLine::Header { .. } => None,
            })
            .collect()
    }
}
