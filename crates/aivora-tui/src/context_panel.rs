//! Where the model's window went, and how `/context` says it.
//!
//! The surface is the last crate in the chain and reads no agent, so the binary
//! sends the numbers in [`ContextBreakdown`] over the same channel the Sessions
//! page uses. Everything here is arithmetic and drawing over that snapshot: no
//! store, no provider, no crate of this workspace.
//!
//! Two rules shape the numbers. A window nobody resolved is not guessed at, so
//! [`ContextBreakdown::window`] is an `Option` and a breakdown over `None` draws
//! no bar and no threshold. And the auto-compact mark is not a constant: it
//! falls out of the reserve the agent actually compacts with, so a session whose
//! window is smaller than the default reserve still lands on a sane percentage
//! instead of a hardcoded one.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::lang::{self, Lang};

/// The six parts of a window, in the order the bar paints them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    SystemPrompt,
    ToolDefinitions,
    Skills,
    Conversation,
    /// Room left before the auto-compact threshold.
    Free,
    /// The reserve the agent compacts at: the last stretch of the window.
    CompactionBuffer,
}

impl Part {
    /// Every part, in paint order.
    pub const ALL: [Part; 6] = [
        Part::SystemPrompt,
        Part::ToolDefinitions,
        Part::Skills,
        Part::Conversation,
        Part::Free,
        Part::CompactionBuffer,
    ];

    /// The legend's name for it, in `lang`.
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Part::SystemPrompt => lang::context::SYSTEM_PROMPT.of(lang),
            Part::ToolDefinitions => lang::context::TOOL_DEFINITIONS.of(lang),
            Part::Skills => lang::context::SKILLS.of(lang),
            Part::Conversation => lang::context::CONVERSATION.of(lang),
            Part::Free => lang::context::FREE_SPACE.of(lang),
            Part::CompactionBuffer => lang::context::COMPACTION_BUFFER.of(lang),
        }
    }

    /// The colour that stands for it: blue, amber, violet and green for the
    /// four parts that hold something, then two greys for what is left — the
    /// darker one for the room after the conversation, the lighter one for the
    /// reserve held back for the answer. Every one of them is bright enough to
    /// see on the dark page, and far enough from its neighbours on the bar to
    /// be told apart by someone who cannot tell blue from violet.
    pub fn color(self) -> Color {
        match self {
            Part::SystemPrompt => Color::Rgb(97, 175, 239),
            Part::ToolDefinitions => Color::Rgb(229, 192, 123),
            Part::Skills => Color::Rgb(198, 120, 221),
            Part::Conversation => Color::Rgb(152, 195, 121),
            Part::Free => Color::Rgb(70, 78, 92),
            Part::CompactionBuffer => Color::Rgb(139, 147, 161),
        }
    }

    /// Whether the part holds something the turn has already spent. Free space
    /// and the reserve are what is left, not what was used.
    pub fn is_used(self) -> bool {
        matches!(
            self,
            Part::SystemPrompt | Part::ToolDefinitions | Part::Skills | Part::Conversation
        )
    }
}

/// One part and how many tokens it accounts for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Slot {
    pub part: Part,
    pub tokens: u64,
}

/// What the binary measured, in the one shape the surface draws.
///
/// The four used parts are estimates over text the agent holds; `measured` is
/// the provider's own count for the last request, when there was one. They are
/// kept apart so the panel can say which number it is showing rather than
/// passing a guess off as a measurement.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ContextBreakdown {
    /// The window the binary resolved, or `None` when nobody knows it.
    pub window: Option<u64>,
    pub system_prompt: u64,
    pub tool_definitions: u64,
    pub skills: u64,
    pub conversation: u64,
    /// The reserve the agent compacts at, from `compaction.effective_reserve`.
    pub reserve: u64,
    /// The provider's `prompt_tokens` for the last request, when it answered.
    pub measured: Option<u64>,
}

impl ContextBreakdown {
    /// What the conversation has spent: the four parts it holds.
    pub fn used(&self) -> u64 {
        self.system_prompt
            .saturating_add(self.tool_definitions)
            .saturating_add(self.skills)
            .saturating_add(self.conversation)
    }

    /// The reserve, never more than the window it sits in. A window smaller
    /// than the default reserve still has a threshold above zero.
    pub fn buffer(&self) -> u64 {
        match self.window {
            Some(window) => self.reserve.min(window),
            None => self.reserve,
        }
    }

    /// The point auto-compaction fires at, in tokens: the window less the
    /// reserve. `None` while the window is unknown, because a threshold needs
    /// something to be a fraction of.
    pub fn limit(&self) -> Option<u64> {
        self.window
            .map(|window| window.saturating_sub(self.buffer()))
    }

    /// The threshold as a percentage of the window, computed from the reserve
    /// rather than from a constant. `None` while the window is unknown.
    pub fn auto_compact_at(&self) -> Option<u64> {
        let window = self.window?;
        if window == 0 {
            return None;
        }
        let limit = self.limit().unwrap_or(0);
        Some(limit.saturating_mul(100) / window)
    }

    /// Room left before the threshold. A conversation past it has none, and the
    /// panel says so instead of drawing a negative stretch.
    pub fn free(&self) -> u64 {
        match self.limit() {
            Some(limit) => limit.saturating_sub(self.used()),
            None => 0,
        }
    }

    /// Whether the conversation has already passed the threshold it would
    /// compact at.
    pub fn overflow(&self) -> bool {
        self.window.is_some() && self.used() > self.limit().unwrap_or(0)
    }

    /// The six parts with their numbers, in paint order.
    ///
    /// Free space absorbs the remainder of the window; the buffer keeps the
    /// reserve. A window that is smaller than what the conversation already
    /// holds leaves both at zero — the bar then reads full, which is the truth
    /// — instead of folding the overflow into a stretch that does not exist.
    pub fn slots(&self) -> Vec<Slot> {
        vec![
            Slot {
                part: Part::SystemPrompt,
                tokens: self.system_prompt,
            },
            Slot {
                part: Part::ToolDefinitions,
                tokens: self.tool_definitions,
            },
            Slot {
                part: Part::Skills,
                tokens: self.skills,
            },
            Slot {
                part: Part::Conversation,
                tokens: self.conversation,
            },
            Slot {
                part: Part::Free,
                tokens: self.free(),
            },
            Slot {
                part: Part::CompactionBuffer,
                tokens: self.buffer(),
            },
        ]
    }

    /// The share of the window a number is, floored, and reported as `<1%` when
    /// it is real but smaller than a percent. `0%` means zero, which is a
    /// number worth telling apart from "nearly nothing".
    pub fn percent_text(&self, tokens: u64) -> String {
        let Some(window) = self.window.filter(|window| *window > 0) else {
            return String::new();
        };
        percent_text(tokens, window)
    }
}

/// `0%`, `<1%` or the floored percentage of `window` that `tokens` is.
pub fn percent_text(tokens: u64, window: u64) -> String {
    if window == 0 {
        return String::new();
    }
    if tokens == 0 {
        return "0%".to_string();
    }
    let percent = tokens.saturating_mul(100) / window;
    if percent == 0 {
        "<1%".to_string()
    } else {
        format!("{percent}%")
    }
}

/// A token count the way a footer says it: `980`, `57k`, `1.05M`.
///
/// Rounded, not truncated, and with the trailing zeros of a fraction dropped, so
/// `1.05M` and `1M` are the same number written at two sizes.
pub fn tokens_text(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 1_000_000 {
        let thousands = (tokens + 500) / 1_000;
        return format!("{thousands}k");
    }
    let hundredths = (tokens + 5_000) / 10_000;
    let whole = hundredths / 100;
    let fraction = hundredths % 100;
    if fraction == 0 {
        format!("{whole}M")
    } else if fraction.is_multiple_of(10) {
        format!("{whole}.{}M", fraction / 10)
    } else {
        format!("{whole}.{fraction:02}M")
    }
}

/// The panel's title row: `Context  5% (57k of 1.05M tokens)`, or what is left
/// to say when nobody resolved a window.
pub fn title(breakdown: &ContextBreakdown, lang: Lang) -> String {
    let used = breakdown.used();
    let used_text = tokens_text(used);
    match breakdown.window.filter(|window| *window > 0) {
        Some(window) => lang::context::title(
            lang,
            (&used_text, used),
            Some((&percent_text(used, window), &tokens_text(window), window)),
        ),
        None => lang::context::title(lang, (&used_text, used), None),
    }
}

/// The mark above the bar: `auto-compact at 87% ▼`, or `None` when there is no
/// window to be a fraction of.
pub fn threshold(breakdown: &ContextBreakdown, lang: Lang) -> Option<String> {
    breakdown
        .auto_compact_at()
        .map(|percent| lang::context::mark(lang, percent))
}

/// The column the `▼` of [`threshold`] sits on, out of a bar `cells` wide: the
/// threshold's own fraction of the bar, kept inside it so the arrow never
/// leaves the row it marks.
pub fn threshold_column(breakdown: &ContextBreakdown, cells: u16) -> u16 {
    let cells = cells as u64;
    let Some(window) = breakdown.window.filter(|window| *window > 0) else {
        return 0;
    };
    let limit = breakdown.limit().unwrap_or(0).min(window);
    let at = limit.saturating_mul(cells) / window;
    at.min(cells.saturating_sub(1)) as u16
}

/// One cell of the bar, and the part it stands for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub part: Part,
    /// Whether this cell is the body of the stretch or its tail.
    pub tail: bool,
}

/// The bar's cells, `width` of them, split by the share each part holds.
///
/// Largest remainder, so the cells always add up to the width asked for: a part
/// that rounds to nothing gets no cell, and the last cells go to whichever parts
/// lost the most in rounding. A window of zero or an unknown window paints
/// nothing rather than a bar of invented shares.
pub fn bar_cells(breakdown: &ContextBreakdown, width: u16) -> Vec<Cell> {
    let width = width as usize;
    let Some(window) = breakdown.window.filter(|window| *window > 0) else {
        return Vec::new();
    };
    let slots = breakdown.slots();
    // Exact shares in thousandths of the bar, so rounding has something to work
    // with and nothing has to touch floats.
    let shares: Vec<(usize, usize, u128)> = slots
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let tokens = slot.tokens.min(window) as u128;
            let exact = tokens * (width as u128) * 1000 / (window as u128);
            (index, (exact / 1000) as usize, exact % 1000)
        })
        .collect();
    let mut counts: Vec<usize> = shares.iter().map(|(_, whole, _)| *whole).collect();
    // Largest remainder: a cell that rounding left over goes to the part that
    // lost the most of one, and the cells still add up to the width.
    let mut order: Vec<usize> = (0..shares.len()).collect();
    order.sort_by(|left, right| shares[*right].2.cmp(&shares[*left].2).then(left.cmp(right)));
    let mut short = width.saturating_sub(counts.iter().sum::<usize>());
    let mut at = 0;
    while short > 0 && !order.is_empty() {
        counts[order[at % order.len()]] += 1;
        short -= 1;
        at += 1;
    }
    // Painted in part order, whatever order the remainder handed the cells out.
    let mut cells: Vec<usize> = Vec::with_capacity(width);
    for (index, count) in counts.iter().enumerate() {
        cells.extend(std::iter::repeat_n(index, *count));
    }
    cells.truncate(width);
    cells
        .iter()
        .enumerate()
        .map(|(index, part_index)| Cell {
            part: slots[*part_index].part,
            tail: index + 1 == cells.len() || cells[index + 1] != *part_index,
        })
        .collect()
}

/// The bar as one styled line: every cell a block in its part's colour.
pub fn bar(breakdown: &ContextBreakdown, width: u16) -> Line<'static> {
    let cells = bar_cells(breakdown, width);
    let mut spans: Vec<Span<'static>> = Vec::new();
    for cell in cells {
        spans.push(Span::styled("█", Style::default().fg(cell.part.color())));
    }
    Line::from(spans)
}

/// One legend row: the swatch, the name, its share and its count.
///
/// Percentages need a window; without one the row still names the part and says
/// how many tokens it holds, and leaves the share out rather than inventing one.
pub fn legend_row(slot: &Slot, breakdown: &ContextBreakdown, lang: Lang) -> Line<'static> {
    let mut spans = vec![
        Span::styled("■ ", Style::default().fg(slot.part.color())),
        Span::styled(
            format!("{:<17}", slot.part.label(lang)),
            Style::default()
                .fg(Color::Rgb(240, 249, 255))
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if breakdown.window.is_some_and(|window| window > 0) {
        let percent = breakdown.percent_text(slot.tokens);
        spans.push(Span::styled(
            format!("{percent:>5}"),
            Style::default().fg(Color::Rgb(148, 163, 184)),
        ));
    }
    spans.push(Span::styled(
        format!(
            " ({})",
            lang::context::counted(lang, slot.tokens, &tokens_text(slot.tokens))
        ),
        Style::default().fg(Color::Rgb(148, 163, 184)),
    ));
    Line::from(spans)
}

/// The dock's foot: the one button it draws, and the one thing in the panel a
/// click can answer.
///
/// The key's own name is the protocol's and is the same word in both languages;
/// what it does comes from [`lang::context::CLOSE`], so the target the pointer
/// lands on is always the words the frame drew.
pub fn footer(lang: Lang) -> String {
    format!("Esc{}", lang::context::CLOSE.of(lang))
}

/// What a press on the panel asks for. One button, so one answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// [`footer`]: the panel goes away.
    Close,
}

/// One place in the panel that answers a press.
///
/// Rows are counted from the panel's own first row and columns from its first
/// column, so the caller adds the origin it drew the panel at; a frame that
/// hands these coordinates back to the pointer cannot be off by the frame around
/// them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hit {
    pub row: u16,
    pub column: u16,
    pub width: u16,
    pub act: Act,
}

/// The panel's foot as a click target, when the height left room for it.
///
/// Nothing else in the panel answers a press — the bar and the legend are a
/// reading, not a control — so this is the whole of the panel's hit list, and an
/// empty answer means the frame had no foot to point at. The target is measured
/// against [`footer`] in the language the frame is drawn in, so a dock in
/// Vietnamese answers over its own words rather than over the English ones.
pub fn footer_hits(breakdown: &ContextBreakdown, width: u16, height: u16, lang: Lang) -> Vec<Hit> {
    let (_, foot) = draw(breakdown, width, height, false, lang);
    let Some(row) = foot else {
        return Vec::new();
    };
    // A panel narrower than the words cuts them, so the target is what was
    // drawn and not what the words say.
    let wide = (width as usize).min(footer(lang).chars().count()) as u16;
    if wide == 0 {
        return Vec::new();
    }
    vec![Hit {
        row,
        column: 0,
        width: wide,
        act: Act::Close,
    }]
}

/// Every row of the panel, given the width and height it was handed.
///
/// Four rows always fit — the title, the mark, the bar and the keys — and the
/// legend is what the height decides: a short panel keeps the bar and drops the
/// legend rows, never the other way round. Every row fills exactly `width`
/// columns, so the inside of the frame is one rectangle and no row ends short of
/// it, and a panel with no room at all draws nothing.
pub fn panel(
    breakdown: &ContextBreakdown,
    width: u16,
    height: u16,
    lang: Lang,
) -> Vec<Line<'static>> {
    draw(breakdown, width, height, false, lang).0
}

/// The panel with the pointer on its foot.
///
/// The button takes the tint every link takes, and its `Esc` keeps the accent so
/// the eye lands on the key rather than on the word beside it; the rest of the
/// panel is a reading and never changes under the pointer.
pub fn panel_hovered(
    breakdown: &ContextBreakdown,
    width: u16,
    height: u16,
    hovered: bool,
    lang: Lang,
) -> Vec<Line<'static>> {
    draw(breakdown, width, height, hovered, lang).0
}

/// The rows, and which of them carries the foot's button.
///
/// The drawing and the hit list are two readings of this one function, which is
/// what keeps a target on the row the frame drew — the same bargain
/// `model_panel` makes with its `Plan`.
fn draw(
    breakdown: &ContextBreakdown,
    width: u16,
    height: u16,
    hovered: bool,
    lang: Lang,
) -> (Vec<Line<'static>>, Option<u16>) {
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 {
        return (Vec::new(), None);
    }
    let mut rows: Vec<Line<'static>> = Vec::new();
    rows.push(fill(title_row(breakdown, width, lang), width));
    if let Some(mark) = threshold(breakdown, lang) {
        rows.push(fill(
            clip(
                marked(mark, threshold_column(breakdown, width as u16), width),
                width,
            ),
            width,
        ));
    }
    rows.push(fill(bar(breakdown, width as u16), width));
    // One row for the legend and one for the keys has to survive, so the legend
    // is what a short panel gives up.
    for slot in breakdown.slots() {
        if rows.len() + 2 > height {
            break;
        }
        rows.push(fill(fit(legend_row(&slot, breakdown, lang), width), width));
    }
    let foot = (rows.len() < height).then(|| {
        let at = rows.len() as u16;
        rows.push(fill(fit(footer_row(hovered, lang), width), width));
        at
    });
    rows.truncate(height);
    (rows, foot)
}

/// The foot's button — `Esc close`, or the same in the language the dock speaks —
/// in the accent and the quiet grey or, under the pointer, in the tint every click
/// target takes.
fn footer_row(hovered: bool, lang: Lang) -> Line<'static> {
    let (key, rest) = if hovered {
        (crate::mouse::hover_accent(), crate::mouse::hover_style())
    } else {
        (
            Style::default()
                .fg(Color::Rgb(56, 214, 238))
                .add_modifier(Modifier::BOLD),
            Style::default().fg(Color::Rgb(148, 163, 184)),
        )
    };
    Line::from(vec![
        Span::styled("Esc", key),
        Span::styled(lang::context::CLOSE.of(lang), rest),
    ])
}

/// Pad a row out to `width` columns.
///
/// Every row of the dock fills the box it was given, so the frame's inside is
/// one rectangle: a row that stopped at its last letter would leave the band of a
/// hovered foot ragged against nothing.
fn fill(mut line: Line<'static>, width: usize) -> Line<'static> {
    let used = line.width();
    if used < width {
        line.spans
            .push(Span::styled(" ".repeat(width - used), Style::default()));
    }
    line
}

/// A styled row cut to `width` columns, with an ellipsis when something was
/// taken off: a legend row is wider than a narrow panel, and a panel that lets
/// one run past its frame draws over its own border.
fn fit(line: Line<'static>, width: usize) -> Line<'static> {
    if line.width() <= width {
        return line;
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut room = width.saturating_sub(1);
    for span in line.spans {
        if room == 0 {
            break;
        }
        let text: String = span.content.chars().take(room).collect();
        room -= text.chars().count();
        spans.push(Span::styled(text, span.style));
    }
    spans.push(Span::styled("…", Style::default()));
    Line::from(spans)
}

/// The mark row, padded so its `▼` stands on `column` — the same column the
/// threshold holds on the bar below it.
///
/// A row too narrow to start the word before the arrow drops that word rather
/// than the arrow: the number is what the reader is looking for, and an arrow
/// shifted off its own threshold would point at the wrong stretch.
fn marked(mark: String, column: u16, width: usize) -> String {
    let chars: Vec<char> = mark.chars().collect();
    let Some(arrow) = chars.len().checked_sub(1) else {
        return String::new();
    };
    let column = column as usize;
    if column < arrow {
        return chars[arrow - column..].iter().collect();
    }
    let pad = " ".repeat(column - arrow);
    let text = format!("{pad}{mark}");
    text.chars().take(width).collect()
}

/// The panel as plain rows, for a surface that has no colour: the REPL prints
/// this, the TUI draws [`panel`].
///
/// The bar keeps its shape but loses its four colours, which a terminal without
/// styling could not show anyway: spent tokens are `█`, room before the
/// threshold is `░`, and the reserve is `▒`, so the three things the reader is
/// comparing stay apart without a palette.
pub fn plain(breakdown: &ContextBreakdown, width: usize, lang: Lang) -> Vec<String> {
    let mut rows = vec![title(breakdown, lang)];
    if let Some(mark) = threshold(breakdown, lang) {
        rows.push(marked(
            mark,
            threshold_column(breakdown, width as u16),
            width,
        ));
    }
    if breakdown.window.is_some_and(|window| window > 0) {
        rows.push(plain_bar(breakdown, width));
    }
    for slot in breakdown.slots() {
        let mut row = format!("■ {:<17}", slot.part.label(lang));
        if breakdown.window.is_some_and(|window| window > 0) {
            row.push_str(&format!("{:>5}", breakdown.percent_text(slot.tokens)));
        }
        row.push_str(&format!(
            " ({})",
            lang::context::counted(lang, slot.tokens, &tokens_text(slot.tokens))
        ));
        rows.push(row);
    }
    if breakdown.overflow() {
        let limit = breakdown.limit().unwrap_or(0);
        rows.push(lang::context::overflow(
            lang,
            &tokens_text(breakdown.used()),
            &tokens_text(limit),
            limit,
        ));
    }
    rows
}

/// The bar in three glyphs, for the plain form.
fn plain_bar(breakdown: &ContextBreakdown, width: usize) -> String {
    bar_cells(breakdown, width as u16)
        .iter()
        .map(|cell| match cell.part {
            Part::Free => '░',
            Part::CompactionBuffer => '▒',
            _ => '█',
        })
        .collect()
}

/// Cut a line to `width` columns without splitting a character.
fn clip(line: String, width: usize) -> Line<'static> {
    Line::from(Span::styled(
        clip_text(line, width),
        Style::default().fg(Color::Rgb(240, 249, 255)),
    ))
}

/// The same cut, as text, for the one row that is not the quiet white.
fn clip_text(line: String, width: usize) -> String {
    if line.chars().count() <= width {
        return line;
    }
    let cut: String = line.chars().take(width.saturating_sub(1)).collect();
    format!("{cut}…")
}

/// The panel's own sentence: `Context  5% (57k of 1.05M tokens)`, in the accent
/// and bold, so the frame says what it is showing before the bar says how much.
fn title_row(breakdown: &ContextBreakdown, width: usize, lang: Lang) -> Line<'static> {
    Line::from(Span::styled(
        clip_text(title(breakdown, lang), width),
        Style::default()
            .fg(Color::Rgb(56, 214, 238))
            .add_modifier(Modifier::BOLD),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of 131072 with the default 16384 reserve, and 57k spent.
    fn measured() -> ContextBreakdown {
        ContextBreakdown {
            window: Some(131_072),
            system_prompt: 9_000,
            tool_definitions: 12_000,
            skills: 2_000,
            conversation: 34_000,
            reserve: 16_384,
            measured: Some(57_400),
        }
    }

    fn windowless() -> ContextBreakdown {
        ContextBreakdown {
            window: None,
            ..measured()
        }
    }

    #[test]
    fn the_used_parts_add_up_to_the_total_the_title_shows() {
        let b = measured();
        assert_eq!(b.used(), 57_000);
        assert_eq!(title(&b, Lang::En), "Context  43% (57k of 131k tokens)");
    }

    /// The mark comes from the reserve the agent compacts with, not from a
    /// constant: 16384 of 131072 is 12.5%, so the threshold is 87%.
    #[test]
    fn the_auto_compact_mark_is_the_reserve_and_not_a_constant() {
        let b = measured();
        assert_eq!(b.auto_compact_at(), Some(87));
        assert_eq!(
            threshold(&b, Lang::En).as_deref(),
            Some("auto-compact at 87% ▼")
        );

        // A smaller window has a smaller threshold, because the reserve is
        // clamped to it rather than subtracted from under zero.
        let small = ContextBreakdown {
            window: Some(20_000),
            reserve: 16_384,
            ..measured()
        };
        assert_eq!(small.auto_compact_at(), Some(18));
        let tiny = ContextBreakdown {
            window: Some(8_000),
            reserve: 16_384,
            ..measured()
        };
        assert_eq!(tiny.buffer(), 8_000);
        assert_eq!(tiny.auto_compact_at(), Some(0));
        assert_eq!(tiny.free(), 0);
    }

    /// The six parts are six colours, and the swatch on a legend row is the
    /// colour its cells have on the bar: a reader who matches the two is
    /// looking at one palette, not two.
    #[test]
    fn every_part_has_its_own_colour_and_the_legend_matches_the_bar() {
        let b = measured();
        let mut seen: Vec<Color> = Vec::new();
        for part in Part::ALL {
            assert!(
                !seen.contains(&part.color()),
                "{:?} reuses a colour",
                part.label(Lang::En)
            );
            seen.push(part.color());
        }
        let cells = bar_cells(&b, 40);
        for slot in b.slots() {
            let row = legend_row(&slot, &b, Lang::En);
            assert_eq!(
                row.spans[0].style.fg,
                Some(slot.part.color()),
                "the swatch of {} is not its bar colour",
                slot.part.label(Lang::En)
            );
        }
        // Every part that holds something is on the bar it fits in.
        for part in [
            Part::SystemPrompt,
            Part::ToolDefinitions,
            Part::Skills,
            Part::Conversation,
        ] {
            assert!(
                cells.iter().any(|cell| cell.part == part),
                "{:?} never reaches a 40-cell bar",
                part.label(Lang::En)
            );
        }
    }

    /// No window means no percentage, no bar and no threshold: the panel says
    /// what it knows instead of drawing a bar over a guessed limit.
    #[test]
    fn an_unknown_window_draws_no_bar_and_no_mark() {
        let b = windowless();
        assert_eq!(b.limit(), None);
        assert_eq!(b.auto_compact_at(), None);
        assert_eq!(threshold(&b, Lang::En), None);
        assert!(bar_cells(&b, 40).is_empty());
        assert_eq!(title(&b, Lang::En), "Context (57k tokens · window unknown)");
        // The same panel in Vietnamese: the words a reader who chose it reads,
        // and the unit that language does not inflect.
        assert_eq!(
            title(&b, Lang::Vi),
            "Context (57k token · chưa rõ context window)"
        );
        // And the legend still names the parts and their counts.
        let row = legend_row(&b.slots()[0], &b, Lang::En);
        let text: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("System prompt"), "{text}");
        assert!(text.contains("(9k tokens)"), "{text}");
        assert!(!text.contains('%'), "{text}");
    }

    /// A share that is real but under a percent reads `<1%`, and a part with
    /// nothing in it reads `0%`: a guess is never shown as a small number.
    #[test]
    fn a_sliver_reads_as_less_than_one_percent_and_zero_reads_as_zero() {
        let b = ContextBreakdown {
            window: Some(1_000_000),
            skills: 10,
            ..measured()
        };
        assert_eq!(b.percent_text(10), "<1%");
        assert_eq!(b.percent_text(0), "0%");
        assert_eq!(b.percent_text(5_000), "<1%");
        assert_eq!(b.percent_text(10_000), "1%");
    }

    /// The cells always add up to the width asked for, and the six parts keep
    /// their order, at every width from a sliver to a wide terminal.
    #[test]
    fn the_bar_fills_its_width_at_every_size() {
        for width in [1u16, 3, 12, 20, 40, 80, 140] {
            let b = measured();
            let cells = bar_cells(&b, width);
            assert_eq!(cells.len(), width as usize, "width {width}");
            let order: Vec<Part> = cells.iter().map(|cell| cell.part).collect();
            for window in order.windows(2) {
                assert!(
                    part_index(window[0]) <= part_index(window[1]),
                    "width {width}: {order:?} runs backwards"
                );
            }
        }
    }

    fn part_index(part: Part) -> usize {
        Part::ALL.iter().position(|p| *p == part).unwrap_or(0)
    }

    /// The free stretch is what is left before the threshold, and a full window
    /// leaves none rather than a negative one.
    #[test]
    fn free_space_is_what_is_left_before_the_threshold() {
        let b = measured();
        assert_eq!(b.limit(), Some(114_688));
        assert_eq!(b.free(), 114_688 - 57_000);
        let full = ContextBreakdown {
            conversation: 200_000,
            ..measured()
        };
        assert_eq!(full.free(), 0);
        assert!(full.overflow());
        assert!(!b.overflow());
        // Past the window the shares are clamped, not folded: the bar still
        // fills its width.
        assert_eq!(bar_cells(&full, 30).len(), 30);
    }

    /// The numbers a reader compares are written the way the footer writes them.
    #[test]
    fn counts_are_written_the_way_the_footer_writes_them() {
        assert_eq!(tokens_text(0), "0");
        assert_eq!(tokens_text(980), "980");
        assert_eq!(tokens_text(1_000), "1k");
        assert_eq!(tokens_text(57_400), "57k");
        assert_eq!(tokens_text(131_072), "131k");
        assert_eq!(tokens_text(1_048_576), "1.05M");
        assert_eq!(tokens_text(1_000_000), "1M");
        assert_eq!(tokens_text(1_100_000), "1.1M");
    }

    /// The arrow stays on the bar it marks: inside the row at every width, and
    /// at the threshold's own fraction of it.
    #[test]
    fn the_threshold_arrow_never_leaves_the_bar() {
        let b = measured();
        for cells in [1u16, 2, 9, 20, 40, 139] {
            let column = threshold_column(&b, cells);
            assert!(column < cells.max(1), "cells {cells}: column {column}");
        }
        assert_eq!(threshold_column(&b, 100), 87);
        assert_eq!(threshold_column(&windowless(), 100), 0);
    }

    /// Every row of the panel fits the width it was given, and a panel too small
    /// to hold anything says nothing rather than panicking.
    #[test]
    fn every_row_fits_the_width_it_was_given() {
        for width in [1u16, 6, 20, 40, 80, 140] {
            let rows = panel(&measured(), width, 12, Lang::En);
            for row in &rows {
                let text: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
                assert!(
                    text.chars().count() <= width as usize,
                    "width {width}: {text:?} is {} wide",
                    text.chars().count()
                );
            }
        }
        assert!(panel(&measured(), 0, 12, Lang::En).is_empty());
        assert!(panel(&measured(), 40, 0, Lang::En).is_empty());
    }

    /// Every row fills the width it was handed — the dock's inside is one
    /// rectangle — and the foot's target never points outside it.
    #[test]
    fn every_row_fills_the_width_and_the_foot_stays_inside() {
        for width in [20u16, 40, 80] {
            for height in [4u16, 9, 12] {
                let rows = panel(&measured(), width, height, Lang::En);
                assert!(rows.len() <= height as usize, "width {width}");
                for row in &rows {
                    let text: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
                    assert_eq!(
                        text.chars().count(),
                        width as usize,
                        "width {width}, height {height}: {text:?}"
                    );
                }
                for hit in footer_hits(&measured(), width, height, Lang::En) {
                    assert!(
                        hit.row < rows.len() as u16,
                        "width {width}: row {}",
                        hit.row
                    );
                    assert!(
                        u32::from(hit.column) + u32::from(hit.width) <= u32::from(width),
                        "width {width}: {hit:?}"
                    );
                }
            }
        }
    }

    /// The foot is the panel's one control: it stands on the last row the height
    /// left for it, says what it does, and a press there is `Close`.
    #[test]
    fn the_foot_is_the_one_click_target_and_it_closes() {
        let hits = footer_hits(&measured(), 40, 12, Lang::En);
        assert_eq!(hits.len(), 1, "one button, one target");
        assert_eq!(hits[0].act, Act::Close);
        assert_eq!(hits[0].column, 0);
        assert_eq!(hits[0].width, footer(Lang::En).chars().count() as u16);
        let rows = panel(&measured(), 40, 12, Lang::En);
        assert_eq!(
            hits[0].row as usize,
            rows.len() - 1,
            "the foot is the last row the height paid for"
        );
        let text: String = rows[hits[0].row as usize]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.starts_with(&footer(Lang::En)), "{text:?}");

        // A panel too short to hold a foot has no target, and neither has a
        // panel with no room at all.
        assert!(
            footer_hits(&measured(), 40, 3, Lang::En).is_empty(),
            "the bar took it"
        );
        assert!(footer_hits(&measured(), 0, 12, Lang::En).is_empty());
        assert!(footer_hits(&measured(), 40, 0, Lang::En).is_empty());
        // A sliver still names its button, cut to what the frame can hold.
        let narrow = footer_hits(&measured(), 4, 12, Lang::En);
        assert_eq!(narrow.len(), 1, "a narrow dock still answers `Esc`");
        assert!(narrow[0].width <= 4);
    }

    /// The foot takes the tint under the pointer, and nothing else in the panel
    /// changes: the bar and the legend are a reading, not a control.
    #[test]
    fn only_the_foot_is_tinted_under_the_pointer() {
        let tint = crate::mouse::hover_style().bg;
        assert!(tint.is_some());
        for row in panel(&measured(), 40, 12, Lang::En) {
            assert!(
                row.spans.iter().all(|span| span.style.bg.is_none()),
                "no pointer, no tint"
            );
        }

        let lit = panel_hovered(&measured(), 40, 12, true, Lang::En);
        let hint = footer_hits(&measured(), 40, 12, Lang::En)[0];
        for (at, row) in lit.iter().enumerate() {
            let painted: usize = row
                .spans
                .iter()
                .filter(|span| span.style.bg == tint)
                .map(|span| span.content.chars().count())
                .sum();
            if at as u16 == hint.row {
                assert_eq!(
                    painted, hint.width as usize,
                    "the button is the tinted part"
                );
            } else {
                assert_eq!(painted, 0, "row {at} is not a target");
            }
        }
        // The key keeps the accent under the tint, so the eye lands on `Esc`.
        assert_eq!(
            lit[hint.row as usize].spans[0].style.fg,
            crate::mouse::hover_accent().fg
        );
        assert_eq!(lit[hint.row as usize].spans[0].content.as_ref(), "Esc");
    }

    /// The frame says what it is showing in the accent, inside the border: this
    /// dock writes no title on the border for the same reason the model dock does
    /// not — the panel says its own name where the reader is already looking.
    #[test]
    fn the_title_inside_the_frame_is_the_accent() {
        let rows = panel(&measured(), 40, 12, Lang::En);
        assert_eq!(
            rows[0].spans[0].content.as_ref(),
            "Context  43% (57k of 131k tokens)"
        );
        assert_eq!(
            rows[0].spans[0].style.fg,
            Some(Color::Rgb(56, 214, 238)),
            "the accent, the same one the model dock's title takes"
        );
        assert!(rows[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        // The mark under it is what the panel read, not the panel saying what it
        // is: it keeps the quiet white and the smaller voice.
        assert_ne!(rows[1].spans[0].style.fg, Some(Color::Rgb(56, 214, 238)));
        assert!(!rows[1].spans[0].style.add_modifier.contains(Modifier::BOLD));
    }

    /// The six parts, and the one key the foot prints, are the language's: a
    /// reader who chose Vietnamese reads Vietnamese beside the bar, and the target
    /// the pointer lands on is the words the frame drew rather than the English
    /// ones behind them.
    #[test]
    fn the_six_parts_and_the_foot_are_named_in_the_language_the_dock_speaks() {
        let english: Vec<&str> = Part::ALL.iter().map(|part| part.label(Lang::En)).collect();
        assert_eq!(
            english,
            vec![
                "System prompt",
                "Tool definitions",
                "Skills",
                "Conversation",
                "Free space",
                "Compaction buffer",
            ]
        );
        let vietnamese: Vec<&str> = Part::ALL.iter().map(|part| part.label(Lang::Vi)).collect();
        assert_eq!(
            vietnamese,
            vec![
                "System prompt",
                "Định nghĩa tool",
                "Skill",
                "Hội thoại",
                "Chỗ trống",
                "Đệm compaction",
            ],
            "the terms the documents keep stay as they are; the rest are said in Vietnamese"
        );

        // The legend is drawn from the same names: six rows in paint order, each
        // naming its own part in the language asked for.
        let b = measured();
        let slots = b.slots();
        let rows: Vec<String> = slots
            .iter()
            .map(|slot| {
                legend_row(slot, &b, Lang::Vi)
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        for (row, name) in rows.iter().zip(&vietnamese) {
            assert!(row.contains(name), "the row for {name:?} says {row:?}");
        }

        // The foot follows the same language, and so does its target.
        assert_eq!(footer(Lang::En), "Esc close");
        assert_eq!(footer(Lang::Vi), "Esc đóng");
        let panel = panel(&b, 40, 12, Lang::Vi);
        let last: String = panel[panel.len() - 1]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(last.starts_with("Esc đóng"), "{last:?}");
        let hits = footer_hits(&b, 40, 12, Lang::Vi);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].width,
            footer(Lang::Vi).chars().count() as u16,
            "the button is the words the frame drew"
        );
        assert_eq!(
            last.chars()
                .take(hits[0].width as usize)
                .collect::<String>(),
            "Esc đóng"
        );
    }

    /// A count is written with the unit that agrees with it: English inflects the
    /// singular, Vietnamese does not inflect at all, so one token reads `1 token`
    /// in both while nine thousand read `9k tokens` in one and `9k token` in the
    /// other.
    #[test]
    fn a_count_of_one_takes_the_singular_unit_and_every_other_count_the_plural() {
        assert_eq!(lang::context::unit(Lang::En, 0), "tokens");
        assert_eq!(lang::context::unit(Lang::En, 1), "token");
        assert_eq!(lang::context::unit(Lang::En, 2), "tokens");
        assert_eq!(lang::context::unit(Lang::Vi, 0), "token");
        assert_eq!(lang::context::unit(Lang::Vi, 1), "token");
        assert_eq!(lang::context::unit(Lang::Vi, 57_000), "token");
        assert_eq!(lang::context::counted(Lang::En, 1, "1"), "1 token");
        assert_eq!(lang::context::counted(Lang::En, 9_000, "9k"), "9k tokens");

        // A legend row says it: one token of skills.
        let one = ContextBreakdown {
            skills: 1,
            ..measured()
        };
        let skills = 2;
        let text: String = legend_row(&one.slots()[skills], &one, Lang::En)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("(1 token)"), "{text:?}");
        let text: String = legend_row(&one.slots()[skills], &one, Lang::Vi)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("(1 token)"), "{text:?}");

        // And the title's own count: a window of one token is one token.
        let window_of_one = ContextBreakdown {
            window: Some(1),
            system_prompt: 1,
            tool_definitions: 0,
            skills: 0,
            conversation: 0,
            reserve: 16_384,
            measured: None,
        };
        assert_eq!(
            title(&window_of_one, Lang::En),
            "Context  100% (1 of 1 token)"
        );
        assert_eq!(
            title(&window_of_one, Lang::Vi),
            "Context  100% (1 trên 1 token)"
        );
        // A tiny count is still counted: two tokens is not one.
        let two = ContextBreakdown {
            window: Some(1_000),
            system_prompt: 2,
            tool_definitions: 0,
            skills: 0,
            conversation: 0,
            reserve: 16_384,
            measured: None,
        };
        assert_eq!(title(&two, Lang::En), "Context  <1% (2 of 1k tokens)");
    }
}
