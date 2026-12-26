//! The slash-command palette: what it lists, what it filters, and where the
//! selection sits.
//!
//! The list a surface offers is [`crate::commands::COMMANDS`]; this module adds
//! the second half of that contract — the skills the build discovered — and the
//! state a popup needs: the query, the filtered order, the selection and the
//! scroll window. Drawing lives in `palette_view`, and neither module knows
//! about keys or about `App`.
//!
//! Everything here is pure: given an input line and a list, it says whether the
//! composer is in command mode, which rows match, where the selection lands
//! after a move, and what `Tab` should type. No terminal is needed to test it.

use crate::commands::Command;
use crate::lang::Lang;

/// Where an entry came from, shown beside a skill so the reader knows whose
/// file it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A slash command this build answers.
    Builtin,
    /// A skill under the project being worked in.
    Project,
    /// A skill under the user's own skill directory.
    User,
}

impl Source {
    /// The label drawn in the right column: built-in commands need none.
    pub fn label(self) -> &'static str {
        match self {
            Source::Builtin => "builtin",
            Source::Project => "project",
            Source::User => "user",
        }
    }
}

/// One row of the palette, whatever answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Name without the leading slash.
    pub name: String,
    /// Argument sketch, empty when the entry takes none.
    pub args: String,
    pub source: Source,
    /// One line saying what it does, or what the skill is for.
    pub summary: String,
}

impl Item {
    /// A slash command, taken from the one registry `/help` reads, said in the
    /// language the surface is speaking.
    pub fn command(command: &Command, lang: Lang) -> Item {
        Item {
            name: command.name.to_string(),
            args: command.args.to_string(),
            source: Source::Builtin,
            summary: command.summary.of(lang).to_string(),
        }
    }

    /// A discovered skill.
    pub fn skill(name: &str, source: Source, summary: &str) -> Item {
        Item {
            name: name.to_string(),
            args: String::new(),
            source,
            summary: summary.to_string(),
        }
    }

    /// The entry as it is typed, e.g. `/model [id]`.
    pub fn usage(&self) -> String {
        if self.args.is_empty() {
            format!("/{}", self.name)
        } else {
            format!("/{} {}", self.name, self.args)
        }
    }
}

/// A row as `palette_view` needs it: no knowledge of where it came from.
#[derive(Debug, Clone, Copy)]
pub struct RowView<'a> {
    /// The name as drawn in the left column, e.g. `/model [id]`.
    pub name: &'a str,
    /// The source label, drawn in the right column before the summary.
    pub label: &'a str,
    pub summary: &'a str,
}

/// The visible window of the list, ready to draw.
///
/// The rows are owned here rather than borrowed from the palette: a row's left
/// column is [`Item::usage`], which formats `/name args` instead of storing it,
/// so a `&[RowView<'_>]` pointing into the palette cannot exist. Each row still
/// borrows its text from the palette, and building the window is a handful of
/// pointers, so the drawing code is no worse off for it.
#[derive(Debug, Clone)]
pub struct PaletteView<'a> {
    /// The rows in view, already scrolled past `offset`.
    pub rows: Vec<RowView<'a>>,
    /// Index into `rows` of the highlighted row.
    pub selected: usize,
    /// Number of rows scrolled past the top of the window.
    pub offset: usize,
    /// Whether the list is longer than the window, so the view draws a thumb.
    pub overflow: bool,
}

/// The palette's state: everything except the terminal.
pub struct Palette {
    items: Vec<Item>,
    /// The `/name args` line for each item, in the same order, so a row can
    /// borrow its left column instead of formatting one on every redraw. The
    /// items are fixed when the palette is made, so the two cannot drift apart.
    usages: Vec<String>,
    query: String,
    selected: usize,
    offset: usize,
    /// How many rows the popup was last told it may draw.
    height: usize,
}

impl Palette {
    /// A palette holding every entry, with nothing typed and the first row
    /// selected.
    pub fn new(items: Vec<Item>) -> Palette {
        let usages = items.iter().map(Item::usage).collect();
        Palette {
            items,
            usages,
            query: String::new(),
            selected: 0,
            offset: 0,
            height: 8,
        }
    }

    /// The query when the composer is in command mode.
    ///
    /// Command mode is the input starting with `/` with nothing before it: a
    /// line that opens with a space, or with any other word, is a prompt.
    pub fn query_of(input: &str) -> Option<&str> {
        input.strip_prefix('/')
    }

    /// Re-derive the query from the composer's text, keeping the selection on
    /// the same entry when it is still listed. Returns false when the input is
    /// no longer a command, which is the caller's cue to close the popup.
    pub fn sync(&mut self, input: &str) -> bool {
        let Some(query) = Palette::query_of(input) else {
            return false;
        };
        if query != self.query {
            // Remember what was highlighted before the filter moved under the
            // reader, so typing one more character does not send the selection
            // back to the top for no reason.
            let keep = self.selected_item().map(|item| item.name.clone());
            self.query = query.to_string();
            self.selected = keep
                .and_then(|name| self.matches().iter().position(|item| item.name == name))
                // The highlighted entry is gone, so the first match takes over.
                .unwrap_or(0);
        }
        self.scroll_into_view();
        true
    }

    /// The entries matching the query, prefix matches first, then substring
    /// matches, each group in the order the registry lists them.
    pub fn matches(&self) -> Vec<&Item> {
        self.matched_indices()
            .into_iter()
            .map(|index| &self.items[index])
            .collect()
    }

    /// The highlighted entry, if the filter left anything.
    pub fn selected_item(&self) -> Option<&Item> {
        self.matches().get(self.selected).copied()
    }

    /// Move the selection down one, stopping at the last entry.
    pub fn select_next(&mut self) {
        let last = self.matches().len().saturating_sub(1);
        if self.selected < last {
            self.selected += 1;
        }
        self.scroll_into_view();
    }

    /// Move the selection up one, stopping at the first entry.
    pub fn select_previous(&mut self) {
        self.selected = self.selected.saturating_sub(1);
        self.scroll_into_view();
    }

    /// Highlight the entry at `index` of the filtered list, clamped to the
    /// last one and scrolled into view.
    ///
    /// A row of the window is what a press lands on, and the window is scrolled
    /// past `offset`: the caller adds that back, and this turns the entry it
    /// names into the highlight `Enter` and `Tab` read. A click on a row a
    /// shorter list does not fill, or on the frame around it, is the caller's
    /// to drop — nothing here can tell a row of the list from a blank one.
    pub fn select(&mut self, index: usize) {
        self.selected = index.min(self.matches().len().saturating_sub(1));
        self.scroll_into_view();
    }

    /// Tell the palette how many rows the popup may draw, so the window keeps
    /// the selection visible on a short terminal.
    pub fn set_height(&mut self, height: usize) {
        // A popup with no room is still a popup: treat it as one row so the
        // window arithmetic below never divides by a height of zero.
        self.height = height.max(1);
        self.scroll_into_view();
    }

    /// What `Tab` types: the selected entry, plus a space when it takes
    /// arguments.
    pub fn completion(&self) -> Option<String> {
        let item = self.selected_item()?;
        Some(if item.args.is_empty() {
            format!("/{}", item.name)
        } else {
            // The space is the point: it says the reader may type an argument
            // now, and `Tab` on an argument-free entry must not add one.
            format!("/{} ", item.name)
        })
    }

    /// The window to draw: the visible rows, where the selection sits in them,
    /// and whether anything is out of view.
    ///
    /// The rows are rebuilt from `&self` on each call rather than cached, so the
    /// window cannot go stale when the query, the height or the selection
    /// changes between frames.
    pub fn view(&self) -> PaletteView<'_> {
        let matched = self.matched_indices();
        let height = self.height.max(1);
        // `scroll_into_view` keeps the offset in step, and clamping it here too
        // keeps the slice below in range whatever the caller did in between.
        let offset = self.offset.min(matched.len().saturating_sub(height));
        let end = (offset + height).min(matched.len());
        let rows: Vec<RowView<'_>> = matched[offset..end]
            .iter()
            .map(|&index| RowView {
                name: &self.usages[index],
                label: self.items[index].source.label(),
                summary: &self.items[index].summary,
            })
            .collect();
        // The highlight counted from the top of the window, and never past the
        // last row drawn: an empty window highlights nothing rather than
        // pointing at a row that is not there.
        let selected = self
            .selected
            .saturating_sub(offset)
            .min(rows.len().saturating_sub(1));
        PaletteView {
            rows,
            selected,
            offset,
            overflow: matched.len() > height,
        }
    }

    /// The indices of the matching items, prefix matches first.
    ///
    /// Indices, not items, because the window needs the name string beside each
    /// item as well, and both are keyed by position.
    fn matched_indices(&self) -> Vec<usize> {
        let needle = self.query.to_lowercase();
        let mut prefix: Vec<usize> = Vec::new();
        let mut inner: Vec<usize> = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let name = item.name.to_lowercase();
            // An empty query prefixes everything, so the whole list comes back
            // in registry order, which is what an empty palette should show.
            if name.starts_with(&needle) {
                prefix.push(index);
            } else if name.contains(&needle) || item.summary.to_lowercase().contains(&needle) {
                inner.push(index);
            }
        }
        prefix.extend(inner);
        prefix
    }

    /// Keep the selection inside the list and the window on the selection: a
    /// popup that shrank, or a query that shortened the list, must not leave the
    /// highlight scrolled out of sight.
    fn scroll_into_view(&mut self) {
        let len = self.matches().len();
        self.selected = self.selected.min(len.saturating_sub(1));
        let height = self.height.max(1);
        if self.selected < self.offset {
            self.offset = self.selected;
        }
        if self.selected >= self.offset + height {
            self.offset = self.selected + 1 - height;
        }
        // A short list has nothing to scroll: a window taller than the list sits
        // at the top instead of showing blank rows above the first entry.
        self.offset = self.offset.min(len.saturating_sub(height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::COMMANDS;

    /// The real registry as palette items, so a test that walks the list walks
    /// the six entries the popup will actually show.
    fn registry() -> Vec<Item> {
        COMMANDS
            .iter()
            .map(|command| Item::command(command, Lang::En))
            .collect()
    }

    /// A stand-in skill: no arguments, described in one line.
    fn entry(name: &str, summary: &str) -> Item {
        Item::skill(name, Source::Project, summary)
    }

    fn names(palette: &Palette) -> Vec<String> {
        palette
            .matches()
            .iter()
            .map(|item| item.name.clone())
            .collect()
    }

    fn selected(palette: &Palette) -> Option<String> {
        palette.selected_item().map(|item| item.name.clone())
    }

    /// Command mode is a leading slash and nothing before it, so a line that
    /// opens with a space, or with any other word, stays a prompt.
    #[test]
    fn only_a_slash_with_nothing_before_it_opens_command_mode() {
        assert_eq!(Palette::query_of("/sk"), Some("sk"));
        assert_eq!(Palette::query_of("/"), Some(""));
        assert_eq!(Palette::query_of("sk"), None);
        assert_eq!(Palette::query_of(" /sk"), None);
        assert_eq!(Palette::query_of("hello"), None);
        assert_eq!(Palette::query_of("hello /sk"), None);

        // The state machine agrees with the parse: a prompt closes the popup.
        let mut palette = Palette::new(registry());
        assert!(palette.sync("/sk"));
        assert!(!palette.sync("hello"));
    }

    /// A bare slash lists the whole registry in the order `/help` uses, which is
    /// what the popup shows before the reader has typed anything.
    #[test]
    fn an_empty_query_lists_every_entry_in_registry_order() {
        let mut palette = Palette::new(registry());
        assert!(palette.sync("/"));
        let expected: Vec<String> = COMMANDS
            .iter()
            .map(|command| command.name.to_string())
            .collect();
        assert_eq!(names(&palette), expected);
    }

    /// A name starting with the query outranks one that merely contains it, and
    /// each group keeps the order it was handed.
    #[test]
    fn a_prefix_match_outranks_a_merely_containing_one() {
        let mut palette = Palette::new(vec![
            entry("previews", "a diff reader"),
            entry("review", "reads the change"),
            entry("check", "a second review pass"),
        ]);
        assert!(palette.sync("/rev"));
        assert_eq!(
            names(&palette),
            ["review", "previews", "check"],
            "review is a prefix match, the other two only contain the query"
        );
    }

    /// The search ignores case, and looks through summaries as well as names, so
    /// a reader who remembers what a command does still finds it.
    #[test]
    fn searching_ignores_case_and_reads_the_summary() {
        let mut palette = Palette::new(registry());
        assert!(palette.sync("/MODEL"));
        assert_eq!(selected(&palette).as_deref(), Some("model"));

        // "switch" appears in /model's summary and nowhere in any name.
        assert!(palette.sync("/switch"));
        assert_eq!(names(&palette), ["model"]);
        assert_eq!(selected(&palette).as_deref(), Some("model"));
    }

    /// The highlight stops at each end instead of wrapping: a reader holding the
    /// key down must not be thrown from the bottom back to the top.
    #[test]
    fn the_selection_stops_at_both_ends_instead_of_wrapping() {
        let mut palette = Palette::new(registry());
        assert!(palette.sync("/"));
        palette.select_previous();
        assert_eq!(selected(&palette).as_deref(), Some("help"));
        for _ in 0..COMMANDS.len() + 3 {
            palette.select_next();
        }
        assert_eq!(selected(&palette).as_deref(), Some("quit"));
        palette.select_next();
        assert_eq!(
            selected(&palette).as_deref(),
            Some("quit"),
            "the last entry is the end of the list"
        );
    }

    /// A three-row popup over the whole list scrolls with the highlight, and the
    /// window is exactly as tall as the popup allows.
    #[test]
    fn a_short_popup_follows_the_selection_through_the_list() {
        let mut palette = Palette::new(registry());
        palette.set_height(3);
        assert!(palette.sync("/"));

        let first = palette.view();
        assert_eq!((first.offset, first.selected), (0, 0));
        assert_eq!(first.rows.len(), 3);
        assert!(first.overflow, "the whole list does not fit in three rows");
        // The row also carries the argument sketch, the source and the summary.
        assert_eq!(first.rows[1].name, "/model [id]");
        assert_eq!(first.rows[1].label, "builtin");
        assert_eq!(first.rows[1].summary, "show or switch the model");

        for _ in 0..4 {
            palette.select_next();
        }
        let later = palette.view();
        assert_eq!((later.offset, later.selected), (2, 2));
        assert_eq!(later.rows.len(), 3);
        // The bottom row is the selected entry itself, whichever one that is:
        // the window followed the highlight rather than the other way round.
        assert_eq!(later.rows[2].name, COMMANDS[4].usage());

        // Walking back up scrolls only once the highlight leaves the window.
        palette.select_previous();
        palette.select_previous();
        let inside = palette.view();
        assert_eq!((inside.offset, inside.selected), (2, 0));
        palette.select_previous();
        let scrolled = palette.view();
        assert_eq!((scrolled.offset, scrolled.selected), (1, 0));
    }

    /// A popup that is told it shrank re-clamps the offset, so the highlighted
    /// row is still one of the rows drawn.
    ///
    /// The first height is the list's own length rather than a number: the popup is
    /// tall enough for everything by definition, and a command added to the registry
    /// does not make this test claim otherwise.
    #[test]
    fn shortening_the_popup_keeps_the_selection_in_view() {
        let mut palette = Palette::new(registry());
        palette.set_height(COMMANDS.len());
        assert!(palette.sync("/"));
        for _ in 0..5 {
            palette.select_next();
        }
        let tall = palette.view();
        assert_eq!((tall.offset, tall.selected), (0, 5));
        assert!(
            !tall.overflow,
            "the whole list does fit in as many rows as it has"
        );

        palette.set_height(2);
        let short = palette.view();
        assert_eq!((short.offset, short.selected), (4, 1));
        assert_eq!(short.rows[1].name, COMMANDS[5].usage());
    }

    /// Tightening the query keeps the highlight where the reader put it for as
    /// long as that entry survives the filter.
    #[test]
    fn syncing_keeps_the_selection_on_the_same_entry_while_it_is_still_listed() {
        let mut palette = Palette::new(registry());
        assert!(palette.sync("/"));
        palette.select_next();
        assert_eq!(selected(&palette).as_deref(), Some("model"));

        // /model is still the only match, so it stays highlighted.
        assert!(palette.sync("/mo"));
        assert_eq!(selected(&palette).as_deref(), Some("model"));

        // /model drops out of "/qui", and the first match takes over.
        assert!(palette.sync("/qui"));
        assert_eq!(names(&palette), ["quit"]);
        assert_eq!(selected(&palette).as_deref(), Some("quit"));
    }

    /// `Tab` types the name, and adds a space only when the entry takes
    /// arguments: a skill that takes none must not leave a trailing space.
    #[test]
    fn tab_completes_a_name_and_leaves_a_space_for_arguments() {
        let mut palette = Palette::new(registry());
        assert!(palette.sync("/mod"));
        assert_eq!(palette.completion().as_deref(), Some("/model "));

        assert!(palette.sync("/qui"));
        assert_eq!(palette.completion().as_deref(), Some("/quit"));

        let mut skills = Palette::new(vec![entry("slop-audit", "audits a project for slop")]);
        assert!(skills.sync("/slop"));
        assert_eq!(skills.completion().as_deref(), Some("/slop-audit"));
    }

    /// A query nothing answers leaves the palette empty: nothing is selected,
    /// `Tab` types nothing, and moving or resizing cannot panic.
    #[test]
    fn a_query_that_matches_nothing_leaves_nothing_selected() {
        let mut palette = Palette::new(registry());
        palette.set_height(3);
        assert!(palette.sync("/zzz"));
        assert!(palette.matches().is_empty());
        assert!(palette.selected_item().is_none());
        assert!(palette.completion().is_none());

        palette.select_next();
        palette.select_previous();
        palette.set_height(0);
        let view = palette.view();
        assert!(view.rows.is_empty());
        assert_eq!((view.selected, view.offset), (0, 0));
        assert!(!view.overflow);
    }
}
