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
}

impl Row {
    /// The glyph that says what the session is doing.
    ///
    /// A session already open in another process wins over every other state:
    /// it cannot be driven here whatever it is doing over there.
    pub fn glyph(&self) -> char {
        if self.open_elsewhere.is_some() {
            return '◐';
        }
        match self.state {
            State::Working => '◉',
            State::Failed => '⊗',
            State::Idle => '○',
        }
    }

    /// The name the page shows: the store's title, else the id.
    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.id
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
    /// The stored conversation, oldest first, flattened to plain lines.
    pub lines: Vec<String>,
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
}

/// The page's state: what the binary sent, what the reader typed, and where the
/// selection is.
#[derive(Clone, Debug, Default)]
pub struct Page {
    rows: Vec<Row>,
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
        match was.and_then(|id| self.visible().iter().position(|row| row.id == id)) {
            Some(at) => self.selected = at,
            None => self.select_current(current),
        }
        self.clamp();
    }

    /// Point the selection at `current`, in whichever folder it lives.
    pub fn select_current(&mut self, current: &str) {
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

    /// The sessions the page shows: the chosen folder, then the search.
    pub fn visible(&self) -> Vec<&Row> {
        let query = self.query.trim().to_lowercase();
        self.rows
            .iter()
            .filter(|row| match &self.folder {
                Some(dir) => &row.cwd == dir,
                None => true,
            })
            .filter(|row| {
                query.is_empty()
                    || row.name().to_lowercase().contains(&query)
                    || row.id.to_lowercase().contains(&query)
                    || row.folder().to_lowercase().contains(&query)
            })
            .collect()
    }

    /// The folder column: `All` first, then every directory with its count,
    /// most sessions first and ties broken by name so the order is stable.
    pub fn folders(&self) -> Vec<Folder> {
        let mut folders: Vec<Folder> = Vec::new();
        folders.push(Folder {
            path: None,
            label: "All".to_string(),
            count: self.rows.len(),
        });
        let mut by_dir: Vec<(String, usize)> = Vec::new();
        for row in &self.rows {
            match by_dir.iter_mut().find(|(dir, _)| *dir == row.cwd) {
                Some((_, count)) => *count += 1,
                None => by_dir.push((row.cwd.clone(), 1)),
            }
        }
        by_dir.sort_by(|(a_dir, a_count), (b_dir, b_count)| {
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
        folders.extend(by_dir.into_iter().map(|(dir, count)| {
            Folder {
                label: dir
                    .split(['/', '\\'])
                    .rfind(|part| !part.is_empty())
                    .unwrap_or(&dir)
                    .to_string(),
                path: Some(dir),
                count,
            }
        }));
        folders
    }

    /// The session under the cursor, if the list has one.
    pub fn selected_row(&self) -> Option<&Row> {
        let visible = self.visible();
        visible.get(self.selected).copied()
    }

    /// Where the cursor is, for the view and for a click.
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// How far the session list is scrolled.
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

    /// The session open in the page, when the binary has sent a preview.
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
    /// leave the list looking alive while going nowhere.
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

    /// Go back to the folder column.
    pub fn to_folders(&mut self) {
        self.column = Column::Folders;
    }

    /// Go to the session list, keeping the folder.
    pub fn to_sessions(&mut self) {
        self.column = Column::Sessions;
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

    /// Scroll the preview by `by` lines, clamped to what it holds.
    pub fn scroll_preview(&mut self, by: isize) {
        let lines = self.preview.as_ref().map(|p| p.lines.len()).unwrap_or(0);
        let last = lines.saturating_sub(1);
        self.preview_top = (self.preview_top as isize + by).clamp(0, last as isize) as usize;
    }

    /// Keep the selection visible in `height` rows, and inside the list.
    pub fn clamp_to(&mut self, height: usize) {
        self.viewport = height.max(1);
        self.clamp();
    }

    /// The rows the session list can show.
    pub fn viewport(&self) -> usize {
        self.viewport
    }

    /// Move the selection onto a clicked session row.
    pub fn click_row(&mut self, index: usize) {
        if index < self.visible().len() {
            if self.selected != index {
                self.preview = None;
            }
            self.selected = index;
            self.column = Column::Sessions;
            self.clamp();
        }
    }

    fn clamp(&mut self) {
        let last = self.visible().len().saturating_sub(1);
        self.selected = self.selected.min(last);
        let rows = self.viewport.max(1);
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + rows {
            self.top = self.selected + 1 - rows;
        }
        let max_top = self.visible().len().saturating_sub(rows);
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
    /// down and back up.
    #[test]
    fn the_list_scrolls_to_keep_the_selection_visible() {
        let mut page = Page::new(registry(), "s1");
        page.clamp_to(2);
        page.step(2);
        assert_eq!(page.selected(), 2);
        assert_eq!(page.top(), 1, "the window moved down one row");
        page.step(-2);
        assert_eq!(page.top(), 0, "and back to the top");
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
            lines: vec!["không phải phiên này".to_string()],
        });
        assert!(page.preview().is_none(), "s2 is not the selected row");
        assert_eq!(page.wants_preview(), Some("s1"), "and it still wants one");

        page.set_preview(Preview {
            id: "s1".to_string(),
            facts: vec![("Folder".to_string(), "/p".to_string())],
            lines: vec!["dòng".to_string()],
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

    /// The name falls back to the id, and the folder is the last component of
    /// the directory, whichever slash the platform uses.
    #[test]
    fn a_session_without_a_title_is_named_by_its_id() {
        let blank = row("s9", "  ", r"D:\Kaiyo\Project\aivora-code", 0);
        assert_eq!(blank.name(), "s9");
        assert_eq!(blank.folder(), "aivora-code");
        let titled = row("s9", "quét dự án", "", 0);
        assert_eq!(titled.name(), "quét dự án");
        assert_eq!(titled.folder(), "");
    }
}
