use super::*;

impl App {
    /// The language this frame speaks.
    ///
    /// It rides on [`Options`] rather than on a field of its own: the binary is
    /// the one that read the config file, and a second copy here would be a second
    /// thing to keep in step — including when `/lang` changes it mid-session.
    pub(crate) fn lang(&self) -> Lang {
        self.options.language
    }

    /// Handle a language the binary reported: every frame after this one is drawn
    /// in it, including the rows that were already on screen.
    ///
    /// The built-in command summaries are the one thing that would otherwise be
    /// frozen in the language the run started in: they are handed in at start-up,
    /// so they are rebuilt from the registry `/help` reads.
    pub(crate) fn set_lang(&mut self, lang: Lang) {
        self.options.language = lang;
        for item in &mut self.commands {
            if item.source == palette::Source::Builtin {
                if let Some(command) = commands::COMMANDS
                    .iter()
                    .find(|command| command.name == item.name)
                {
                    item.summary = command.summary.of(lang).to_string();
                }
            }
        }
    }

    /// Take the posture the agent reported, which is the only thing that may move
    /// the word on the composer's border.
    ///
    /// The label is drawn from this field and from nothing else, so no keystroke of
    /// this surface's own writes it: `Shift+Tab`, a press on the label and `/plan`
    /// all ask the binary and then wait, and a turn that keeps the posture it
    /// started with answers with that posture rather than the one that was asked
    /// for. A keyboard that renamed the title first would claim a gate the next
    /// tool call was not decided under.
    pub(crate) fn mode_changed(&mut self, mode: &str) {
        self.header.mode = mode.to_string();
    }

    /// Handle the profile the binary reported as running, and the level that
    /// profile thinks at.
    ///
    /// Both halves are read from the header: the id is what a press on the
    /// bracket beside the model's name asks the binary to write, and the level
    /// is what the bracket says. A session moved to another profile by `/model`
    /// used to keep the id it started with, so every press afterwards wrote the
    /// level into a row the session had already left — a change that succeeded
    /// and reached nothing.
    pub(crate) fn running_profile(&mut self, id: &str, thinking: &str) {
        self.header.profile = id.to_string();
        self.header.thinking = thinking.to_string();
    }

    /// One notch of the wheel over the `/` popup: the same step `Up` and `Down`
    /// take, from the same place, so the highlight a wheel leaves is the entry
    /// `Tab` would type.
    ///
    /// The list moves rather than its window: the highlight is what the reader
    /// is choosing, and a window scrolled away from it would show rows nobody
    /// picked. Both ends stop where the keys stop, so a wheel held down does not
    /// walk off the list.
    pub(crate) fn palette_wheel(&mut self, up: bool) {
        self.palette_step(!up);
    }

    /// `Enter` on the composer, once the popup has had its say: the word that
    /// ends the surface, the view a command opens, the line a prompt becomes.
    ///
    /// One door for the key and for a press on a row of the `/` popup, because a
    /// command run from a row and the same command typed must not take two routes
    /// out of the surface. Leaving is a flag rather than a return, because a press
    /// is answered where the loop is not in reach.
    pub(crate) fn press_enter(&mut self) -> Submission {
        if matches!(self.input.trim(), "/quit" | "/exit") {
            self.leave_requested = true;
            return Submission::Handled;
        }
        // `/settings` opens the dock the surface owns rather than a line the binary
        // answers, so it is intercepted here beside `/quit`: both are words that end
        // in something this side of the channel does, and a line that reached the
        // binary would only be handed back. A bare `/settings` and nothing else: with
        // an argument behind it the reader is typing, and the composer keeps it.
        if self.input.trim() == "/settings" {
            self.input.clear();
            self.refresh_palette();
            self.open_settings();
            return Submission::Handled;
        }
        self.submit_composer()
    }

    /// Every line of the transcript at `width`, with a blank line before a
    /// new user turn and before a reply so the blocks stay legible.
    pub(crate) fn transcript(&self, width: usize, pulse: char) -> transcript::Rendered {
        let durations = self.durations();
        transcript::transcript_lines(
            &self.entries,
            width,
            &self.folded,
            &self.folded_items,
            self.live(pulse),
            &durations,
            self.lang(),
        )
    }

    /// Recorded durations, plus the one still running, which grows until the
    /// turn ends and then stays put.
    pub(crate) fn durations(&self) -> std::collections::BTreeMap<usize, std::time::Duration> {
        let mut durations = self.durations.clone();
        if let (Some(since), Some(start)) = (self.busy_since, self.turn_start()) {
            durations.insert(start, since.elapsed());
        }
        durations
    }

    /// The entry that opens the turn in progress: the first one after the last
    /// prompt, which is also the key its group summary folds on.
    pub(crate) fn turn_start(&self) -> Option<usize> {
        self.entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User { .. }))
            .map(|index| index + 1)
    }

    /// The turn still being written: which entries belong to it, which one is
    /// arriving, and the pulse glyph due this frame. Nothing while idle.
    fn live(&self, pulse: char) -> Option<transcript::Live> {
        if !self.busy {
            return None;
        }
        let turn_from = self
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User { .. }))
            .map(|index| index + 1)
            .unwrap_or(0);
        let entry = match self.entries.last() {
            Some(Entry::Thought(_)) => self.entries.len().checked_sub(1),
            Some(Entry::Tool { result: None, .. }) => self.entries.len().checked_sub(1),
            _ => None,
        };
        Some(transcript::Live {
            turn_from,
            entry,
            glyph: pulse,
        })
    }

    pub(crate) fn max_top(&self) -> usize {
        self.total.saturating_sub(self.viewport)
    }

    /// Scroll by `delta` lines; positive is older. Leaves follow mode, and
    /// returns to it when the tail comes back into view.
    pub(crate) fn scroll_by(&mut self, delta: i32) {
        if self.follow {
            self.top = self.max_top();
            self.follow = false;
        }
        let max = self.max_top() as i32;
        self.top = (self.top as i32 - delta).clamp(0, max) as usize;
        if self.top >= self.max_top() {
            self.follow = true;
        }
    }

    pub(crate) fn scroll_to_top(&mut self) {
        self.follow = false;
        self.top = 0;
    }

    pub(crate) fn scroll_to_end(&mut self) {
        self.follow = true;
        self.top = self.max_top();
    }

    /// How long the running turn has been going, for the loading line.
    pub(crate) fn busy_elapsed(&self) -> Option<Duration> {
        self.busy_since.map(|started| started.elapsed())
    }

    /// Put a stored conversation back on the page.
    ///
    /// A session that is switched to is one the reader asked to be in, and an
    /// empty page would be a lie about a conversation that exists: the prompt,
    /// the answer and the steps are drawn the way they were drawn when they
    /// were live. A step and the answer to it arrive as two lines and become
    /// one tool block, because that is what they were.
    pub(crate) fn replay(&mut self, lines: Vec<sessions::PreviewLine>) {
        use sessions::Kind;
        self.entries.clear();
        self.durations.clear();
        self.folded.clear();
        self.folded_items.clear();
        self.open_block = None;
        let mut at = 0;
        while at < lines.len() {
            let line = &lines[at];
            at += 1;
            match line.kind {
                Kind::User => self.entries.push(Entry::user(line.text.clone())),
                // A message that landed inside a running turn comes back as a
                // steer, so a reopened session shows the same `↳` the live
                // page did.
                Kind::Steer => self.entries.push(Entry::steer(line.text.clone())),
                Kind::Agent => self.entries.push(Entry::Assistant(line.text.clone())),
                Kind::Note => self.entries.push(Entry::Note(line.text.clone())),
                Kind::Tool => {
                    // The line after a step is its answer, when it has one.
                    let answer = lines
                        .get(at)
                        .filter(|next| next.kind == Kind::ToolResult)
                        .map(|next| {
                            at += 1;
                            next.text.clone()
                        });
                    self.entries.push(Entry::Tool {
                        name: line.text.clone(),
                        detail: String::new(),
                        result: Some(transcript::ToolResult {
                            // The store keeps what a tool answered, not whether
                            // it failed: a replay shows the output plainly
                            // rather than inventing a verdict.
                            ok: true,
                            text: answer.unwrap_or_default(),
                        }),
                    });
                }
                Kind::ToolResult => self.entries.push(Entry::Tool {
                    name: String::new(),
                    detail: String::new(),
                    result: Some(transcript::ToolResult {
                        ok: true,
                        text: line.text.clone(),
                    }),
                }),
            }
        }
        self.top = 0;
        self.scroll_to_end();
    }

    /// Start the clock of a turn the queue is opening.
    ///
    /// The fields `submit` sets for a typed prompt, kept apart so a message that
    /// leaves the queue opens its turn the same way a typed one does — the line
    /// has to say how long this turn has been going, not the one before it. The
    /// turn's own spend starts at nothing here for the same reason: the session's
    /// totals are a running sum, and the turn's are not.
    pub(crate) fn begin_turn(&mut self) {
        self.busy = true;
        self.busy_since = Some(Instant::now());
        self.status = "working".into();
        self.turn_in = 0;
        self.turn_out = 0;
        self.turn_reported = false;
    }

    /// Close a finished turn with the one line that says what it cost.
    ///
    /// Everything here is a reading of what the surface already holds: the usage
    /// events it summed for the turn, the session totals beside them, the tool
    /// calls of the turn in its own transcript, and the clock it opened with. No
    /// new event carries any of it, and nothing is asked of the binary — a surface
    /// that had to be told would be a second place for the same arithmetic.
    ///
    /// Two things must both hold before a row is spent: the reader has to want the
    /// line (see [`Options::turn_line`]), and the provider has to have reported
    /// something. A turn that said nothing gets no row — a line of zeros would
    /// claim the run was free, which is not what silence means.
    pub(crate) fn close_turn(&mut self) {
        let cost = spend::Spend {
            reported: self.turn_reported,
            turn_in: self.turn_in,
            turn_out: self.turn_out,
            session_in: self.tokens_in,
            session_out: self.tokens_out,
            tools: self.turn_tools(),
            elapsed: self.busy_elapsed().unwrap_or_default(),
        };
        if !self.options.turn_line || cost.text(self.lang()).is_none() {
            return;
        }
        self.push_entry(Entry::Spend(cost));
    }

    /// The tool calls of the turn in progress: counted where the page counts them
    /// for the summary it folds the turn to, so the two rows of a turn cannot
    /// report two different numbers of calls.
    fn turn_tools(&self) -> usize {
        let from = self.turn_start().unwrap_or(0);
        self.entries[from..]
            .iter()
            .filter(|entry| matches!(entry, Entry::Tool { .. }))
            .count()
    }

    /// Fold every group: the page becomes one line per thing the agent did.
    ///
    /// A block is keyed by the entry that opens it, and a turn has two of them
    /// (its reasoning and its tool list), so every action entry is a key.
    pub(crate) fn fold_all_groups(&mut self) {
        for (index, entry) in self.entries.iter().enumerate() {
            if matches!(entry, Entry::Thought(_) | Entry::Tool { .. }) {
                self.folded.insert(index);
                self.folded_items.insert(index);
            }
        }
    }

    /// Fold every group and every item, or open all of it when anything is
    /// closed.
    pub(crate) fn toggle_all_groups(&mut self) {
        if self.folded.is_empty() && self.folded_items.is_empty() {
            self.fold_all_groups();
            self.folded_items = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| matches!(entry, Entry::Thought(_) | Entry::Tool { .. }))
                .map(|(index, _)| index)
                .collect();
        } else {
            self.folded.clear();
            self.folded_items.clear();
        }
    }

    /// Open the plan's checklist, or fold it away: what `Ctrl+T` and a press on
    /// the `≡ x/y` bar both ask for. Nothing happens without a list, because the
    /// bar is not drawn and there is nothing the key could have meant.
    pub(crate) fn toggle_todos(&mut self) {
        self.plan.toggle();
    }

    pub(crate) fn push_entry(&mut self, entry: Entry) {
        self.open_block = None;
        let index = self.entries.len();
        let folds = matches!(entry, Entry::Thought(_) | Entry::Tool { .. });
        self.entries.push(entry);
        // A turn arrives folded, and so does the group holding it: what it did
        // is one line until the reader asks for more. The first index of a run
        // is the key its summary writes, so both sets carry it.
        if folds {
            self.folded.insert(index);
            self.folded_items.insert(index);
        }
    }

    /// Append streamed text to the entry of that kind when it is still open,
    /// opening one only at the start of a run. A delta is a fragment of a
    /// message, not a new message.
    pub(crate) fn push_streamed(&mut self, kind: OpenBlock, text: &str) {
        if self.open_block == Some(kind)
            && self
                .entries
                .last_mut()
                .is_some_and(|entry| entry.append(text))
        {
            return;
        }
        let entry = match kind {
            OpenBlock::Assistant => Entry::Assistant(text.to_string()),
            OpenBlock::Thought => Entry::Thought(text.to_string()),
        };
        let index = self.entries.len();
        self.open_block = Some(kind);
        self.entries.push(entry);
        if kind == OpenBlock::Thought {
            self.folded.insert(index);
            self.folded_items.insert(index);
        }
    }

    /// Attach a result to the tool call it answers, if one is still open.
    pub(crate) fn finish_tool(&mut self, name: &str, text: String, ok: bool) {
        self.open_block = None;
        for entry in self.entries.iter_mut().rev() {
            if let Entry::Tool {
                name: call, result, ..
            } = entry
            {
                if result.is_none() && call == name {
                    *result = Some(ToolResult { ok, text });
                    return;
                }
            }
        }
        // No matching call: keep the output rather than drop it on the floor.
        self.entries.push(Entry::Note(text));
    }

    pub(crate) fn shark(&self) -> SharkState {
        if self.shark_error_until.is_some_and(|t| Instant::now() < t) {
            SharkState::Error
        } else if self.approval.is_some() {
            SharkState::Thinking
        } else if self.busy {
            SharkState::Working
        } else {
            SharkState::Idle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_blocks::{app, drawn};

    /// Called for the frame the surface would paint, so the assertion reads the
    /// word on the composer's border rather than the field behind it.
    fn label(a: &mut App) -> String {
        drawn(a, 96, 24).join("\n")
    }

    /// A surface that has just started: a model named on the border, and the
    /// posture the binary reported.
    fn started(mode: &str) -> App {
        let mut a = app();
        a.header.model = "agnes-3.0-flash".into();
        a.header.mode = mode.to_string();
        a
    }

    /// The mode word on the composer's border is the agent's, not this surface's:
    /// a keystroke asks the binary and leaves the label alone, and the event the
    /// agent answers with is what moves it. A session that never hears keeps the
    /// word it started with.
    #[test]
    fn the_label_follows_the_event_and_only_the_event() {
        let mut a = started("ask");
        assert!(
            label(&mut a).contains("ask"),
            "the word it started with: {}",
            label(&mut a)
        );
        // `Shift+Tab` and a press on the label both arrive here: a request, and
        // nothing else. A title that renamed itself first would claim a gate the
        // next tool call was not decided under.
        a.turn_mode();
        let after_key = label(&mut a);
        assert!(
            after_key.contains("ask") && !after_key.contains("plan"),
            "a key names no posture of its own: {after_key}"
        );
        // The event is what moves it, and it moves it to the word it carries.
        a.mode_changed("plan");
        let after_event = label(&mut a);
        assert!(
            after_event.contains("plan"),
            "the label follows the event: {after_event}"
        );
        // A session that never receives one is drawn in the word it was handed.
        let mut quiet = started("full-access");
        let untouched = label(&mut quiet);
        assert!(
            untouched.contains("full-access"),
            "no event, no change: {untouched}"
        );
    }
}
