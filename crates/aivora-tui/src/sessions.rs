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
}

/// How much attention a session is asking for, most first. The order is the
/// priority a folder's own mark uses: an open session outranks a working one,
/// which outranks a failed one, and an ordinary one asks for nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attention {
    OpenElsewhere,
    Working,
    Failed,
    NothingNew,
}

impl Attention {
    pub fn glyph(self) -> char {
        match self {
            Attention::OpenElsewhere => '◐',
            Attention::Working => '◉',
            Attention::Failed => '⊗',
            Attention::NothingNew => '○',
        }
    }
}

impl Row {
    /// The glyph that says what the session is doing.
    ///
    /// A session already open in another process wins over every other state:
    /// it cannot be driven here whatever it is doing over there.
    pub fn glyph(&self) -> char {
        self.attention().glyph()
    }

    /// What this session is asking of the reader, most attention first.
    pub fn attention(&self) -> Attention {
        if self.open_elsewhere.is_some() {
            return Attention::OpenElsewhere;
        }
        match self.state {
            State::Working => Attention::Working,
            State::Failed => Attention::Failed,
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
    /// `None` is the `All` row; `Some("")` would be a session with no
    /// directory, which the store never writes.
    pub path: Option<String>,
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
    /// Nothing is archived yet; the flag is painted and carried, and hides
    /// nothing until the store grows the column.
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

/// One line of the middle column: a group's header, or a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListLine {
    Header {
        label: String,
        count: usize,
    },
    /// An index into [`Page::visible`].
    Session(usize),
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
        page
    }

    /// Replace the list, keeping the reader where they were: a session that is
    /// still listed stays selected, and one that vanished falls back to its
    /// neighbour.
    pub fn set_rows(&mut self, rows: Vec<Row>, current: &str) {
        let was = self.selected_row().map(|row| row.id.clone());
        self.rows = rows;
        self.current = current.to_string();
        match was.and_then(|id| self.visible().iter().position(|row| row.id == id)) {
            Some(at) => self.selected = at,
            None => self.select_current(current),
        }
        self.clamp();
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
    /// filter, then whether gone folders are wanted, then the search, then the
    /// sort.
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
    pub fn folders(&self) -> Vec<Folder> {
        let mut folders: Vec<Folder> = Vec::new();
        let mut by_dir: Vec<(String, usize, Attention)> = Vec::new();
        for row in &self.rows {
            let attention = row.attention();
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
            .map(Row::attention)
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
    /// its own header while the page is showing more than one folder.
    pub fn lines(&self) -> Vec<ListLine> {
        let visible = self.visible();
        if self.folder.is_some() || self.filters.this_folder {
            return (0..visible.len()).map(ListLine::Session).collect();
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
            out.extend(members.into_iter().map(ListLine::Session));
        }
        out
    }

    /// Which line of the list the selected session sits on.
    pub fn selected_line(&self) -> usize {
        self.lines()
            .iter()
            .position(|line| matches!(line, ListLine::Session(at) if *at == self.selected))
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
                ListLine::Session(_) if at >= line => {
                    return header;
                }
                ListLine::Session(_) => {}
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
    pub fn step(&mut self, by: isize) {
        match self.column {
            Column::Folders => {
                let last = self.folders().len().saturating_sub(1);
                self.folder_at = (self.folder_at as isize + by).clamp(0, last as isize) as usize;
            }
            Column::Sessions => {
                let last = self.visible().len().saturating_sub(1);
                let before = self.selected;
                self.selected = (self.selected as isize + by).clamp(0, last as isize) as usize;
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

    /// Show or hide archived sessions. Nothing is archived yet — the store has
    /// no such column — so this filter is carried and painted, and hides
    /// nothing until the store grows the field.
    pub fn toggle_archived(&mut self) {
        self.filters.archived = !self.filters.archived;
        self.selected = 0;
        self.top = 0;
        // Every filter that re-cuts the list drops the preview: it answered for
        // the row that used to be under the cursor.
        self.preview = None;
        self.clamp();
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
                for index in first..at {
                    rows.push(PreviewRow::Line {
                        kind: Kind::Tool,
                        text: preview.lines[index].text.clone(),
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
        let last = self.visible().len().saturating_sub(1);
        self.selected = self.selected.min(last);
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
    /// the archived flag, which hides nothing until the store has the column.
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

        page.toggle_archived();
        assert!(page.filters().archived);
        assert_eq!(page.visible().len(), 2, "nothing archived, nothing hidden");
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
                .all(|line| matches!(line, ListLine::Session(_))),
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
}
