use super::*;

impl App {
    /// Take the plan the agent offered, and open the panel that answers it.
    ///
    /// The offer replaces whatever panel was open in the same slot, because one
    /// slot holds one thing asking for it, and a plan is the thing that has to be
    /// answered before anything else on this surface can be.
    pub(crate) fn open_plan(&mut self, plan: String, steps: Vec<TodoItem>) {
        self.plan_offer = Some(plan_panel::Panel::new(plan, steps, self.lang()));
        self.plan_hits.clear();
        self.hovered = None;
    }

    /// Close the plan panel and forget the cells it answered on: the decision is
    /// made, and a target left behind would point at a frame that is gone.
    fn close_plan(&mut self) {
        self.plan_offer = None;
        self.plan_hits.clear();
        self.hovered = None;
    }

    /// One key for the plan panel.
    ///
    /// The panel turns a key into the one thing it wants done — run the plan,
    /// open the composer for the reader's words, or drop it — and this carries it
    /// out as a decision for the binary, which owns the gate the run goes back to.
    pub(crate) fn plan_key(&mut self, code: KeyCode, ctrl: bool) {
        let Some(action) = self
            .plan_offer
            .as_mut()
            .and_then(|panel| panel.key(code, ctrl))
        else {
            return;
        };
        self.plan_action(action);
    }

    /// A click inside the panel: a press on one of the three answer areas is that
    /// answer, and a press anywhere else in it — its title, the plan's words, a
    /// row of its keys — is nothing at all.
    pub(crate) fn plan_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .plan_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.plan_offer.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.plan_action(action);
            }
        }
    }

    /// The one thing the panel asked for, carried out.
    ///
    /// A key and a press are two ways to say the same thing, so they leave by one
    /// door. `Run` and `Revise` start a turn, which is why the surface's own clock
    /// starts here: the next thing the frame says about this run is a spinner, and
    /// `TurnDone` is what stops it. `Cancel` starts nothing, so nothing is begun.
    fn plan_action(&mut self, action: plan_panel::Action) {
        let decision = match action {
            plan_panel::Action::Run => Decision::Run,
            plan_panel::Action::Revise { feedback } => Decision::Revise { feedback },
            plan_panel::Action::Cancel => Decision::Cancel,
        };
        self.close_plan();
        if !matches!(decision, Decision::Cancel) {
            self.begin_turn();
        }
        if let Some(answers) = &self.answers {
            let _ = answers.send(decision);
        }
    }

    /// Open the Sessions page over the conversation.
    ///
    /// Nothing about the turn in progress is touched: the page is another view
    /// of the same app, so every event that arrives while it is up still lands
    /// in the transcript underneath, and coming back shows all of it.
    pub(crate) fn open_page(&mut self) {
        // The page speaks the run's language from its first frame: a page that
        // opened in the default and waited for `/lang` would be the one surface a
        // session in Vietnamese opened in English.
        self.page =
            Some(sessions::Page::new(Vec::new(), &self.header.session).with_lang(self.lang()));
        self.preview_asked = None;
        self.hovered = None;
        self.ask(UiRequest::List);
    }

    /// Ask the binary where the window went, which opens the `/context` panel
    /// when the answer lands.
    ///
    /// The surface holds no agent, so it cannot count a window itself; asking
    /// keeps one number in one place, and a panel that never opened is better
    /// than a panel of guesses.
    pub(crate) fn open_context(&mut self) {
        self.ask(UiRequest::Context);
    }

    /// Open the "Select Model" dock over the composer.
    ///
    /// The panel starts empty and asks for the list: the models live in the
    /// config file, and this surface reads no file. An empty panel that fills
    /// in when the answer lands is better than a panel of guesses — the same
    /// bargain `/context` makes.
    pub(crate) fn open_models(&mut self) {
        self.models = Some(model_panel::Panel::new(Vec::new(), "", self.lang()));
        self.model_rows.clear();
        self.model_hits.clear();
        self.hovered = None;
        self.ask(UiRequest::Models);
    }

    /// Close the dock. The composer behind it never moved, so there is nothing
    /// to restore — and a click target left behind would point at a frame that
    /// is no longer on the screen.
    fn close_models(&mut self) {
        self.models = None;
        self.model_rows.clear();
        self.model_hits.clear();
        self.hovered = None;
    }

    /// Take the list the binary answered with.
    ///
    /// The panel keeps the chosen row by name and clears the note it was
    /// showing, because both described the list this answer just replaced.
    pub(crate) fn take_models(&mut self, models: Vec<model_panel::Model>, current: &str) {
        if let Some(panel) = self.models.as_mut() {
            panel.set_models(models.clone(), current);
        }
        if let Some(model) = models.iter().find(|model| model.id == current) {
            self.header.thinking = model.thinking.label().to_string();
        }
    }

    /// Take the ids the endpoint listed. They land in the dock's form, where the
    /// reader asked for them; a dock that has already closed has no list to fill,
    /// and the one line about why there is none is worth keeping — it goes to the
    /// transcript, which is the only place left.
    pub(crate) fn take_fetched(&mut self, ids: Vec<(String, Option<u32>)>, note: Option<String>) {
        match self.models.as_mut() {
            Some(panel) => panel.set_fetched(ids, note),
            None => {
                if let Some(note) = note {
                    self.push_entry(Entry::Note(note));
                }
            }
        }
    }

    /// Close the panel. The conversation behind it never moved, so there is
    /// nothing to restore.
    pub(crate) fn close_context(&mut self) {
        self.context = None;
        self.context_hits.clear();
        self.hovered = None;
    }

    /// One key for the "Select Model" dock.
    ///
    /// The panel turns a key into the one thing it wants done and the surface
    /// carries it out as a question for the binary, which owns the config file
    /// and the running provider. Nothing here writes anything: the answer comes
    /// back as a list and a note.
    ///
    /// The one key that never reaches the panel is `Ctrl+F`: the fetch is a
    /// command, not a letter, and the letter has to stay typeable in the form's
    /// cells — model ids are words, and `flash` is one of them.
    pub(crate) fn models_key(&mut self, code: KeyCode, ctrl: bool) {
        let fetch = ctrl && matches!(code, KeyCode::Char('f') | KeyCode::Char('F'));
        let action = if fetch {
            self.models.as_mut().and_then(|panel| panel.fetch())
        } else {
            self.models.as_mut().and_then(|panel| panel.key(code))
        };
        if let Some(action) = action {
            self.model_action(action);
        }
    }

    /// The dock's own clock, once per frame of the loop.
    ///
    /// The form asks its endpoint for the ids it lists without being told to, and
    /// this is where that happens: the panel holds the deadline and this hands it
    /// the time, so the wait is the loop's tick rather than a sleep on the thread
    /// that reads keys. A dock that is not open, and a form that names no endpoint
    /// — or one it has already asked — answer nothing and cost nothing.
    pub(crate) fn models_tick(&mut self, now: Instant) {
        let action = self.models.as_mut().and_then(|panel| panel.tick(now));
        if let Some(action) = action {
            self.model_action(action);
        }
    }

    /// The one thing the panel asked for, carried out.
    ///
    /// A key and a press are two ways to say the same thing, so they leave by one
    /// door: the panel says what it wants done, and this turns it into a question
    /// for the binary that owns the config file and the running provider.
    fn model_action(&mut self, action: model_panel::Action) {
        match action {
            model_panel::Action::Apply { id, thinking, save } => {
                self.ask(UiRequest::ApplyModel { id, thinking, save });
            }
            model_panel::Action::SetContext { id, window } => {
                self.ask(UiRequest::SetContext { id, window });
            }
            model_panel::Action::SetThinking { id, thinking } => {
                self.ask(UiRequest::SetThinking { id, thinking });
            }
            model_panel::Action::Add {
                id,
                model,
                base_url,
                api_key_env,
                context,
                output,
                thinking,
            } => {
                self.ask(UiRequest::AddModel {
                    id,
                    model,
                    base_url,
                    api_key_env,
                    context,
                    output,
                    thinking,
                });
            }
            model_panel::Action::Close => self.close_models(),
            model_panel::Action::Update {
                id,
                original,
                model,
                base_url,
                api_key_env,
                context,
                output,
                thinking,
            } => {
                self.ask(UiRequest::UpdateModel {
                    id,
                    original,
                    model,
                    base_url,
                    api_key_env,
                    context,
                    output,
                    thinking,
                });
            }
            model_panel::Action::Delete { id } => self.ask(UiRequest::DeleteModel { id }),
            // The form's `f`: the request travels and nothing else. The panel has
            // already said it is waiting, and the answer arrives as a list or as
            // the line that says why there is none.
            model_panel::Action::FetchModels {
                base_url,
                api_key_env,
            } => self.ask(UiRequest::FetchModels {
                base_url,
                api_key_env,
            }),
        }
    }

    /// A click inside the dock.
    ///
    /// The foot and the form answer first: their cells are their own, so a press
    /// on a button runs the key it names and a press on a cell of the form takes
    /// the caret there. Anywhere else the click is about the list, and the panel
    /// decides which of its three things it was — choose a row, apply the chosen
    /// one, or open the form. Either way the surface only carries out what the
    /// panel says, as a question for the binary that owns the config.
    pub(crate) fn model_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .model_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.models.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.model_action(action);
            }
            return;
        }
        let rows = self.model_rows.clone();
        let clicked = self.models.as_mut().and_then(|panel| panel.click(y, &rows));
        match clicked {
            Some(model_panel::Click::Apply { id, thinking }) => {
                self.ask(UiRequest::ApplyModel {
                    id,
                    thinking,
                    save: true,
                });
            }
            Some(model_panel::Click::Add) => {
                if let Some(panel) = self.models.as_mut() {
                    panel.open_form();
                }
            }
            // A click that only moved the marker has said everything it has to
            // say; the frame on the next pass is the answer.
            Some(model_panel::Click::Select(_)) | None => {}
        }
    }

    /// Open the "Skills" dock over the composer.
    ///
    /// The panel starts empty and asks for the list: a skill is a directory on
    /// disk and the switch that decides whether it rides in the prompt lives in
    /// the config file, and this surface reads neither. An empty panel that
    /// fills in when the answer lands is better than a panel of guesses — the
    /// same bargain `/model` makes.
    pub(crate) fn open_skills(&mut self) {
        self.skills = Some(skills_panel::Panel::new(Vec::new(), self.lang()));
        self.skill_rows.clear();
        self.skills_hits.clear();
        self.skills_mark = None;
        self.skill_pending.clear();
        self.hovered = None;
        self.ask(UiRequest::Skills);
    }

    /// Close the dock, and forget the decisions it had not written down: the
    /// panel is gone, and a switch nobody committed is not a switch.
    fn close_skills(&mut self) {
        self.skills = None;
        self.skill_rows.clear();
        self.skills_hits.clear();
        self.skills_mark = None;
        self.skill_pending.clear();
        self.hovered = None;
    }

    /// Take the list the binary answered with.
    ///
    /// The panel keeps the chosen row by name and clears the note it was
    /// showing, because both described the list this answer just replaced. The
    /// switches the reader made are left alone: they are still waiting to be
    /// written down, and an answer about a toggle that has already landed says
    /// nothing about the toggle after it.
    pub(crate) fn take_skills(&mut self, skills: Vec<skills_panel::Skill>) {
        if let Some(panel) = self.skills.as_mut() {
            panel.set_skills(skills);
        }
    }

    /// The one line the binary said back about a switch.
    ///
    /// The panel's own line belongs where the reader asked for something, so the
    /// dock takes it. An answer about a dock that has already closed still
    /// reaches the transcript, which is the only place left — a write that was
    /// refused must not disappear with the frame.
    pub(crate) fn take_skills_applied(&mut self, note: Option<String>) {
        match self.skills.as_mut() {
            Some(panel) => panel.set_note(note),
            None => {
                if let Some(note) = note {
                    self.push_entry(Entry::Note(note));
                }
            }
        }
    }

    /// One key for the "Skills" dock.
    ///
    /// The panel turns a key into the one thing it wants done — flip a row,
    /// write the set down, keep it for this session, or go away — and this
    /// carries it out as a question for the binary, which owns the skill
    /// directories, the config file and the prompt.
    pub(crate) fn skills_key(&mut self, code: KeyCode) {
        let Some(action) = self.skills.as_mut().and_then(|panel| panel.key(code)) else {
            return;
        };
        self.skill_action(action);
    }

    /// One turn of the wheel over the "Skills" dock: the next row down, or the one
    /// above it.
    ///
    /// The wheel walks the list the way `j` and `k` do rather than scrolling the
    /// dock's rows on their own. The list already keeps the chosen row on screen and
    /// scrolls as little as it can to do it, so a wheel that moved the rows instead
    /// of the choice would be a second scroll with its own idea of where the reader
    /// is — and the one thing a reader wants from a wheel over a list of switches is
    /// the next one.
    pub(crate) fn skills_wheel(&mut self, up: bool) {
        let code = if up { KeyCode::Up } else { KeyCode::Down };
        self.skills_key(code);
    }

    /// The one thing the dock asked for, carried out. A key and a press are two
    /// ways to say the same thing, so they leave by one door.
    fn skill_action(&mut self, action: skills_panel::Action) {
        match action {
            // Applied to this session at once: the reader watched the count in
            // the title move, and the prompt the next turn builds is what they
            // are reading about. `Enter` is what writes it down.
            skills_panel::Action::Toggle { name } => {
                let on = self.skill_on(&name);
                self.skill_pending.insert(name.clone(), on);
                self.ask(UiRequest::SetSkill {
                    name,
                    on,
                    save: false,
                });
            }
            skills_panel::Action::Save => self.skill_commit(true),
            skills_panel::Action::SessionOnly => self.skill_commit(false),
            skills_panel::Action::Close => self.close_skills(),
        }
    }

    /// The state `name` was just flipped to.
    ///
    /// The panel carries the new answer in its own copy before it says what
    /// happened, so the surface reads it back instead of assuming the opposite of
    /// what it last sent: a `●` the reader clicked twice is where the click left
    /// it, not where the arithmetic says it should be.
    fn skill_on(&self, name: &str) -> bool {
        self.skills.as_ref().is_some_and(|panel| {
            panel
                .view()
                .rows
                .iter()
                .any(|row| row.name == name && row.enabled)
        })
    }

    /// Write the switches this panel made down, and close it: `Enter` saves them
    /// to the config file and `s` keeps them for this session only.
    ///
    /// Only the rows that changed are sent, so a save touches the names the
    /// reader moved and no others. The panel closes on the way out — the
    /// decision is made — and whatever the binary says back lands in the
    /// transcript when there is no dock left to say it in.
    fn skill_commit(&mut self, save: bool) {
        let pending: Vec<(String, bool)> = std::mem::take(&mut self.skill_pending)
            .into_iter()
            .collect();
        for (name, on) in pending {
            self.ask(UiRequest::SetSkill { name, on, save });
        }
        self.close_skills();
    }

    /// A click inside the dock.
    ///
    /// The foot answers first, because its buttons are their own cells: a press
    /// on one runs the key it names. The `●`/`○` answers next — it stands in the
    /// same column on every row, and a press there flips that row at once. Any
    /// other cell of a row only chooses it, and a second click on the row it
    /// chose flips it, which is the pair the model dock makes.
    pub(crate) fn skills_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .skills_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.skills.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.skill_action(action);
            }
            return;
        }
        let rows = self.skill_rows.clone();
        let landed = rows.iter().find(|(row, _)| *row == y).map(|(_, hit)| *hit);
        if let (Some(mark), Some(skills_panel::Hit::Row(row))) = (self.skills_mark, landed) {
            // The mark is three cells — `[x]`, `[ ]` — and every one of them is the
            // button: a press on the letters of a button is a press on the button.
            if x >= mark && x < mark.saturating_add(skills_panel::MARK_WIDTH) {
                let action = self
                    .skills
                    .as_mut()
                    .and_then(|panel| panel.press(skills_panel::Act::Toggle { row }));
                if let Some(action) = action {
                    self.skill_action(action);
                }
                return;
            }
        }
        let clicked = self.skills.as_mut().and_then(|panel| panel.click(y, &rows));
        if let Some(action) = clicked {
            self.skill_action(action);
        }
    }

    /// Open the "MCP" dock over the composer.
    ///
    /// The panel starts empty and asks for the table: the servers live in the
    /// config file, and the state each one is in lives with the process that
    /// started it — this surface reads neither. An empty panel that fills in when
    /// the answer lands is better than a panel of guesses, the same bargain
    /// `/skills` makes.
    pub(crate) fn open_mcp(&mut self) {
        self.mcp = Some(mcp_panel::Panel::new(Vec::new(), self.lang()));
        self.mcp_rows.clear();
        self.mcp_hits.clear();
        self.mcp_mark = None;
        self.hovered = None;
        self.ask(UiRequest::Mcp);
    }

    /// Close the dock. A switch the reader made is already the session's, so there
    /// is nothing here to write down or take back.
    fn close_mcp(&mut self) {
        self.mcp = None;
        self.mcp_rows.clear();
        self.mcp_hits.clear();
        self.mcp_mark = None;
        self.hovered = None;
    }

    /// Take the table the binary answered with.
    ///
    /// The panel keeps the chosen row by id and clears the note it was showing,
    /// because both described the state this answer just replaced.
    pub(crate) fn take_mcp(&mut self, servers: Vec<mcp_panel::Server>) {
        if let Some(panel) = self.mcp.as_mut() {
            panel.set_servers(servers);
        }
    }

    /// The one line the binary said back about a server.
    ///
    /// An answer about a dock that has already closed still reaches the transcript,
    /// which is the only place left — a connection that failed, or a write that was
    /// refused, must not disappear with the frame.
    pub(crate) fn take_mcp_applied(&mut self, note: Option<String>) {
        match self.mcp.as_mut() {
            Some(panel) => panel.set_note(note),
            None => {
                if let Some(note) = note {
                    self.push_entry(Entry::Note(note));
                }
            }
        }
    }

    /// One key for the "MCP" dock.
    ///
    /// The panel turns a key into the one thing it wants done — flip a row, list a
    /// server's tools again, write the switches down, or go away — and this carries
    /// it out as a question for the binary, which owns the config file, the servers
    /// and the tool surface the agent is offered.
    pub(crate) fn mcp_key(&mut self, code: KeyCode) {
        let Some(action) = self.mcp.as_mut().and_then(|panel| panel.key(code)) else {
            return;
        };
        self.mcp_action(action);
    }

    /// One turn of the wheel over the "MCP" dock: the next row down, or the one
    /// above it — the same trip `j` and `k` make, for the same reason the skills
    /// dock's wheel walks its list rather than scrolling rows on its own.
    pub(crate) fn mcp_wheel(&mut self, up: bool) {
        let code = if up { KeyCode::Up } else { KeyCode::Down };
        self.mcp_key(code);
    }

    /// The one thing the dock asked for, carried out. A key and a press are two ways
    /// to say the same thing, so they leave by one door.
    fn mcp_action(&mut self, action: mcp_panel::Action) {
        match action {
            // Applied to this session at once: the reader watched the mark and the
            // title move, and the tool surface the next turn advertises is what they
            // are reading about. `Enter` is what writes it down.
            mcp_panel::Action::Toggle { id } => {
                let on = self.mcp_on(&id);
                self.ask(UiRequest::SetMcp { id, on });
            }
            mcp_panel::Action::Reload { id } => self.ask(UiRequest::ReloadMcp { id }),
            mcp_panel::Action::Save => {
                // The whole table, not the rows that moved: a switch applied by an
                // earlier `Space` and never written is exactly the row the write has
                // to pick up, and the panel is the only place that knows it.
                let switches = self
                    .mcp
                    .as_ref()
                    .map(|panel| {
                        panel
                            .view()
                            .rows
                            .into_iter()
                            .map(|row| (row.id, row.state.is_on()))
                            .collect::<Vec<(String, bool)>>()
                    })
                    .unwrap_or_default();
                self.ask(UiRequest::SaveMcp { switches });
            }
            mcp_panel::Action::Close => self.close_mcp(),
        }
    }

    /// The state `id` was just flipped to.
    ///
    /// The panel carries the new answer in its own copy before it says what happened,
    /// so the surface reads it back instead of assuming the opposite of what it last
    /// sent: a mark the reader clicked twice is where the click left it.
    fn mcp_on(&self, id: &str) -> bool {
        self.mcp.as_ref().is_some_and(|panel| {
            panel
                .view()
                .rows
                .iter()
                .any(|row| row.id == id && row.state.is_on())
        })
    }

    /// A click inside the dock.
    ///
    /// The foot answers first, because its buttons are their own cells: a press on
    /// one runs the key it names. The `[x]`/`[ ]` answers next — it stands in the same
    /// column on every row, and a press there flips that row at once. Any other cell
    /// of a row only chooses it, and a second click on the row it chose flips it,
    /// which is the pair the other two docks make.
    pub(crate) fn mcp_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .mcp_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.mcp.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.mcp_action(action);
            }
            return;
        }
        let rows = self.mcp_rows.clone();
        let landed = rows.iter().find(|(row, _)| *row == y).map(|(_, hit)| *hit);
        if let (Some(mark), Some(mcp_panel::Hit::Row(row))) = (self.mcp_mark, landed) {
            // The mark is three cells — `[x]`, `[ ]` — and every one of them is the
            // button: a press on the letters of a button is a press on the button.
            if x >= mark && x < mark.saturating_add(mcp_panel::MARK_WIDTH) {
                let action = self
                    .mcp
                    .as_mut()
                    .and_then(|panel| panel.press(mcp_panel::Act::Toggle { row }));
                if let Some(action) = action {
                    self.mcp_action(action);
                }
                return;
            }
        }
        let clicked = self.mcp.as_mut().and_then(|panel| panel.click(y, &rows));
        if let Some(action) = clicked {
            self.mcp_action(action);
        }
    }

    /// Open the "Settings" dock over the composer.
    ///
    /// The panel starts from the defaults and asks for the four values: whether a
    /// commit carries a trailer, whether a run looks for a newer release and what
    /// posture the gate is in are all the config file's and the binary's, and this
    /// surface reads neither. A panel that fills in when the answer lands is better
    /// than a panel of guesses — the same bargain `/mcp` makes — and the rows it
    /// draws meanwhile are the documented defaults rather than yesterday's frame.
    pub(crate) fn open_settings(&mut self) {
        self.settings = Some(settings_panel::Panel::new(
            settings_panel::Settings::default(),
            self.lang(),
        ));
        self.settings_rows.clear();
        self.settings_hits.clear();
        self.hovered = None;
        self.ask(UiRequest::Settings);
    }

    /// Close the dock. Every change it made is already the session's and already
    /// written down, so there is nothing here to commit or take back.
    fn close_settings(&mut self) {
        self.settings = None;
        self.settings_rows.clear();
        self.settings_hits.clear();
        self.hovered = None;
    }

    /// Take the four values the binary answered with.
    ///
    /// The panel keeps the chosen row and clears the note it was showing, because
    /// both described the state this answer just replaced. Every change ends here,
    /// so a row can only ever show a value the file really holds.
    pub(crate) fn take_settings(&mut self, values: settings_panel::Settings) {
        // The turn line is read from the page's own options rather than from the
        // dock, because the dock may be closed when a turn ends: the value the
        // file answered with is what the next finished turn is closed by, so it is
        // kept where that frame will look for it.
        self.options.turn_line = values.turn_line;
        if let Some(panel) = self.settings.as_mut() {
            panel.set_settings(values);
        }
    }

    /// The one line the binary said back about a change that did not land.
    ///
    /// A dock that has already closed has nowhere to put it, and the transcript is
    /// the only place left: a write that was refused must not disappear with the
    /// frame.
    pub(crate) fn take_settings_applied(&mut self, note: Option<String>) {
        match self.settings.as_mut() {
            Some(panel) => panel.set_note(note),
            None => {
                if let Some(note) = note {
                    self.push_entry(Entry::Note(note));
                }
            }
        }
    }

    /// One key for the "Settings" dock.
    ///
    /// The panel turns a key into the one thing it wants done — move, change the
    /// chosen value, or go away — and this carries it out as a question for the
    /// binary, which owns the config file and the gate.
    pub(crate) fn settings_key(&mut self, code: KeyCode) {
        let Some(action) = self.settings.as_mut().and_then(|panel| panel.key(code)) else {
            return;
        };
        self.settings_action(action);
    }

    /// One turn of the wheel over the dock: the next row down, or the one above it.
    ///
    /// The wheel walks the list the way `j` and `k` do rather than scrolling the
    /// dock's rows on their own, for the reason the other docks' wheels do: the list
    /// already keeps the chosen row on screen, so a wheel that moved the rows instead
    /// of the choice would be a second scroll with its own idea of where the reader
    /// is.
    pub(crate) fn settings_wheel(&mut self, up: bool) {
        let code = if up { KeyCode::Up } else { KeyCode::Down };
        self.settings_key(code);
    }

    /// The one thing the dock asked for, carried out. A key and a press are two ways
    /// to say the same thing, so they leave by one door.
    fn settings_action(&mut self, action: settings_panel::Action) {
        match action {
            // Every row is written down as it moves, which is what makes the value on
            // the row the file's own a frame later rather than at the end of the run.
            settings_panel::Action::Language(lang) => {
                self.set_setting(settings_panel::Item::Language, lang.as_str().to_string())
            }
            settings_panel::Action::AutoUpdate(on) => self.set_setting(
                settings_panel::Item::AutoUpdate,
                settings_panel::switch_word(on).to_string(),
            ),
            settings_panel::Action::CoAuthor(on) => self.set_setting(
                settings_panel::Item::CoAuthor,
                settings_panel::switch_word(on).to_string(),
            ),
            settings_panel::Action::TurnLine(on) => self.set_setting(
                settings_panel::Item::TurnLine,
                settings_panel::switch_word(on).to_string(),
            ),
            settings_panel::Action::Mode(mode) => {
                self.set_setting(settings_panel::Item::Mode, mode)
            }
            settings_panel::Action::Close => self.close_settings(),
        }
    }

    /// One row's value, as a question for the binary: the key the row is named by and
    /// the word the config file spells the choice with.
    fn set_setting(&mut self, item: settings_panel::Item, value: String) {
        self.ask(UiRequest::SetSetting {
            key: item.key().to_string(),
            value,
        });
    }

    /// A click inside the dock.
    ///
    /// The foot answers first, because its buttons are their own cells: a press on one
    /// runs the key it names. Any other cell of a row only chooses it, and a second
    /// click on the row it chose changes the value, which is the pair the other two
    /// docks make.
    pub(crate) fn settings_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .settings_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.settings.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.settings_action(action);
            }
            return;
        }
        let rows = self.settings_rows.clone();
        let clicked = self
            .settings
            .as_mut()
            .and_then(|panel| panel.click(y, &rows));
        if let Some(action) = clicked {
            self.settings_action(action);
        }
    }

    /// Close the page and put the reader back at the tail of the conversation.
    pub(crate) fn close_page(&mut self) {
        self.page = None;
        self.hovered = None;
        self.page_rows.clear();
        self.preview_asked = None;
        self.scroll_to_end();
    }

    /// A question for the binary: the surface reads no store, so the list, the
    /// previews and a switch all leave this way.
    pub(crate) fn ask(&mut self, request: UiRequest) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }

    /// Ask for the preview of the row under the cursor, once per row: a held
    /// key must not queue the same question on every repeat.
    pub(crate) fn ask_preview(&mut self) {
        let wanted = self
            .page
            .as_ref()
            .and_then(sessions::Page::wants_preview)
            .map(str::to_string);
        if wanted.is_none() || wanted == self.preview_asked {
            return;
        }
        self.preview_asked = wanted.clone();
        if let Some(id) = wanted {
            self.ask(UiRequest::Preview(id));
        }
    }

    /// One key for the page, which has all of them while it is open.
    pub(crate) fn page_key(&mut self, key: ratatui::crossterm::event::KeyEvent) {
        // Whatever the page last said back was about the action before this
        // one: a refusal the reader has moved on from must not stay on screen.
        if let Some(page) = self.page.as_mut() {
            page.set_notice(None);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let searching = self.page.as_ref().is_some_and(sessions::Page::searching);
        if searching {
            match key.code {
                KeyCode::Esc => {
                    if let Some(page) = self.page.as_mut() {
                        page.end_search();
                    }
                    self.ask_preview();
                }
                KeyCode::Backspace => {
                    if let Some(page) = self.page.as_mut() {
                        page.backspace_search();
                    }
                    self.ask_preview();
                }
                KeyCode::Enter => {
                    if let Some(page) = self.page.as_mut() {
                        page.end_search();
                    }
                    self.ask_preview();
                }
                KeyCode::Char(character) if !ctrl => {
                    if let Some(page) = self.page.as_mut() {
                        page.type_search(character);
                    }
                    self.ask_preview();
                }
                _ => {}
            }
            return;
        }
        // The help screen and the rename field take the keys while they are
        // up: the page behind them is not being driven.
        if self.page.as_ref().is_some_and(sessions::Page::help) {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
                if let Some(page) = self.page.as_mut() {
                    page.toggle_help();
                }
            }
            return;
        }
        if self
            .page
            .as_ref()
            .is_some_and(|page| page.rename_input().is_some())
        {
            match key.code {
                KeyCode::Enter => {
                    if let Some((id, name)) =
                        self.page.as_mut().and_then(sessions::Page::take_rename)
                    {
                        if let Some(page) = self.page.as_mut() {
                            page.apply_rename(&id, name.clone());
                        }
                        self.ask(UiRequest::Rename { id, name });
                    }
                }
                KeyCode::Esc => {
                    if let Some(page) = self.page.as_mut() {
                        page.cancel_rename();
                    }
                }
                KeyCode::Backspace => {
                    if let Some(page) = self.page.as_mut() {
                        page.backspace_rename();
                    }
                }
                KeyCode::Char(character) if !ctrl => {
                    if let Some(page) = self.page.as_mut() {
                        page.type_rename(character);
                    }
                }
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.close_page(),
            KeyCode::Up | KeyCode::Char('k') => self.page_step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.page_step(1),
            KeyCode::PageUp => self.page_scroll_preview(-5),
            KeyCode::PageDown => self.page_scroll_preview(5),
            KeyCode::Left => {
                if let Some(page) = self.page.as_mut() {
                    page.to_folders();
                }
            }
            KeyCode::Right => {
                let folders = self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.column() == sessions::Column::Folders);
                if folders {
                    if let Some(page) = self.page.as_mut() {
                        page.enter_folder();
                    }
                    self.ask_preview();
                } else {
                    self.open_selected();
                }
            }
            KeyCode::Enter => {
                let folders = self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.column() == sessions::Column::Folders);
                if folders {
                    if let Some(page) = self.page.as_mut() {
                        page.enter_folder();
                    }
                    self.ask_preview();
                } else {
                    self.open_selected();
                }
            }
            KeyCode::Char('/') => {
                if let Some(page) = self.page.as_mut() {
                    page.begin_search();
                }
            }
            KeyCode::Char('s') => self.filter_page(|page| page.toggle_sort()),
            KeyCode::Char('.') => self.filter_page(|page| page.toggle_archived()),
            KeyCode::Char('c') => self.filter_page(|page| page.toggle_this_folder()),
            KeyCode::Char('g') => self.filter_page(|page| page.toggle_gone()),
            KeyCode::Char('n') => self.ask(UiRequest::Open(String::new())),
            KeyCode::Char('?') => {
                if let Some(page) = self.page.as_mut() {
                    page.toggle_help();
                }
            }
            KeyCode::Char(' ') => {
                if let Some(page) = self.page.as_mut() {
                    page.fold_children();
                }
            }
            // The model refuses what cannot be acted on — the session this
            // process is driving, and one another process holds — and says why;
            // only what it allows reaches the store.
            KeyCode::Char('a') => {
                let waiting = self.approval.is_some();
                if let Some((id, archived)) = self
                    .page
                    .as_mut()
                    .and_then(|page| page.toggle_archive(waiting))
                {
                    self.ask(UiRequest::Archive { id, archived });
                }
            }
            KeyCode::Char('r') => {
                if let Some(page) = self.page.as_mut() {
                    page.begin_rename();
                }
            }
            KeyCode::Char('u') => {
                if let Some((id, unread)) =
                    self.page.as_mut().and_then(sessions::Page::toggle_unread)
                {
                    self.ask(UiRequest::Read { id, read: !unread });
                }
            }
            _ => {}
        }
    }

    /// Change a filter and follow it with the consequences: the list is cut
    /// differently, so the row under the cursor is a different session and its
    /// conversation has to be asked for again.
    fn filter_page(&mut self, change: impl FnOnce(&mut sessions::Page)) {
        if let Some(page) = self.page.as_mut() {
            change(page);
        }
        self.preview_asked = None;
        self.ask_preview();
    }

    /// Move the selection in whichever column has the keys.
    pub(crate) fn page_step(&mut self, by: isize) {
        if let Some(page) = self.page.as_mut() {
            page.step(by);
        }
        self.ask_preview();
    }

    /// Scroll the preview, which is the one part of the page the selection does
    /// not move.
    pub(crate) fn page_scroll_preview(&mut self, by: isize) {
        if let Some(page) = self.page.as_mut() {
            page.scroll_preview(by);
        }
    }

    /// Open the row under the cursor. The session already being driven here
    /// just closes the page; anything else is a question for the binary, which
    /// knows whether a turn is running and whether another process holds the
    /// lease.
    pub(crate) fn open_selected(&mut self) {
        let Some(page) = self.page.as_ref() else {
            return;
        };
        let Some(row) = page.selected_row() else {
            return;
        };
        if row.id == self.header.session {
            self.close_page();
            return;
        }
        let id = row.id.clone();
        self.ask(UiRequest::Open(id));
    }

    /// The preview's conversation as plain text, from the row it is scrolled to:
    /// what a drag over it copies. A folded run of steps copies as its summary,
    /// which is what the frame shows.
    pub(crate) fn page_preview_lines(&self) -> Vec<String> {
        let Some(page) = self.page.as_ref() else {
            return Vec::new();
        };
        page.preview_rows()
            .into_iter()
            .skip(page.preview_top())
            .map(|row| match row {
                sessions::PreviewRow::Line { kind, text } => match kind {
                    sessions::Kind::User => format!("> {text}"),
                    sessions::Kind::Steer => format!("↳ {text}"),
                    // The frame indents the two tones that are not somebody
                    // speaking; a copy must carry the same text it shows.
                    // The blank row that sets a steered message apart is page
                    // furniture, not something anybody said: a copy leaves it out.
                    sessions::Kind::Note if text.trim().is_empty() => String::new(),
                    sessions::Kind::Tool | sessions::Kind::Note => format!("  {text}"),
                    _ => text,
                },
                sessions::PreviewRow::Steps { count, open, .. } => {
                    let mark = if open { '▾' } else { '▸' };
                    // The copied line is the line the page draws, so it speaks the
                    // language the page speaks: a paste into a message should read
                    // like the row it came from.
                    format!("{mark} {}", lang::transcript::steps(self.lang(), count))
                }
            })
            .collect()
    }
}
