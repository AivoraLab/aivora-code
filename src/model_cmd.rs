use super::*;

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
            match setup
                .cfg
                .models()
                .into_iter()
                .find(|entry| entry.id == chosen)
            {
                Some(entry) => {
                    // The session moves first: a config the panel cannot write
                    // must not leave the reader with neither the write nor the
                    // model they asked to run.
                    let applied = backend.set_model(&entry.model);
                    backend.set_reasoning_effort(thinking.as_config());
                    let sized = session_window(args, &setup.cfg, entry.context, &entry.model);
                    backend.set_context_window(Some(sized));
                    window = Some(sized);
                    setup.profile = chosen.clone();
                    setup.model = entry.model.clone();
                    setup.reasoning_effort = thinking.as_config().to_string();
                    setup.context_window = Some(sized);
                    if applied {
                        // The name on the composer's border follows the change,
                        // and it is the binary that says which model the next
                        // turn will send.
                        let _ = event_tx.send(aivora_tui::UiEvent::Model(entry.model.clone()));
                    }
                    note = Some(
                        match (
                            applied,
                            save_applied(&path, &chosen, &entry.model, thinking, save),
                        ) {
                            (true, Ok(())) if save => format!(
                                "{chosen}: {} · thinking {} · đã lưu vào {}",
                                shown_model(&entry.model),
                                thinking_word(thinking),
                                path.display()
                            ),
                            (true, Ok(())) => format!(
                                "{chosen}: {} · thinking {} · chỉ phiên này",
                                shown_model(&entry.model),
                                thinking_word(thinking)
                            ),
                            // A turn owns the agent, so the next one is the first
                            // this can reach; saying so is better than a panel that
                            // looks like it took.
                            (false, Ok(())) if save => format!(
                                "{chosen}: đã lưu vào {} · lượt đang chạy giữ model cũ",
                                path.display()
                            ),
                            (false, Ok(())) => {
                                format!("{chosen}: lượt đang chạy nên chưa đổi được model")
                            }
                            (true, Err(error)) => {
                                format!("đang chạy {chosen}, nhưng chưa ghi được config: {error:#}")
                            }
                            (false, Err(error)) => format!("chưa đổi được: {error:#}"),
                        },
                    );
                }
                None => note = Some(format!("không có profile {chosen:?} trong config")),
            }
        }
        aivora_tui::UiRequest::SetContext {
            id: chosen,
            window: typed,
        } => {
            id = chosen.clone();
            match window_size(typed) {
                Ok(size) => match set_context_window(&path, &chosen, size) {
                    Ok(()) => {
                        let word = match size {
                            Some(tokens) => tokens.to_string(),
                            None => "bỏ override".to_string(),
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
                            note =
                                Some(format!("ctx {chosen}: {word} · dùng khi chọn profile này"));
                        }
                    }
                    Err(error) => note = Some(format!("{error:#}")),
                },
                Err(why) => note = Some(why),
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
            thinking,
        } => {
            id = wanted.clone();
            note = Some(match window_size(context) {
                Ok(context_limit) => {
                    let profile = ProviderProfile {
                        id: wanted.clone(),
                        base_url,
                        api_key_env,
                        // The form asks for the name of the variable holding the
                        // key, never for the key: it is not typed into a screen.
                        api_key: String::new(),
                        model: model.clone(),
                        context_limit,
                        referer: String::new(),
                        title: String::new(),
                        reasoning_effort: thinking.as_config().to_string(),
                    };
                    match add_profile(&path, &wanted, &profile) {
                        Ok(()) => format!("đã thêm {wanted}: {model}"),
                        Err(error) => format!("{error:#}"),
                    }
                }
                Err(why) => why,
            });
        }
        aivora_tui::UiRequest::UpdateModel {
            id: wanted,
            original,
            model,
            base_url,
            api_key_env,
            context,
            thinking,
        } => {
            id = wanted.clone();
            let existing = profile_of(&setup.cfg, &original);
            note = Some(match window_size(context) {
                Ok(context_limit) => {
                    let profile = edited_profile(
                        existing.as_ref(),
                        &wanted,
                        &model,
                        &base_url,
                        &api_key_env,
                        context_limit,
                        thinking,
                    );
                    match update_profile(&path, &original, &profile) {
                        Ok(()) => {
                            // The row that was running is still running: the
                            // session's model, window and effort move with the
                            // write, because a panel that saved one thing and
                            // ran another would be describing two runs.
                            if original == setup.profile {
                                let applied = backend.set_model(&model);
                                backend.set_reasoning_effort(thinking.as_config());
                                let sized = session_window(args, &setup.cfg, context_limit, &model);
                                backend.set_context_window(Some(sized));
                                window = Some(sized);
                                setup.profile = wanted.clone();
                                setup.model = model.clone();
                                setup.reasoning_effort = thinking.as_config().to_string();
                                setup.context_window = Some(sized);
                                if applied {
                                    let _ =
                                        event_tx.send(aivora_tui::UiEvent::Model(model.clone()));
                                }
                            }
                            match original == wanted {
                                true => format!(
                                    "đã sửa {wanted}: {} · thinking {}",
                                    shown_model(&model),
                                    thinking_word(thinking)
                                ),
                                // The table moved, so the note says both names:
                                // the one the reader was looking at and the one
                                // the next list will show.
                                false => format!(
                                    "đã đổi tên {original} thành {wanted}: {}",
                                    shown_model(&model)
                                ),
                            }
                        }
                        Err(error) => format!("{error:#}"),
                    }
                }
                Err(why) => why,
            });
        }
        aivora_tui::UiRequest::DeleteModel { id: wanted } => {
            id = wanted.clone();
            note = Some(match delete_refusal(&setup.cfg, &setup.profile, &wanted) {
                Some(why) => why,
                None => match remove_profile(&path, &wanted) {
                    // The session keeps the model it is running: a profile is
                    // what the next run selects, and taking the row away is not a
                    // reason to change what is answering now.
                    Ok(()) if wanted == setup.profile => format!(
                        "đã xoá {wanted} · phiên này vẫn chạy {}",
                        shown_model(&setup.model)
                    ),
                    Ok(()) => format!("đã xoá {wanted}"),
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
/// it sends, the endpoint behind it, the variable its key comes from, its window,
/// and how much it thinks.
pub(crate) fn panel_model(entry: &ModelEntry, cfg: &AivoraConfig) -> model_panel::Model {
    model_panel::Model {
        id: entry.id.clone(),
        model: entry.model.clone(),
        base_url: base_url_of(cfg, &entry.id),
        api_key_env: api_key_env_of(cfg, &entry.id),
        // The panel's rows count in the same tokens the footer does; the config
        // stores a `u32` because a window larger than that is not a window.
        context: entry.context.map(u64::from),
        thinking: model_panel::Thinking::from_config(&entry.thinking),
    }
}

/// The profile an edit writes back: the six values the form holds, over the
/// profile the file already has.
///
/// The form shows six of the eight keys a profile may hold, and
/// [`update_profile`] writes the whole table — a key the profile leaves empty is
/// removed. So the three the form cannot show (`api_key`, `referer`, `title`) are
/// carried over from what the file holds: an edit that changed a model's name
/// must not silently drop the key it needs to reach the endpoint.
fn edited_profile(
    existing: Option<&ProviderProfile>,
    id: &str,
    model: &str,
    base_url: &str,
    api_key_env: &str,
    context_limit: Option<u32>,
    thinking: model_panel::Thinking,
) -> ProviderProfile {
    ProviderProfile {
        id: id.to_string(),
        base_url: base_url.to_string(),
        api_key_env: api_key_env.to_string(),
        api_key: existing.map(|p| p.api_key.clone()).unwrap_or_default(),
        model: model.to_string(),
        context_limit,
        referer: existing.map(|p| p.referer.clone()).unwrap_or_default(),
        title: existing.map(|p| p.title.clone()).unwrap_or_default(),
        reasoning_effort: thinking.as_config().to_string(),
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
    Some(if id == current {
        format!("không xoá được {id}: đây là model duy nhất đang chạy")
    } else {
        format!("không xoá được {id}: đây là model duy nhất trong config")
    })
}

/// The window this build would size `model` at with nothing else to go on.
fn fallback_window(model: &str) -> u32 {
    aivora_provider::resolve_context_window(model, None, None).0
}

/// A window the panel typed, as the config crate takes it: `None` for "drop the
/// override", and a refusal for a number no window can be.
pub(crate) fn window_size(typed: Option<u64>) -> Result<Option<u32>, String> {
    match typed {
        None => Ok(None),
        Some(tokens) => u32::try_from(tokens)
            .map(Some)
            .map_err(|_| format!("{tokens} token là nhiều hơn một context window có thể là")),
    }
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
fn shown_model(model: &str) -> &str {
    if model.is_empty() {
        "(endpoint chọn)"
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
        Err(error) => Some(format!("chưa đọc lại được config: {error:#}")),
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
    if urls.is_empty() {
        let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched {
            ids: Vec::new(),
            note: Some("chưa có base url: điền ô base url rồi bấm Ctrl+F lần nữa".to_string()),
        });
        return;
    }
    let api_key = match fetch_api_key(cfg, &api_key_env) {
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
            fetch_model_ids(&urls, &api_key),
        )
        .await
        {
            Err(_) => (
                Vec::new(),
                Some(format!(
                    "tải /models quá {}s không xong: endpoint không trả lời",
                    MODELS_FETCH_TIMEOUT.as_secs()
                )),
            ),
            Ok(Ok(ids)) if ids.is_empty() => (
                Vec::new(),
                Some("endpoint không liệt kê model nào".to_string()),
            ),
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
pub(crate) fn fetch_api_key(cfg: &AivoraConfig, api_key_env: &str) -> Result<String, String> {
    let name = api_key_env.trim();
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
            refusals.push(format!("{url} trả về HTTP {}", response.status()));
            continue;
        }
        match response.text().await {
            Ok(body) => match parse_models(&body) {
                Ok(ids) => return Ok(ids),
                Err(why) => refusals.push(format!("{url}: {why}")),
            },
            Err(error) => refusals.push(format!("{url}: {error}")),
        }
    }
    Err(format!("không tải được /models — {}", refusals.join(" · ")))
}

/// The model ids a `/models` body lists, each with the window it states.
///
/// The shape is the OpenAI-compatible one — `{"data": [{"id": ...}]}` — and the
/// window is `context_length` where OpenRouter states it and `max_context_length`
/// where others do, as a number or as a numeric string. Everything else is
/// skipped rather than refused: an entry with no id names no model, a body with
/// no `data` array is not a listing at all, and a body that is not JSON is a
/// proxy's error page. The caller turns all three into the one line it prints.
pub(crate) fn parse_models(body: &str) -> Result<Vec<(String, Option<u32>)>, String> {
    let listing: serde_json::Value =
        serde_json::from_str(body).map_err(|error| format!("body không phải JSON: {error}"))?;
    let data = listing
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "JSON không có mảng data: không phải một /models listing".to_string())?;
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
