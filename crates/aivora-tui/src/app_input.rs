use super::*;

/// The most rows the palette lists before it scrolls: enough to see the
/// commands this build answers, short enough to leave the page readable.
const PALETTE_ROWS: usize = 8;

impl App {
    /// Hand the composer's text over, and say whether there was any.
    ///
    /// Nothing is drawn here: the transcript's prompt block comes from the
    /// `user_message` event, so a message appears once, where it reached the
    /// agent. While a turn runs the text is steering, and the busy clock of the
    /// turn that is already running must not be restarted.
    pub(crate) fn submit(&mut self) -> Option<String> {
        let text = self.input.trim().to_string();
        self.input.clear();
        if text.is_empty() {
            return None;
        }
        if !self.busy {
            self.begin_turn();
        }
        Some(text)
    }

    /// The composer's own commands: the ones that open a view instead of
    /// sending a line to the binary. Returns whether `text` was one of them.
    ///
    /// `/model` with an id is not one of these: naming the model is a change
    /// the binary makes, so it leaves the surface the way a prompt does. `/plan`
    /// is one of them because it is one press with no argument, the same bargain
    /// `Shift+Tab` makes: the surface says which posture it wants and the binary
    /// answers with the one the gate took.
    pub(crate) fn composer_command(&mut self, text: &str) -> bool {
        match text {
            "/sessions" => self.open_page(),
            "/context" => self.open_context(),
            "/model" => self.open_models(),
            "/skills" => self.open_skills(),
            "/mcp" => self.open_mcp(),
            "/plan" => self.toggle_plan(),
            _ => return false,
        }
        self.input.clear();
        true
    }

    /// Ask for the next posture in the ring: what `Shift+Tab` and a press on the
    /// label do.
    ///
    /// The label is deliberately left alone until the answer lands. The gate
    /// belongs to the binary, and a title that renamed itself first would claim a
    /// posture the next tool call was not decided under — for a frame, or for a
    /// whole turn when one owns the gate.
    pub(crate) fn turn_mode(&mut self) {
        let next = next_mode(&self.header.mode);
        self.ask(UiRequest::SetMode {
            mode: next.to_string(),
        });
    }

    /// `/plan`: into the posture that plans, or back out to the default one.
    ///
    /// A toggle rather than a ring step, because it is typed with a purpose: a
    /// reader who types `/plan` twice meant to leave, not to end up in
    /// `accept-edits`.
    fn toggle_plan(&mut self) {
        let next = if self.header.mode == "plan" {
            "ask"
        } else {
            "plan"
        };
        self.ask(UiRequest::SetMode {
            mode: next.to_string(),
        });
    }

    /// Walk the thinking level of the model that answers: `off`, `low`,
    /// `medium`, `high`, then round again.
    ///
    /// The bracket on the border is the shortcut and the `/model` panel is the
    /// long way round; both send the same request, and the binary owns what it
    /// writes. With no model named on the border there is nothing to walk.
    pub(crate) fn turn_thinking(&mut self) {
        // Nothing on the border means nothing to walk: a session that named
        // neither a profile nor a model has no level for this to describe.
        if self.header.model.is_empty() {
            return;
        }
        let next = match self.header.thinking.trim() {
            "low" => model_panel::Thinking::Medium,
            "medium" => model_panel::Thinking::High,
            "high" => model_panel::Thinking::Off,
            _ => model_panel::Thinking::Low,
        };
        // The profile's id, not the model's name: the level lives in that
        // profile's table, and an id the config does not hold is a request the
        // binary can only refuse. A run that named no profile sends an empty id,
        // which asks for the level to change on the session that is running —
        // there is no table to write, but the next request can still think less.
        self.ask(UiRequest::SetThinking {
            id: self.header.profile.clone(),
            thinking: next,
        });
    }

    /// Put the composer's text in the queue instead of the turn, and say whether
    /// there was any.
    ///
    /// This is the whole of the change from steering: while a turn runs, what the
    /// reader types is theirs to spend, in the order they typed it. The line
    /// leaves the box the moment it is queued, so the same cells are free for the
    /// next thing they want to say.
    fn queue_input(&mut self) -> bool {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return false;
        }
        self.input.clear();
        self.queue.push(text);
        true
    }

    /// Which cell of the queue strip the pointer is on, if any: the strip tints
    /// one slot at a time, and it needs the slot rather than a cell.
    pub(crate) fn queue_hovered(&self) -> Option<queue::Slot> {
        match self.hovered {
            Some(Hover::QueueSteer) => Some(queue::Slot::Steer),
            Some(Hover::QueueDrop) => Some(queue::Slot::Drop),
            Some(Hover::QueueRow(at)) => Some(queue::Slot::Row(at as usize)),
            _ => None,
        }
    }

    /// What `Ctrl+C` spends before it cancels anything: the last line the
    /// reader queued.
    ///
    /// Returns whether there was one. A message waiting its turn has been sent
    /// nowhere, so it is the only thing here that can be taken back whole — the
    /// running turn is what is left to stop once the queue is empty.
    pub(crate) fn drop_queued(&mut self) -> bool {
        self.queue.pop_last().is_some()
    }

    /// Enter, on whatever the composer holds.
    ///
    /// Three answers, in the order the reader means them: a command opens a view
    /// or turns the gate; a line typed while a turn runs waits its turn in the
    /// queue rather than being injected into a turn whose end the reader cannot
    /// see; an empty box spends the head of that queue. Nothing here sends
    /// anything — the caller owns the channel — so this is where the bargain can
    /// be read and tested.
    pub(crate) fn submit_composer(&mut self) -> Submission {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            // An empty box is the reader reaching for the queue: its head goes
            // on, and a turn that is not running starts its clock here.
            return match self.queue.take_first() {
                Some(next) => {
                    if !self.busy {
                        self.begin_turn();
                    }
                    Submission::Line(next)
                }
                None => Submission::Nothing,
            };
        }
        if self.composer_command(&text) {
            return Submission::Handled;
        }
        if self.busy {
            self.queue_input();
            return Submission::Handled;
        }
        match self.submit() {
            Some(line) => Submission::Line(line),
            None => Submission::Nothing,
        }
    }

    /// Whether the panel took this key. It is modal while it is up — the page
    /// behind it is a reading, not something to type into — and the keys it
    /// answers are the ones it says it does: `Esc`, and `q` for the reader who
    /// learned the splash's habit.
    pub(crate) fn panel_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        if self.models.is_some() {
            self.models_key(code, ctrl);
            return true;
        }
        if self.skills.is_some() {
            self.skills_key(code);
            return true;
        }
        if self.mcp.is_some() {
            self.mcp_key(code);
            return true;
        }
        if self.context.is_none() {
            return false;
        }
        if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
            self.close_context();
        }
        true
    }

    /// Re-derive the popup from the composer's text.
    ///
    /// A line that opens with `/` is a command being typed, so the popup opens
    /// and filters; anything else closes it. Called after every edit, so the
    /// marker and the popup cannot disagree with the text.
    pub(crate) fn refresh_palette(&mut self) {
        if palette::Palette::query_of(&self.input).is_none() {
            self.palette = None;
            return;
        }
        if self.palette.is_none() {
            let mut open = palette::Palette::new(self.commands.clone());
            open.set_height(PALETTE_ROWS);
            self.palette = Some(open);
        }
        let stay = self
            .palette
            .as_mut()
            .is_some_and(|open| open.sync(&self.input));
        if !stay {
            self.palette = None;
        }
    }

    /// Move the highlight, clamped at both ends of the filtered list.
    pub(crate) fn palette_step(&mut self, forward: bool) {
        if let Some(open) = self.palette.as_mut() {
            open.set_height(PALETTE_ROWS);
            if forward {
                open.select_next();
            } else {
                open.select_previous();
            }
        }
    }

    /// `Tab`: type the highlighted entry into the composer and close the popup.
    pub(crate) fn palette_complete(&mut self) {
        if let Some(done) = self.palette.as_ref().and_then(palette::Palette::completion) {
            self.input = done;
            self.palette = None;
        }
    }

    /// `Enter` with the popup open: type the entry, then answer whether it can
    /// run as it stands.
    ///
    /// A built-in runs when it takes no arguments — Enter on `/help` should
    /// answer — or when the reader has already typed it in full, which is how
    /// `/model` asks for the current model without a second keypress. A
    /// half-typed command, and every skill, is a name to build on: it lands in
    /// the composer for the reader to finish.
    pub(crate) fn palette_enter(&mut self) -> bool {
        let Some(item) = self.palette.as_ref().and_then(|open| open.selected_item()) else {
            // Nothing matched, so there is no popup on screen and no entry to
            // type: Enter is the composer's again, and the line goes out as
            // written. Swallowing it left the reader pressing a key at a popup
            // they could not see.
            self.palette = None;
            return true;
        };
        let typed = palette::Palette::query_of(&self.input).unwrap_or("");
        let exact = typed.trim_end() == item.name;
        let runnable = item.source == palette::Source::Builtin && (item.args.is_empty() || exact);
        self.palette_complete();
        self.input = self.input.trim_end().to_string();
        runnable
    }
}
