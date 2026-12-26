use super::*;
use aivora_provider::Endpoint;

/// Answer one of the model panel's questions.
///
/// The panel draws and asks; the file, the running provider and the numbers the
/// footer measures are all here. Every answer ends the same way — the list goes
/// back, so the panel shows what the write left on disk, and one line says what
/// happened — because a keypress that changes nothing visible reads as a bug.
pub(crate) fn answer_models(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    args: &Args,
    request: aivora_tui::UiRequest,
) {
    let path = panel_config_path(&setup.cfg);
    // The notes below are read inside the dock, so they are written in the
    // language the dock is drawn in: one read here, from the config this session
    // carries, and every answer below it speaks that language.
    let lang = lang_of(&setup.cfg);
    let mut note: Option<String> = None;
    let mut id = String::new();
    let mut window: Option<u32> = None;
    match request {
        // The list itself: nothing was written, so the note, if any, is what
        // re-reading the file said.
        aivora_tui::UiRequest::Models => {}
        aivora_tui::UiRequest::ApplyModel {
            id: chosen,
            thinking,
            save,
        } => {
            id = chosen.clone();
            let answer = apply_model(setup, backend, args, &path, &chosen, thinking, save);
            if answer.moved {
                // The name on the composer's border follows the change, and it is
                // the binary that says which model the next turn will send.
                let _ = event_tx.send(aivora_tui::UiEvent::Model(setup.model.clone()));
                tell_running_profile(event_tx, setup);
            }
            window = answer.window;
            note = Some(answer.note);
        }
        aivora_tui::UiRequest::SetContext {
            id: chosen,
            window: typed,
        } => {
            id = chosen.clone();
            match aivora_config::parse_context_window(&typed) {
                Ok(size) => match set_context_window(&path, &chosen, size) {
                    Ok(()) => {
                        let word = match size {
                            Some(tokens) => tokens.to_string(),
                            None => lang::model_cmd::no_override(lang).to_string(),
                        };
                        // Only the running profile changes this session's
                        // window now; the others describe a run that has not
                        // started.
                        if chosen == setup.profile {
                            let live = session_window(args, &setup.cfg, size, &setup.model);
                            backend.set_context_window(Some(live));
                            setup.context_window = Some(live);
                            window = Some(live);
                            note = Some(format!("ctx {chosen}: {word}"));
                        } else {
                            note = Some(format!(
                                "ctx {chosen}: {word}{}",
                                lang::model_cmd::ctx_other_profile(lang)
                            ));
                        }
                    }
                    Err(error) => note = Some(format!("{error:#}")),
                },
                // The parser's own sentence, after the name of the field it is
                // about: the panel hands the words over untouched, so the refusal
                // has to say which of the two cells asked for them.
                Err(why) => note = Some(format!("ctx: {why:#}")),
            }
        }
        aivora_tui::UiRequest::SetThinking {
            id: chosen,
            thinking,
        } => {
            id = chosen.clone();
            if chosen.is_empty() {
                // A run that named a model rather than a profile has no table to
                // write: the level belongs to the session, and the next request
                // is the one it changes. The surface is told, because there is no
                // list to read the new level back from.
                backend.set_reasoning_effort(thinking.as_config());
                setup.reasoning_effort = thinking.as_config().to_string();
                let _ = event_tx.send(aivora_tui::UiEvent::Thinking(
                    thinking.as_config().to_string(),
                ));
                note = Some(format!("thinking: {}", thinking_word(thinking)));
            } else {
                match set_reasoning_effort(&path, &chosen, thinking.as_config()) {
                    Ok(()) => {
                        if chosen == setup.profile {
                            backend.set_reasoning_effort(thinking.as_config());
                            setup.reasoning_effort = thinking.as_config().to_string();
                        }
                        note = Some(format!("thinking {chosen}: {}", thinking_word(thinking)));
                    }
                    Err(error) => note = Some(format!("{error:#}")),
                }
            }
        }
        aivora_tui::UiRequest::AddModel {
            id: wanted,
            model,
            base_url,
            api_key_env,
            context,
            output,
            thinking,
        } => {
            id = wanted.clone();
            note = Some(match parse_limits(&context, &output) {
                Err(why) => why,
                Ok((context_limit, max_output_tokens)) => {
                    match read_key_field(&api_key_env, lang) {
                        Err(why) => why,
                        Ok(key) => {
                            let key_note = key.note(lang);
                            let (api_key_env, api_key) = key.into_fields();
                            let profile = ProviderProfile {
                                id: wanted.clone(),
                                base_url,
                                api_key_env,
                                api_key,
                                model: model.clone(),
                                context_limit,
                                // The cap the form's `out` cell asked for, or none
                                // when it was left blank: a profile that states no
                                // cap lets the endpoint decide how much it may write.
                                max_output_tokens,
                                referer: String::new(),
                                title: String::new(),
                                reasoning_effort: thinking.as_config().to_string(),
                            };
                            match add_profile(&path, &wanted, &profile) {
                                Ok(()) => lang::model_cmd::added(lang)
                                    .replacen("{id}", &wanted, 1)
                                    .replacen("{model}", &model, 1)
                                    .replace("{key_note}", key_note),
                                Err(error) => format!("{error:#}"),
                            }
                        }
                    }
                }
            });
        }
        aivora_tui::UiRequest::UpdateModel {
            id: wanted,
            original,
            model,
            base_url,
            api_key_env,
            context,
            output,
            thinking,
        } => {
            id = wanted.clone();
            let form = Edit {
                id: wanted,
                original,
                model,
                base_url,
                api_key_env,
                context,
                output,
                thinking,
            };
            let answer = update_model(setup, backend, args, &path, &form);
            if answer.moved {
                let _ = event_tx.send(aivora_tui::UiEvent::Model(setup.model.clone()));
                tell_running_profile(event_tx, setup);
            }
            window = answer.window;
            note = Some(answer.note);
        }
        aivora_tui::UiRequest::DeleteModel { id: wanted } => {
            id = wanted.clone();
            note = Some(match delete_refusal(&setup.cfg, &setup.profile, &wanted) {
                Some(why) => why,
                None => match remove_profile(&path, &wanted) {
                    // The session keeps the model it is running: a profile is
                    // what the next run selects, and taking the row away is not a
                    // reason to change what is answering now.
                    Ok(()) if wanted == setup.profile => lang::model_cmd::deleted_running(lang)
                        .replacen("{id}", &wanted, 1)
                        .replacen("{model}", shown_model(&setup.model, lang), 1),
                    Ok(()) => lang::model_cmd::deleted(lang).replace("{id}", &wanted),
                    Err(error) => format!("{error:#}"),
                },
            });
        }
        // The one question this function answers without a write: the endpoint's
        // own list. It goes out on a task of its own so the surface keeps
        // reading keys while the network is slow, and the answer arrives as a
        // list or as the line that says why there is none.
        aivora_tui::UiRequest::FetchModels {
            base_url,
            api_key_env,
        } => {
            ask_endpoint_for_models(event_tx, &setup.cfg, base_url, api_key_env);
            return;
        }
        // Every other question belongs to the page, and the loop routes it
        // there: this arm is the type system's, not the caller's.
        _ => return,
    }
    // The write changed the file, so the list the panel draws next is the
    // file's own contents rather than the copy this process loaded at start-up.
    if let Some(why) = reload_config(setup) {
        note = Some(why);
    }
    send_models(event_tx, setup);
    let _ = event_tx.send(aivora_tui::UiEvent::ModelsApplied { id, note });
    if let Some(window) = window {
        let _ = event_tx.send(aivora_tui::UiEvent::ContextWindow(u64::from(window)));
    }
}

/// What one answered question leaves behind: the line the panel shows, the window
/// the footer now measures against when the session moved, and whether it moved at
/// all — the model on the composer's border follows a session that moved, and only
/// that.
struct Answer {
    note: String,
    window: Option<u32>,
    moved: bool,
}

impl Answer {
    /// An answer that changed neither the session nor the file: the refusal the
    /// reader gets to read instead.
    fn said(note: String) -> Self {
        Self {
            note,
            window: None,
            moved: false,
        }
    }
}

/// What the panel chose, in one value: the profile it names, the model that
/// profile sends, how much it thinks, the window it states, and the endpoint all
/// of them belong to.
///
/// One value rather than five arguments because the endpoint is resolved before
/// the session may move, and the two answers that reach this — an applied profile,
/// an edited one — must not be able to order the steps differently.
struct Choice {
    id: String,
    model: String,
    context: Option<u32>,
    thinking: model_panel::Thinking,
    endpoint: Endpoint,
}

/// The cells of the edit form, plus the profile it was filled from.
///
/// The two token cells are the words the reader typed — `128k`, `20k`, blank for
/// the default — and are read by [`parse_limits`] the one time an answer here
/// needs numbers.
struct Edit {
    id: String,
    original: String,
    model: String,
    base_url: String,
    api_key_env: String,
    context: String,
    output: String,
    thinking: model_panel::Thinking,
}

/// Answer an `ApplyModel`: point the session at profile `chosen` — endpoint, key,
/// model, effort and window — and write what was asked for.
///
/// The endpoint is resolved first, and a profile this run cannot reach is refused
/// before the session moves and before the file is written. A request sent to the
/// new model over the old endpoint, with the old key and none of the new profile's
/// headers, is exactly the bug this path exists to stop: it comes back from the
/// wrong vendor and reads as a model that would not run.
fn apply_model(
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    args: &Args,
    path: &std::path::Path,
    chosen: &str,
    thinking: model_panel::Thinking,
    save: bool,
) -> Answer {
    let Some(entry) = setup
        .cfg
        .models()
        .into_iter()
        .find(|entry| entry.id == chosen)
    else {
        return Answer::said(
            lang::model_cmd::no_profile(lang_of(&setup.cfg))
                .replace("{id}", &format!("{chosen:?}")),
        );
    };
    // The row and the profile are two readings of one table, and a row no profile
    // answers for is a row nothing here can send a request with.
    let Some(profile) = profile_of(&setup.cfg, chosen) else {
        return Answer::said(
            lang::model_cmd::unreadable_profile(lang_of(&setup.cfg))
                .replace("{id}", &format!("{chosen:?}")),
        );
    };
    let endpoint = match endpoint_of(&setup.cfg, &profile) {
        Ok(endpoint) => endpoint,
        Err(why) => return Answer::said(why),
    };
    let choice = Choice {
        id: chosen.to_string(),
        model: entry.model.clone(),
        context: entry.context,
        thinking,
        endpoint,
    };
    let (applied, sized) = apply_to_session(setup, backend, args, &choice);
    let lang = lang_of(&setup.cfg);
    let model = shown_model(&entry.model, lang);
    let note = match (
        applied,
        save_applied(path, chosen, &entry.model, thinking, save),
    ) {
        (true, Ok(())) if save => lang::model_cmd::applied_saved(lang)
            .replacen("{id}", chosen, 1)
            .replacen("{model}", model, 1)
            .replace("{thinking}", thinking_word(thinking))
            .replace("{path}", &path.display().to_string()),
        (true, Ok(())) => lang::model_cmd::applied_session(lang)
            .replacen("{id}", chosen, 1)
            .replacen("{model}", model, 1)
            .replace("{thinking}", thinking_word(thinking)),
        // A turn owns the agent, so the next one is the first this can reach;
        // saying so is better than a panel that looks like it took.
        (false, Ok(())) if save => lang::model_cmd::saved_turn_running(lang)
            .replacen("{id}", chosen, 1)
            .replace("{path}", &path.display().to_string()),
        (false, Ok(())) => lang::model_cmd::turn_running(lang).replace("{id}", chosen),
        (true, Err(error)) => lang::model_cmd::running_write_failed(lang)
            .replace("{id}", chosen)
            .replace("{error}", &format!("{error:#}")),
        (false, Err(error)) => {
            lang::model_cmd::not_changed(lang).replace("{error}", &format!("{error:#}"))
        }
    };
    Answer {
        note,
        window: Some(sized),
        moved: applied,
    }
}

/// Answer an `UpdateModel`: write the form's cells over the profile it was filled
/// from, and move the session with it when that profile is the one running.
///
/// The endpoint is resolved only for the running row. Another row's key may live in
/// an environment this machine does not have, and a write that describes a run
/// nobody started must not be refused over it — but the row the session is running
/// is one a request is about to be sent to, so an unreachable key there is refused
/// before the file is touched rather than after.
fn update_model(
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    args: &Args,
    path: &std::path::Path,
    form: &Edit,
) -> Answer {
    let existing = profile_of(&setup.cfg, &form.original);
    let running = form.original == setup.profile;
    let (context_limit, max_output_tokens) = match parse_limits(&form.context, &form.output) {
        Ok(limits) => limits,
        Err(why) => return Answer::said(why),
    };
    let key = match read_key_field(&form.api_key_env, lang_of(&setup.cfg)) {
        Ok(key) => key,
        Err(why) => return Answer::said(why),
    };
    let key_note = key.note(lang_of(&setup.cfg));
    let profile = edited_profile(
        existing.as_ref(),
        form,
        key,
        (context_limit, max_output_tokens),
    );
    let endpoint = match running {
        true => match endpoint_of(&setup.cfg, &profile) {
            Ok(endpoint) => Some(endpoint),
            Err(why) => return Answer::said(why),
        },
        false => None,
    };
    if let Err(error) = update_profile(path, &form.original, &profile) {
        return Answer::said(format!("{error:#}"));
    }
    // The row that was running is still running: the session's endpoint, model,
    // window and effort move with the write, because a panel that saved one thing
    // and ran another would be describing two runs.
    let window = endpoint.and_then(|endpoint| {
        let choice = Choice {
            id: form.id.clone(),
            model: form.model.clone(),
            context: context_limit,
            thinking: form.thinking,
            endpoint,
        };
        let (applied, sized) = apply_to_session(setup, backend, args, &choice);
        // A session a running turn kept has not moved, and the footer must not
        // claim a window the next request will not be measured against.
        applied.then_some(sized)
    });
    let lang = lang_of(&setup.cfg);
    let shown = shown_model(&form.model, lang);
    let wrote = match form.original == form.id {
        true => lang::model_cmd::edited(lang)
            .replacen("{id}", &form.id, 1)
            .replacen("{model}", shown, 1)
            .replace("{thinking}", thinking_word(form.thinking))
            .replace("{key_note}", key_note),
        // The table moved, so the note says both names: the one the reader was
        // looking at and the one the next list will show.
        false => lang::model_cmd::renamed(lang)
            .replacen("{original}", &form.original, 1)
            .replacen("{id}", &form.id, 1)
            .replacen("{model}", shown, 1)
            .replace("{key_note}", key_note),
    };
    Answer {
        note: wrote,
        window,
        moved: window.is_some(),
    }
}

/// Point the running session at what the panel chose: the endpoint, the model, how
/// much it thinks, and the window it measures against.
///
/// One call rather than four so the two answers that reach it cannot order the
/// steps differently. Returns whether the runtime took the change — it refuses
/// while a turn is running — and the window the footer now measures against. The
/// endpoint goes first: a request built from the new model and the old endpoint is
/// the request this whole path exists to stop sending.
fn apply_to_session(
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    args: &Args,
    choice: &Choice,
) -> (bool, u32) {
    let sized = session_window(args, &setup.cfg, choice.context, &choice.model);
    let reached = backend.set_endpoint(&choice.endpoint);
    let applied = backend.set_model(&choice.model) && reached;
    // Empty means "send nothing", which is how a profile that reasons on request is
    // switched off: the level is dropped from the request rather than sent as a
    // word some endpoints reject.
    backend.set_reasoning_effort(choice.thinking.as_config());
    // The cap travels with the profile for the same reason the effort does: a
    // switch to a profile that bounds its answers would otherwise answer under
    // the previous profile's bound, or under none at all.
    backend.set_max_output_tokens(max_output_tokens_of(&setup.cfg, &choice.id));
    backend.set_context_window(Some(sized));
    // The values a session the page switches to is built from, so a reader who
    // applies a profile and then opens another session gets the same endpoint
    // without restarting the process.
    setup.base_url = choice.endpoint.base_url.clone();
    setup.api_key = choice.endpoint.api_key.clone();
    setup.referer = choice.endpoint.referer.clone().unwrap_or_default();
    setup.title = choice.endpoint.title.clone().unwrap_or_default();
    setup.profile = choice.id.clone();
    setup.model = choice.model.clone();
    setup.reasoning_effort = choice.thinking.as_config().to_string();
    setup.context_window = Some(sized);
    (applied, sized)
}

/// Tell the surface which profile the session is running, and how much that
/// profile thinks, after a change that really moved it.
///
/// The border draws the model's name, so the surface can read what answers from
/// [`aivora_tui::UiEvent::Model`]; the table a press on the bracket beside it
/// writes to is the profile's, and an id the surface is never told is the id it
/// keeps. `/model` moving the session from one profile to another used to leave
/// that older id on screen, so the next press wrote the level into a row the
/// session had already left: a write that reported success and reached nothing.
/// The level travels with the id because a profile states its own effort — the
/// bracket has to read the row that is running, not the one that is not.
fn tell_running_profile(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &SessionSetup,
) {
    let _ = event_tx.send(aivora_tui::UiEvent::Profile {
        id: setup.profile.clone(),
        thinking: setup.reasoning_effort.clone(),
    });
}

/// The endpoint `profile` sends to, resolved: the base URL, the key the next
/// request carries, and the attribution headers a proxy may ask for.
///
/// The key is resolved the way a run start resolves it — the variable the profile
/// names when it is set and non-empty, else the key the profile holds — so the
/// request that follows goes out with the credential the profile describes rather
/// than with the one the session is still carrying. A profile that names a key
/// nobody can supply is an error here, not an empty string there: a request sent
/// without the key comes back 401 and says nothing about why.
pub(crate) fn endpoint_of(
    cfg: &AivoraConfig,
    profile: &ProviderProfile,
) -> Result<Endpoint, String> {
    let lang = lang_of(cfg);
    let name = profile.id.trim();
    let which = if name.is_empty() {
        lang::model_cmd::this_profile(lang).to_string()
    } else {
        lang::model_cmd::profile_named(lang).replace("{id}", name)
    };
    let base_url = profile.base_url.trim().to_string();
    if base_url.is_empty() {
        return Err(lang::model_cmd::no_base_url(lang).replace("{which}", &which));
    }
    let api_key = cfg.api_key_for(Some(profile)).map_err(|error| {
        lang::model_cmd::key_unusable(lang)
            .replace("{which}", &which)
            .replace("{error}", &format!("{error:#}"))
    })?;
    Ok(Endpoint {
        base_url,
        api_key,
        referer: header_of(&profile.referer),
        title: header_of(&profile.title),
    })
}

/// One of the two attribution headers as the provider takes it: `None` for a
/// profile that leaves it empty, which is also how a switch to such a profile takes
/// the previous one's header away.
fn header_of(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// What the form's key cell held: the name of a variable, or a key somebody pasted
/// into it.
///
/// The cell is labelled for a variable's name, and a reader who has just been handed
/// a key pastes it there anyway — refusing that because the label said "name" would
/// be answering a question nobody asked. So the two shapes are told apart here and
/// written where each belongs: a name goes to `api_key_env`, a key goes to
/// `api_key` with the name left empty. Neither is written as the other, because a
/// key in `api_key_env` makes the whole config unreadable at the next start-up.
pub(crate) enum KeyField {
    /// The name of the variable the key is read from, or empty for an endpoint that
    /// needs no key at all.
    Env(String),
    /// A key typed where the variable's name belongs.
    Inline(String),
}

/// The shortest value still taken for a pasted key: a key is one long token, and a
/// three-character one is a typo.
const MIN_KEY_LEN: usize = 8;

/// Read the panel's key cell.
///
/// Three shapes are accepted and everything else is refused before a file is
/// written: empty (an endpoint that needs no key), a name an environment variable
/// can have — [`aivora_config::is_api_key_env_name`], the loader's own rule, asked
/// here so the two cannot drift — and a pasted key, which is one token of printable
/// ASCII at least [`MIN_KEY_LEN`] characters long. Anything else is neither a name
/// nor a key, and storing it would produce a config the next start-up refuses.
pub(crate) fn read_key_field(typed: &str, lang: Lang) -> Result<KeyField, String> {
    let value = typed.trim();
    if aivora_config::is_api_key_env_name(value) {
        return Ok(KeyField::Env(value.to_string()));
    }
    let pasted_key = value.len() >= MIN_KEY_LEN && value.chars().all(|ch| ch.is_ascii_graphic());
    if pasted_key {
        return Ok(KeyField::Inline(value.to_string()));
    }
    Err(lang::model_cmd::key_field_refused(lang).replace("{value}", &format!("{value:?}")))
}

impl KeyField {
    /// The two profile fields the cell fills: the variable's name, and the key that
    /// stood in its place.
    fn into_fields(self) -> (String, String) {
        match self {
            KeyField::Env(name) => (name, String::new()),
            KeyField::Inline(key) => (String::new(), key),
        }
    }

    /// What the note adds when the cell held a key: the reader typed it into the
    /// field the panel labels for a variable, and the file records it under another
    /// name — worth saying, because the panel's own row will show that field empty.
    fn note(&self, lang: Lang) -> &'static str {
        match self {
            KeyField::Inline(_) => lang::model_cmd::key_written(lang),
            KeyField::Env(_) => "",
        }
    }
}

/// The models the panel lists, in the order the config puts them.
pub(crate) fn panel_models(cfg: &AivoraConfig) -> Vec<model_panel::Model> {
    cfg.models()
        .iter()
        .map(|entry| panel_model(entry, cfg))
        .collect()
}

/// Profile `id`, whichever of the two shapes the file spells it in: the named
/// table, or the legacy `[provider]` that stands in for
/// [`DEFAULT_PROFILE_ID`].
///
/// The panel lists [`ModelEntry`]s, which are a reading of four fields; an edit
/// has to write the whole table back, so it starts from the profile rather than
/// from the row, or the fields the form does not show would be dropped.
pub(crate) fn profile_of(cfg: &AivoraConfig, id: &str) -> Option<ProviderProfile> {
    if let Some(profile) = cfg.providers.get(id) {
        return Some(profile.clone());
    }
    // The legacy table is one profile under one id. Handing it back for every
    // name the file does not hold made a miss look like a hit: an edit of a
    // profile that never existed started from the legacy values and wrote them
    // under a new name, and a delete of one refused on a config that had nothing
    // to refuse. A miss is a miss.
    if id == DEFAULT_PROFILE_ID {
        return cfg.provider.clone();
    }
    None
}

/// The endpoint a profile sends to, as the file states it.
///
/// The panel's rows carry it so the add form can offer the URLs the config
/// already holds instead of making the reader retype one; the id is what picks
/// between the named tables and the legacy `[provider]` one, exactly the way
/// [`AivoraConfig::models`] did when it built the row.
fn base_url_of(cfg: &AivoraConfig, id: &str) -> String {
    profile_of(cfg, id)
        .map(|profile| profile.base_url)
        .unwrap_or_default()
}

/// The name of the environment variable a profile reads its key from. The form
/// edits it, and a `/models` fetch is authorised with it, so it travels with the
/// row the way the endpoint does.
fn api_key_env_of(cfg: &AivoraConfig, id: &str) -> String {
    profile_of(cfg, id)
        .map(|profile| profile.api_key_env)
        .unwrap_or_default()
}

/// One configured profile as the panel draws it: the id it runs under, the model
/// it sends, the endpoint behind it, the variable its key comes from, its window
/// and answer cap, and how much it thinks.
pub(crate) fn panel_model(entry: &ModelEntry, cfg: &AivoraConfig) -> model_panel::Model {
    model_panel::Model {
        id: entry.id.clone(),
        model: entry.model.clone(),
        base_url: base_url_of(cfg, &entry.id),
        api_key_env: api_key_env_of(cfg, &entry.id),
        // The panel's rows count in the same tokens the footer does; the config
        // stores a `u32` because a window larger than that is not a window. The cap
        // travels beside it, so the list can print both numbers and the form's
        // `out` cell can start from what the file holds.
        context: entry.context.map(u64::from),
        output: entry.output.map(u64::from),
        thinking: model_panel::Thinking::from_config(&entry.thinking),
    }
}

/// The profile an edit writes back: the values the form holds, over the profile
/// the file already has.
///
/// The form shows the seven keys that size a run, and [`update_profile`] writes
/// the whole table — a key the profile leaves empty is removed. So the ones the
/// form cannot show (`api_key`, `referer`, `title`) are carried over from what the
/// file holds: an edit that changed a model's name must not silently drop the key
/// it needs to reach the endpoint.
fn edited_profile(
    existing: Option<&ProviderProfile>,
    form: &Edit,
    key: KeyField,
    limits: (Option<u32>, Option<u32>),
) -> ProviderProfile {
    let (context_limit, max_output_tokens) = limits;
    let (api_key_env, pasted) = key.into_fields();
    // A name the form typed leaves the key the file already holds alone: the reader
    // edited where the key comes from, not which key it is. A pasted key replaces
    // it, because that is the one the reader just handed over.
    let api_key = match pasted.is_empty() {
        true => existing.map(|p| p.api_key.clone()).unwrap_or_default(),
        false => pasted,
    };
    ProviderProfile {
        id: form.id.clone(),
        base_url: form.base_url.clone(),
        api_key_env,
        api_key,
        model: form.model.clone(),
        context_limit,
        // The cap the form's `out` cell asked for, and nothing else: emptying that
        // cell is how the cap is dropped, which is the bargain the window beside
        // it already makes.
        max_output_tokens,
        referer: existing.map(|p| p.referer.clone()).unwrap_or_default(),
        title: existing.map(|p| p.title.clone()).unwrap_or_default(),
        reasoning_effort: form.thinking.as_config().to_string(),
    }
}

/// The window a session runs against once the panel has spoken: the flag the
/// reader typed, then the override the profile states, then the config's global
/// `context_window`, and only then what this build knows about the model.
///
/// The panel states one thing — the profile's own override — and must not quietly
/// overwrite the number typed on the command line or the default written in the
/// config. This is the same order a start-up walks, minus the endpoint's listing,
/// which a panel has no time to wait for; clearing an override therefore falls
/// back to the two tiers below it instead of jumping straight to a guess.
fn session_window(
    args: &Args,
    cfg: &AivoraConfig,
    override_window: Option<u32>,
    model: &str,
) -> u32 {
    args.context_window
        .or(override_window)
        .or(cfg.context_window)
        .filter(|window| *window > 0)
        .unwrap_or_else(|| fallback_window(model))
}

/// Why the panel may not delete `id`, or `None` when it may.
///
/// A config with one profile in it is the one case that is refused: taking it
/// away leaves a run with no model at all, and the note says so rather than
/// letting the reader find out from the next start-up. Everything else goes —
/// including the profile the session is running, which keeps running it: the
/// table is what the next run selects from, and deleting a row is not a reason to
/// change the answer to this turn.
pub(crate) fn delete_refusal(cfg: &AivoraConfig, current: &str, id: &str) -> Option<String> {
    if cfg.models().len() > 1 {
        return None;
    }
    let lang = lang_of(cfg);
    Some(if id == current {
        lang::model_cmd::delete_refused_running(lang).replace("{id}", id)
    } else {
        lang::model_cmd::delete_refused_only(lang).replace("{id}", id)
    })
}

/// The window this build would size `model` at with nothing else to go on.
fn fallback_window(model: &str) -> u32 {
    aivora_provider::resolve_context_window(model, None, None).0
}

/// The two token cells of the panel's form, as the config crate reads them.
///
/// The form keeps them as typed — `300k`, `20k`, blank for the default — so the
/// shared parser is the only place that decides what a count is. That is the point
/// of handing the words over rather than a number: the figure the frame prints and
/// the figure written into the file are read by one function, and a second copy of
/// the rule is exactly what would let the two drift apart. The window carries the
/// loader's floor; the cap has none, because an answer has no such invariant.
pub(crate) fn parse_limits(
    context: &str,
    output: &str,
) -> Result<(Option<u32>, Option<u32>), String> {
    let window =
        aivora_config::parse_context_window(context).map_err(|error| format!("in: {error:#}"))?;
    let cap =
        aivora_config::parse_output_tokens(output).map_err(|error| format!("out: {error:#}"))?;
    Ok((window, cap))
}

/// The word the panel's note uses for a thinking level; `Off` has no label of
/// its own because the config has no value for it.
fn thinking_word(thinking: model_panel::Thinking) -> &'static str {
    match thinking.label() {
        "" => "off",
        word => word,
    }
}

/// A model id as the note spells it, so an empty one reads as "the endpoint
/// decides" rather than as a gap in the sentence.
fn shown_model(model: &str, lang: Lang) -> &str {
    if model.is_empty() {
        lang::model_cmd::endpoint_decides(lang)
    } else {
        model
    }
}

/// Write what an apply asked for, or nothing at all when it asked for this
/// session only.
///
/// Both keys or neither: a file that named the new model and kept the old
/// effort would describe a run nobody asked for.
pub(crate) fn save_applied(
    config_path: &std::path::Path,
    id: &str,
    model: &str,
    thinking: model_panel::Thinking,
    save: bool,
) -> Result<()> {
    if !save {
        return Ok(());
    }
    set_model(config_path, id, model)?;
    set_reasoning_effort(config_path, id, thinking.as_config())
}

/// The file the panel edits: the config this run was loaded from, or the user's
/// own when this run started with defaults. The panel changes the file its
/// models came from, not a second one beside it.
pub(crate) fn panel_config_path(cfg: &AivoraConfig) -> PathBuf {
    cfg.source_path.clone().unwrap_or_else(config_path)
}

/// Re-read the config after a write, so the rows the panel draws are the file's
/// own. A file that no longer parses keeps the list this process already had and
/// says why — the panel stays usable over a config somebody broke by hand.
pub(crate) fn reload_config(setup: &mut SessionSetup) -> Option<String> {
    match AivoraConfig::load_from(&setup.cwd) {
        Ok(cfg) => {
            setup.cfg = cfg;
            None
        }
        Err(error) => Some(
            lang::model_cmd::re_read_failed(lang_of(&setup.cfg))
                .replace("{error}", &format!("{error:#}")),
        ),
    }
}

/// Send the panel the list it draws and the profile this session is running: the
/// row marked `•` and the name on the composer's border are the same profile.
fn send_models(event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>, setup: &SessionSetup) {
    let _ = event_tx.send(aivora_tui::UiEvent::Models {
        models: panel_models(&setup.cfg),
        current: setup.profile.clone(),
    });
}

/// How long a `/models` fetch may take before the panel is told it timed out.
///
/// The form is on screen while this runs, so the bound is what keeps a slow
/// endpoint from leaving it saying it is still waiting for the rest of the
/// session. Eight seconds is longer than any listing endpoint answers in and
/// shorter than a reader's patience.
///
/// Shared with the first-run wizard, which asks the same endpoint the same
/// question: two ceilings would mean an endpoint the panel calls slow and the
/// wizard calls missing.
pub(crate) const MODELS_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Ask the endpoint at `base_url` what it lists, off the loop.
///
/// The surface keeps taking keys while this runs: the request goes out on a task
/// of its own, its whole life is bounded by [`MODELS_FETCH_TIMEOUT`], and the
/// answer is one [`aivora_tui::UiEvent::ModelsFetched`] — the ids, or the one line
/// that says why there are none. Nothing here writes anything, so a fetch that
/// fails leaves the reader's form exactly as it was typed.
fn ask_endpoint_for_models(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    cfg: &AivoraConfig,
    base_url: String,
    api_key_env: String,
) {
    let urls = models_urls(&base_url);
    let lang = lang_of(cfg);
    if urls.is_empty() {
        let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched {
            ids: Vec::new(),
            note: Some(lang::listing::no_base_url(lang).to_string()),
        });
        return;
    }
    let api_key = match fetch_api_key(cfg, &api_key_env, lang) {
        Ok(key) => key,
        Err(why) => {
            let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched {
                ids: Vec::new(),
                note: Some(why),
            });
            return;
        }
    };
    let event_tx = event_tx.clone();
    tokio::spawn(async move {
        let (ids, note) = match tokio::time::timeout(
            MODELS_FETCH_TIMEOUT,
            fetch_model_ids(&urls, &api_key, lang),
        )
        .await
        {
            Err(_) => (
                Vec::new(),
                Some(
                    lang::listing::timeout(lang)
                        .replace("{seconds}", &MODELS_FETCH_TIMEOUT.as_secs().to_string()),
                ),
            ),
            Ok(Ok(ids)) if ids.is_empty() => {
                (Vec::new(), Some(lang::listing::no_models(lang).to_string()))
            }
            Ok(Ok(ids)) => (ids, None),
            Ok(Err(why)) => (Vec::new(), Some(why)),
        };
        let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched { ids, note });
    });
}

/// The key a `/models` fetch goes out with.
///
/// The form names an environment variable, and a variable that is not set is the
/// mistake worth reporting: the request would go out without the key it needs,
/// come back 401, and say nothing about why. The resolution itself is the config
/// crate's — [`AivoraConfig::api_key_for`] is where "the variable, else the
/// profile's own key" is decided, and a second copy of that rule would be a second
/// answer — so this only has to say which variable and which inline key the form
/// named. An endpoint that needs no key at all (a local server) names no variable
/// and carries no key, and that is the one case where an empty string is right.
/// The bearer token a `/models` request carries, resolved from what the form's key
/// cell holds.
///
/// The cell takes three shapes and the panel sends whichever one is in it: empty, a
/// variable's name, or a key typed over that name. Only the first two are fields of
/// a profile. A key typed in is not an `api_key_env`, and handing it to the loader
/// as one made every fetch from a form with a pasted key fail with a refusal naming
/// a field the reader had not touched — the request had the key in hand and threw it
/// away to ask a question about it.
pub(crate) fn fetch_api_key(cfg: &AivoraConfig, typed: &str, lang: Lang) -> Result<String, String> {
    match read_key_field(typed, lang)? {
        // A key typed in the cell is the key. There is no variable to read and no
        // profile to find, and the fetch is the only thing it was for.
        KeyField::Inline(key) => Ok(key),
        KeyField::Env(name) => fetch_named_key(cfg, &name),
    }
}

/// A key named by a variable: the variable when it is set, the profile that names it
/// otherwise — which is how a profile keeping its key in the file still answers a
/// fetch started from the form that opened on it.
fn fetch_named_key(cfg: &AivoraConfig, name: &str) -> Result<String, String> {
    let name = name.trim();
    let inline = cfg
        .providers
        .values()
        .chain(cfg.provider.iter())
        .find(|profile| profile.api_key_env.trim() == name)
        .map(|profile| profile.api_key.clone())
        .unwrap_or_default();
    // The two fields `api_key_for` reads, and nothing beside them: the form has
    // no endpoint and no model to give it.
    let named = ProviderProfile {
        id: String::new(),
        base_url: String::new(),
        api_key_env: name.to_string(),
        api_key: inline,
        model: String::new(),
        context_limit: None,
        max_output_tokens: None,
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    };
    cfg.api_key_for(Some(&named))
        .map_err(|error| format!("{error:#}"))
}

/// The URLs a `/models` fetch tries, in the order it tries them.
///
/// A profile's `base_url` is the endpoint itself, and vendors disagree about
/// whether the listing sits at `<base>/models` or one path further in at
/// `<base>/v1/models`. So the URL as the file states it goes first and the `/v1`
/// form one behind it — except when the base URL already ends in `/v1`, which is
/// the file saying which of the two it means. A profile that points at the chat
/// endpoint has its listing beside `/chat/completions`, not under it, so that
/// tail is dropped first.
pub(crate) fn models_urls(base_url: &str) -> Vec<String> {
    let base = base_url.trim().trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    if base.is_empty() {
        return Vec::new();
    }
    let mut urls = vec![format!("{base}/models")];
    if !base.ends_with("/v1") {
        urls.push(format!("{base}/v1/models"));
    }
    urls
}

/// `GET` each of `urls` until one answers with a listing this build can read.
///
/// A refusal is not the end of the walk: a base URL without `/v1` answers 404 at
/// `<base>/models` on an OpenAI-compatible gateway, and that 404 is exactly what
/// the second URL is for. Only when every URL has had its turn does the caller
/// get a line, and that line names what each of them said.
pub(crate) async fn fetch_model_ids(
    urls: &[String],
    api_key: &str,
    lang: Lang,
) -> Result<Vec<(String, Option<u32>)>, String> {
    let client = reqwest::Client::new();
    let mut refusals: Vec<String> = Vec::new();
    for url in urls {
        let mut request = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if !api_key.is_empty() {
            request = request.bearer_auth(api_key);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                refusals.push(format!("{url}: {error}"));
                continue;
            }
        };
        if !response.status().is_success() {
            refusals.push(
                lang::listing::http_status(lang)
                    .replace("{url}", url)
                    .replace("{status}", &response.status().to_string()),
            );
            continue;
        }
        match response.text().await {
            Ok(body) => match parse_models(&body, lang) {
                Ok(ids) => return Ok(ids),
                Err(why) => refusals.push(format!("{url}: {why}")),
            },
            Err(error) => refusals.push(format!("{url}: {error}")),
        }
    }
    Err(lang::listing::failed(lang).replace("{refusals}", &refusals.join(" · ")))
}

/// The model ids a `/models` body lists, each with the window it states.
///
/// The shape is the OpenAI-compatible one — `{"data": [{"id": ...}]}` — and the
/// window is `context_length` where OpenRouter states it and `max_context_length`
/// where others do, as a number or as a numeric string. Everything else is
/// skipped rather than refused: an entry with no id names no model, a body with
/// no `data` array is not a listing at all, and a body that is not JSON is a
/// proxy's error page. The caller turns all three into the one line it prints.
pub(crate) fn parse_models(body: &str, lang: Lang) -> Result<Vec<(String, Option<u32>)>, String> {
    let listing: serde_json::Value = serde_json::from_str(body).map_err(|error| {
        lang::listing::body_not_json(lang).replace("{error}", &error.to_string())
    })?;
    let data = listing
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| lang::listing::not_a_listing(lang).to_string())?;
    let mut ids: Vec<(String, Option<u32>)> = Vec::new();
    for entry in data {
        let Some(id) = entry
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        // The same id twice is one row: a reader choosing between two identical
        // rows is being asked a question with one answer.
        if ids.iter().any(|(seen, _)| seen == id) {
            continue;
        }
        ids.push((id.to_string(), entry_window(entry)));
    }
    Ok(ids)
}

/// The window one listing entry states, from either of the two names vendors use
/// for it, in the order tried so the more specific one wins.
fn entry_window(entry: &serde_json::Value) -> Option<u32> {
    ["context_length", "max_context_length"]
        .iter()
        .find_map(|field| entry.get(*field).and_then(window_number))
}

/// A window a listing states, as a `u32`, and `None` for anything that is not one
/// — a count of zero is not a window, and a number too large for a `u32` is not
/// one either.
fn window_number(value: &serde_json::Value) -> Option<u32> {
    let tokens = match value {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }?;
    u32::try_from(tokens).ok().filter(|tokens| *tokens > 0)
}
