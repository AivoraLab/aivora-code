use super::*;

impl App {
    /// A press: inside the transcript it starts a selection, and the release
    /// turns that into a copy or, if the hand never moved, a click on a block
    /// header.
    pub(crate) fn press(&mut self, x: u16, y: u16) {
        if self.page.is_some() {
            // On the page, only the conversation in the preview is text to
            // select; the columns are places to click, and a press there is a
            // click waiting for its release.
            self.pressed = Some((x, y));
            self.selection =
                mouse::contains(self.page_preview_text, x, y).then(|| Selection::new(x, y));
            return;
        }
        // The plan panel covers the composer, and the three answers on its foot
        // are its own cells: a press there is a click waiting for its release, and
        // a press on the plan itself is a click on nothing — never the start of a
        // selection over text the reader cannot move.
        if self.plan_offer.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        // The panel and the popup are painted over the page, so a press there
        // must not start a selection or reach the block underneath them. The
        // `/context` dock answers on one button and nowhere else, so a press
        // anywhere else in it is not a click waiting at all.
        if self.context.is_some() {
            let on_foot = self
                .context_hits
                .iter()
                .any(|rect| mouse::contains(*rect, x, y));
            self.pressed = on_foot.then_some((x, y));
            self.selection = None;
            return;
        }
        // The model dock is a list and a foot: a press on it is a click waiting
        // for its release, and the release says what the cell it landed on
        // means — a model row, a button, or a cell of the form.
        if self.models.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        // The skills dock is a list and a foot too: a press on it is a click
        // waiting for its release, and the release says what the cell it landed
        // on means — a row, its mark, or a button of the foot.
        if self.skills.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        // The MCP dock is a list and a foot as well: the release says what the
        // cell it landed on means — a row, its mark, or a button of the foot.
        if self.mcp.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        // The settings dock is four rows and a foot: the release says which row the
        // pointer landed on, or which button of the foot it fell in.
        if self.settings.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        if self.palette.is_some() {
            // The popup sits over the page and covers the composer's rows, so
            // only its own box answers: a press on one of its rows is a click
            // waiting for its release, and a press anywhere else is not a click
            // at all — it must not start a selection over text nobody can see.
            let on_box = self
                .palette_link
                .is_some_and(|rect| mouse::contains(rect, x, y));
            self.pressed = on_box.then_some((x, y));
            self.selection = None;
            return;
        }
        self.pressed = Some((x, y));
        // The pin is painted over the page's first rows, so a press on it is a
        // click on the question it names, never the start of a selection over
        // text it covers.
        let on_pin = self
            .sticky
            .is_some_and(|(_, rect)| mouse::contains(rect, x, y));
        let in_chat = !on_pin && matches!(self.regions.hit(x, y), Some(Target::Chat));
        self.selection = in_chat.then(|| Selection::new(x, y));
    }

    /// A drag, clamped to the transcript so the highlight cannot spill over
    /// the composer or the footer.
    pub(crate) fn drag_to(&mut self, x: u16, y: u16) {
        let area = if self.page.is_some() {
            self.page_preview_text
        } else {
            self.chat_area
        };
        let Some(selection) = &mut self.selection else {
            return;
        };
        selection.extend(
            x.clamp(area.x, area.right().saturating_sub(1)),
            y.clamp(area.y, area.bottom().saturating_sub(1)),
        );
    }

    /// A release. A hand that barely moved is a click on a block header; a
    /// real drag copies the text it covered and says how much.
    pub(crate) fn release(&mut self, x: u16, y: u16) {
        let pressed = self.pressed.take();
        let moved = pressed.is_some_and(|(px, py)| px.abs_diff(x) > 2 || py != y);
        let selection = self.selection.take();
        if self.plan_offer.is_some() {
            // The panel covers the composer: a click there is one of the three
            // answers, and a drag over it selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.plan_click(px, py);
                }
            }
            return;
        }
        if self.models.is_some() {
            // The dock covers the composer: a click there is the model list, a
            // button of its foot or a cell of its form, and a drag over it
            // selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.model_click(px, py);
                }
            }
            return;
        }
        if self.skills.is_some() {
            // The dock covers the composer: a click there is a skill row, its
            // mark or a button of the foot, and a drag over it selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.skills_click(px, py);
                }
            }
            return;
        }
        if self.mcp.is_some() {
            // The dock covers the composer: a click there is a server row, its mark
            // or a button of the foot, and a drag over it selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.mcp_click(px, py);
                }
            }
            return;
        }
        if self.settings.is_some() {
            // The dock covers the composer: a click there is a setting row or a button
            // of the foot, and a drag over it selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.settings_click(px, py);
                }
            }
            return;
        }
        if self.context.is_some() {
            // The one thing the dock answers: its foot, which closes it. The rest
            // of the panel is a reading, and a click there is nothing at all.
            if !moved {
                if let Some((px, py)) = pressed {
                    let on_foot = self
                        .context_hits
                        .iter()
                        .any(|rect| mouse::contains(*rect, px, py));
                    if on_foot {
                        self.close_context();
                    }
                }
            }
            return;
        }
        if self.page.is_some() {
            if !moved {
                if let Some((px, py)) = pressed {
                    self.page_click(px, py);
                }
                return;
            }
            let Some(selection) = selection else {
                return;
            };
            let rows = self.page_preview_lines();
            let text = selection.text(&rows, self.page_preview_text.y);
            if text.trim().is_empty() {
                return;
            }
            let lines = text.lines().count();
            let notice = if selection::copy(&text) {
                lang::copy::copied(self.lang(), lines)
            } else {
                lang::copy::NO_CLIPBOARD.of(self.lang()).to_string()
            };
            if let Some(page) = self.page.as_mut() {
                page.set_notice(Some(notice));
            }
            return;
        }
        if self.palette.is_some() {
            // The popup is over the page and the composer: a click on one of
            // its rows takes that row, and a click on its frame or anywhere else
            // is nothing at all. A drag over it selects no text.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.palette_click(px, py);
                }
            }
            return;
        }
        if !moved {
            if let Some((px, py)) = pressed {
                if self.click_link(px, py) {
                    return;
                }
                self.toggle_header_at(py);
            }
            return;
        }
        let Some(selection) = selection else {
            return;
        };
        let text = selection.text(&self.chat_rows, self.chat_area.y);
        if text.trim().is_empty() {
            // Nothing was covered: this was a click with a wobble, not a drag
            // over text. Open the block it landed on.
            if let Some((_, py)) = pressed {
                self.toggle_header_at(py);
            }
            return;
        }
        let lines = text.lines().count();
        self.status = if selection::copy(&text) {
            lang::copy::copied(self.lang(), lines)
        } else {
            lang::copy::NO_CLIPBOARD.of(self.lang()).to_string()
        };
    }

    /// Open or fold the block whose header sits on screen row `y`: the group's
    /// summary line, or one of the items inside it.
    pub(crate) fn toggle_header_at(&mut self, y: u16) {
        // Items sit inside their turn, so the spans nest: the tightest one that
        // covers the row is the thing the reader pointed at.
        let Some(header) = self
            .headers
            .iter()
            .filter(|(first, last, _)| *first <= y && y <= *last)
            .min_by_key(|(first, last, _)| last.saturating_sub(*first))
            .map(|(_, _, header)| *header)
        else {
            return;
        };
        // Group summaries and their items fold on different sets, so folding
        // one item cannot fold the group that holds it.
        let set = if header.group {
            &mut self.folded
        } else {
            &mut self.folded_items
        };
        if !set.remove(&header.key) {
            set.insert(header.key);
        }
    }

    /// Point the hover at a cell, and report whether that changed anything.
    ///
    /// `false` is the answer that matters: the caller can then read the next
    /// event without painting, and a pointer travelling inside one region — or
    /// across the transcript — costs nothing at all.
    ///
    /// A move also says something a tint cannot: a hand resting on a row of the
    /// `/` popup is the reader choosing that row, so the row takes the highlight
    /// and the frame is worth painting even though the cell is over no target.
    pub(crate) fn hover(&mut self, x: u16, y: u16) -> bool {
        let next = self.hover_target(x, y);
        let lit = next != self.hovered;
        self.hovered = next;
        let row = self.hover_palette_row(x, y);
        lit || row
    }

    /// Highlight the row of the `/` popup the pointer is resting on, and report
    /// whether that moved it.
    ///
    /// The rows carry no tint of their own, so `hover_target` has nothing to say
    /// about them — but the row under the pointer is the row the reader is
    /// aiming at, and it becomes the one `Enter`, `Tab` and a click would answer,
    /// the same state `Up`, `Down` and the wheel move. `palette_row` is the same
    /// geometry a click measures against, so the box's top rule, its scroll
    /// offset and the blank row a short list leaves are answered once, in one
    /// place: a rule, a filler row, a cell outside the box, or any cell at all
    /// while no popup is drawn moves nothing.
    ///
    /// A move inside the window never scrolls it — the entry it names is already
    /// one of the rows in view — so the box cannot shift out from under a
    /// pointer that is standing still.
    fn hover_palette_row(&mut self, x: u16, y: u16) -> bool {
        let Some(area) = self
            .palette_link
            .filter(|rect| mouse::contains(*rect, x, y))
        else {
            return false;
        };
        let Some(at) = self.palette_row(area, y) else {
            return false;
        };
        let Some(open) = self.palette.as_mut() else {
            return false;
        };
        let lit = {
            let view = open.view();
            view.offset + view.selected
        };
        if lit == at {
            // The row is already the one the surface would answer, so a pointer
            // travelling inside it has nothing left to change.
            return false;
        }
        open.select(at);
        true
    }

    /// What a pointer at this cell is over, if it is over something a click
    /// answers. The page owns the frame while it is open, so it is asked first
    /// and nothing behind it is hoverable.
    pub(crate) fn hover_target(&self, x: u16, y: u16) -> Option<Hover> {
        if self.page.is_some() {
            if mouse::contains(self.page_folders_area, x, y) {
                return self
                    .page_folders
                    .iter()
                    .find(|(row, _)| *row == y)
                    .map(|(row, _)| Hover::Folder(*row));
            }
            if mouse::contains(self.page_preview_text, x, y) {
                return Some(Hover::Preview(y));
            }
            if mouse::contains(self.page_list, x, y) {
                return self
                    .page_rows
                    .iter()
                    .find(|(row, _)| *row == y)
                    .map(|(row, _)| Hover::Session(*row));
            }
            return None;
        }
        // The plan panel is drawn over the composer's row, so it is asked before
        // anything behind it, and it answers only about what it drew: the three
        // answers on its foot, and nothing on the plan itself.
        if let Some(at) = self
            .plan_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::PlanKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        // The docks are drawn over the composer's row, so they are asked before
        // anything behind them — and they answer only about what they drew: a
        // foot's button, a row of the form, or the one button `/context` has.
        if let Some(at) = self
            .model_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::PanelKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        if let Some(at) = self
            .skills_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::SkillsKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        if let Some(at) = self
            .mcp_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::McpKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        if let Some(at) = self
            .settings_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::SettingsKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        if self
            .context_hits
            .iter()
            .any(|rect| mouse::contains(*rect, x, y))
        {
            return Some(Hover::ContextClose);
        }
        // The `/` popup paints no tint of its own, so no cell of the box is a
        // hover target: over a row the move is spent on the highlight instead,
        // and a cell of the box that reached a link behind it would light up
        // something the reader cannot see.
        if self
            .palette_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return None;
        }
        if let Some((_, rect)) = self.sticky {
            if mouse::contains(rect, x, y) {
                return Some(Hover::Pin);
            }
        }
        if self
            .sessions_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::SessionsLink);
        }
        if self
            .ctx_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::Gauge);
        }
        if self
            .model_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::ModelTitle);
        }
        if self
            .thinking_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::ThinkingTitle);
        }
        if self
            .mode_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::ModeTitle);
        }
        if self
            .cancel_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::CancelRun);
        }
        // The way back to the tail: it is drawn only while the reader is away
        // from it, so a cell over it is a cell over a trip they can make.
        if self
            .jump_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::JumpToBottom);
        }
        // The plan bar: it is drawn above the running line, and only while the run
        // holds a list, so a cell over it is a cell over a checklist to open.
        if self
            .todo_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::TodoBar);
        }
        // The queue strip is asked last and before nothing: it is drawn where
        // the loading tier is, above the composer, and its own rows are the only
        // things there that answer a press.
        for (rect, slot) in &self.queue_hits {
            if mouse::contains(*rect, x, y) {
                return Some(match slot {
                    queue::Slot::Steer => Hover::QueueSteer,
                    queue::Slot::Drop => Hover::QueueDrop,
                    queue::Slot::Row(at) => Hover::QueueRow(u8::try_from(*at).unwrap_or(u8::MAX)),
                });
            }
        }
        None
    }

    /// A wheel over the page: over the preview it scrolls the conversation, over
    /// the list it moves the selection, and neither touches the turn behind it.
    pub(crate) fn page_wheel(&mut self, x: u16, y: u16, by: isize) {
        if mouse::contains(self.page_preview, x, y) {
            self.page_scroll_preview(by);
            return;
        }
        self.page_step(by.signum());
    }

    /// A click on the page: a folder row filters the list, a session row
    /// selects it, and a second click on the selected row opens it.
    pub(crate) fn page_click(&mut self, x: u16, y: u16) -> bool {
        // The columns share screen rows, so the click is placed by its column
        // before its row is looked up: row 4 is a folder on the left and a
        // session in the middle at the same time.
        if mouse::contains(self.page_folders_area, x, y) {
            let Some(at) = self
                .page_folders
                .iter()
                .find(|(row, _)| *row == y)
                .map(|(_, at)| *at)
            else {
                return false;
            };
            if let Some(page) = self.page.as_mut() {
                page.click_folder(at);
            }
            self.preview_asked = None;
            self.ask_preview();
            return true;
        }
        if mouse::contains(self.page_preview_text, x, y) {
            // The conversation's rows are where a click folds a run of steps.
            let row = usize::from(y.saturating_sub(self.page_preview_text.y))
                + self
                    .page
                    .as_ref()
                    .map(sessions::Page::preview_top)
                    .unwrap_or(0);
            return self
                .page
                .as_mut()
                .is_some_and(|page| page.click_preview(row));
        }
        if !mouse::contains(self.page_list, x, y) {
            return false;
        }
        let Some(index) = self
            .page_rows
            .iter()
            .find(|(row, _)| *row == y)
            .map(|(_, at)| *at)
        else {
            return false;
        };
        // A click selects the row and asks for its preview; a click on the row
        // that is already selected opens the session, so one click never both
        // chooses a session and commits to it.
        let again = self
            .page
            .as_mut()
            .is_some_and(|page| page.click_session(index));
        if again {
            self.open_selected();
            return true;
        }
        self.ask_preview();
        true
    }

    /// A click on a row of the `/` popup: that row takes the highlight and the
    /// surface answers it the way `Enter` does — the same completion in the
    /// composer, the same command run, the same line sent.
    ///
    /// The box draws a rule over its first and last rows and fills the rows a
    /// short list leaves over with blanks, so only a row the window really holds
    /// takes a press: a rule, a blank row, or a cell outside the box is a press
    /// on nothing.
    pub(crate) fn palette_click(&mut self, x: u16, y: u16) {
        let Some(area) = self.palette_link else {
            return;
        };
        if !mouse::contains(area, x, y) {
            return;
        }
        let Some(at) = self.palette_row(area, y) else {
            return;
        };
        if let Some(open) = self.palette.as_mut() {
            open.select(at);
        }
        // What `Enter` does with the row the popup now highlights: a name that
        // takes an argument is typed for the reader to finish, and one that runs
        // as it stands leaves through the composer.
        if !self.palette_enter() {
            return;
        }
        if let Submission::Line(line) = self.press_enter() {
            // The press is answered deep inside the surface, where the channel
            // that carries a line is not in reach: the line leaves with the next
            // frame, by the door a click on the gauge uses.
            self.pending_line = Some(line);
        }
    }

    /// The entry the box drew on screen row `y`, as an index into the filtered
    /// list: the window stands `offset` rows into the matches, and row zero of
    /// the box is its top rule.
    ///
    /// A press and a move both measure their row here, so the box has one
    /// geometry: a pointer on a cell a click would answer is a pointer on a row
    /// a move highlights.
    fn palette_row(&self, area: Rect, y: u16) -> Option<usize> {
        let view = self.palette.as_ref()?.view();
        // The top rule is the box's own row zero, and a cell above the box has
        // no row at all: both are `None` rather than the first entry.
        let row = usize::from(y.checked_sub(area.y)?.checked_sub(1)?);
        (row < view.rows.len()).then_some(view.offset + row)
    }

    /// A click on something the frame painted that is not a block of the page:
    /// the pin, or the `← sessions` hint. Answers whether it took the click, so
    /// a plain press does not also fold whatever sits under it.
    pub(crate) fn click_link(&mut self, x: u16, y: u16) -> bool {
        if let Some((index, rect)) = self.sticky {
            if mouse::contains(rect, x, y) {
                self.scroll_to_prompt(index);
                return true;
            }
        }
        if self
            .sessions_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            self.open_page();
            return true;
        }
        if self
            .ctx_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The gauge is the second way in, and it leaves the same way a
            // typed line does: one path out of the surface for both.
            self.pending_line = Some("/context".to_string());
            return true;
        }
        if self
            .model_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The name on the border opens the panel directly: it is a view the
            // surface owns, not a command the binary has to run.
            self.open_models();
            return true;
        }
        if self
            .thinking_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The bracket beside the name is the shortcut round the panel, and
            // it walks the level the way the panel's `t` does.
            self.turn_thinking();
            return true;
        }
        if self
            .mode_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The label says what the gate will let through, so it is also the
            // place to change it: one press, one step round the ring.
            self.turn_mode();
            return true;
        }
        if self
            .cancel_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The word on the running line is the same request `Ctrl+C` makes,
            // and it leaves through the same door: the caller sees the flag.
            self.cancel_requested = true;
            return true;
        }
        if self
            .jump_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The chip names the trip `End` makes, so a press makes it: the last
            // line comes back into view and follow is on again, which is what
            // makes the page keep up with the turn as it is written.
            self.scroll_to_end();
            return true;
        }
        if self
            .todo_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The bar is the handle for the list it counts: one press opens the
            // checklist, the next folds it away, and no row of the frame moves
            // when the two heights differ — the tier gives the page its rows back.
            self.toggle_todos();
            return true;
        }
        // The queue's buttons and rows. A row is the one message it shows, so a
        // press drops that one; the two buttons spend the ends of the queue.
        let hit = self
            .queue_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, slot)| *slot);
        match hit {
            Some(queue::Slot::Steer) => {
                self.steer_queued = true;
                return true;
            }
            Some(queue::Slot::Drop) => {
                self.queue.pop_last();
                return true;
            }
            Some(queue::Slot::Row(at)) => {
                self.queue.remove(at);
                return true;
            }
            None => {}
        }
        false
    }

    /// Bring a prompt back under the top edge.
    ///
    /// The scroll lands on the prompt's own first row, where the pin has
    /// nothing left to cover — so the message comes back whole instead of
    /// hidden behind the line that stands for it.
    fn scroll_to_prompt(&mut self, index: usize) {
        if let Some((_, row)) = self.prompt_rows.iter().find(|(at, _)| *at == index) {
            self.follow = false;
            self.top = *row;
        }
    }
}
