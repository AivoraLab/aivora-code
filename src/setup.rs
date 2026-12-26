use super::*;

/// Endpoints the wizard's first step offers, in the order it shows them.
///
/// The table exists because a base URL is the one thing a reader cannot be
/// expected to know by heart, and every row is decided the same way: an
/// OpenAI-compatible endpoint (the only protocol this build speaks), the id a
/// `--provider` flag will select it by, and whether a key is needed at all. That
/// last field is what step 3 reads to allow an empty key: a local server answers
/// without one, and a file that named a variable for it would send an empty
/// bearer to a machine that never asked.
#[derive(Debug)]
pub(crate) struct Preset {
    /// The profile id this row is written under, so `--provider <id>` selects
    /// it later.
    pub(crate) id: &'static str,
    /// What the row is called on screen.
    pub(crate) label: &'static str,
    /// The endpoint step 2 offers as the default answer for this row.
    pub(crate) base_url: &'static str,
    /// Whether an endpoint at this base URL needs a key.
    pub(crate) needs_key: bool,
}

/// The one line saying what a row is, so the choice is not made on a name alone.
///
/// The words live in `lang::setup::preset`, because they are a sentence rather
/// than data: a table can hold an id and a URL in one language, and this is not
/// one of those.
fn preset_note(lang: Lang, index: usize) -> &'static str {
    lang::setup::preset::note(lang, index)
}

pub(crate) const PRESETS: &[Preset] = &[
    Preset {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        needs_key: true,
    },
    Preset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        needs_key: true,
    },
    Preset {
        id: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        needs_key: true,
    },
    Preset {
        id: "local",
        label: "Local machine",
        base_url: "http://localhost:1234/v1",
        needs_key: false,
    },
];

/// What a row is called on screen: a product's own name, or the word for the row
/// that is not a product.
fn preset_label(lang: Lang, preset: &Preset) -> &'static str {
    match preset.id {
        "local" => lang::setup::preset::local_label(lang),
        _ => preset.label,
    }
}

/// The variable name a profile without one falls back to.
///
/// Written here rather than reached for, because it is the shape of the file
/// being written: a profile that states no variable is read as naming this one,
/// and the wizard should say the same word the run will, instead of leaving the
/// reader to find out from a "missing API key" line. It is the same literal the
/// config crate's default spells, and a key-needing endpoint saved without a name
/// would otherwise have no name at all.
const DEFAULT_API_KEY_ENV: &str = "AIVORA_API_KEY";

/// What the steps collected, before any of it is a profile.
///
/// The answers and nothing else: turning them into a profile is a function a
/// test can call, which is why the questions live at the bottom of this file and
/// the decisions live here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Answers {
    /// Which row of [`PRESETS`] step 1 chose; `PRESETS.len()` is the custom
    /// endpoint past the table.
    pub(crate) preset: usize,
    /// What step 2 typed. Empty means "the base URL of the row chosen".
    pub(crate) base_url: String,
    /// The variable step 3 chose to name, when it chose to name one.
    pub(crate) api_key_env: String,
    /// The key step 3 took, when it chose to keep the key in the file.
    pub(crate) api_key: String,
    /// The model step 4 settled on: an id the listing offered or a typed one.
    pub(crate) model: String,
    /// Step 5's window, already parsed. `None` writes no key at all.
    pub(crate) context: Option<u32>,
    /// Step 5's answer cap, already parsed. `None` writes no key at all, and the
    /// endpoint decides how much one answer may hold.
    pub(crate) output: Option<u32>,
}

/// The preset `index` names, and `None` for the custom row past the table.
pub(crate) fn preset_at(index: usize) -> Option<&'static Preset> {
    PRESETS.get(index)
}

/// Whether this run should open the wizard on its own.
///
/// A first run has a config file with nothing in it, and every surface would then
/// report a missing endpoint — a sentence about a file the reader has not been
/// shown how to write. So the wizard opens exactly where the run can ask: a
/// screen and a keyboard (`stdin_is_terminal`), no `--print` (a script answers
/// nothing), nothing configured yet, and neither a base URL nor a key already
/// given — those two flags are read from the environment as well, so a run that
/// names its endpoint either way has said what the wizard would ask, and asking
/// it again would be ignoring the answer.
///
/// A subcommand is the other thing that answers for itself: `aivora setup` is the
/// wizard asked for by name.
///
/// Pure on purpose: a decision a test can make without a terminal.
pub(crate) fn should_run(args: &Args, cfg: &AivoraConfig, stdin_is_terminal: bool) -> bool {
    args.command.is_none()
        && args.print.is_none()
        && stdin_is_terminal
        && cfg.models().is_empty()
        && args.base_url.is_none()
        && args.api_key.is_none()
}

/// Refuse the wizard where it has nothing to ask on.
///
/// `aivora setup` is questions and a keyboard: print mode has already claimed
/// stdout for its result object, and a redirected stdin has nobody at it. Both
/// refusals name the command, because the reader who asked for the wizard wants
/// the wizard, not a paragraph about terminals — and both point at the way round
/// the refusal, which is a terminal to run it in, or the config file written by
/// hand.
pub(crate) fn check_terminal(
    print: bool,
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    lang: Lang,
) -> Result<()> {
    if print {
        return Err(exit_error(2, lang::setup::refused_print(lang)));
    }
    if !stdin_is_terminal || !stdout_is_terminal {
        return Err(exit_error(
            2,
            lang::setup::refused_redirected(lang)
                .replace("{path}", &config_path().display().to_string()),
        ));
    }
    Ok(())
}

/// The endpoint the answers describe: what step 2 typed, else the row's own.
fn endpoint_of(answers: &Answers) -> String {
    let typed = answers.base_url.trim();
    if !typed.is_empty() {
        return typed.to_string();
    }
    preset_at(answers.preset)
        .map(|preset| preset.base_url.to_string())
        .unwrap_or_default()
}

/// An id for an endpoint no row of the table names.
///
/// A custom base URL has no name of its own, and the id is a file key the reader
/// will see and can change later, so one is derived from the host rather than
/// asked for: `https://api.example.com/v1` is `example`, a bare
/// `http://192.168.1.5:8080/v1` is `192-168-1-5`, and a host that yields nothing
/// readable ends up as `custom`. The last label before the public one is the
/// word a person recognises; the whole host is the only thing an address has.
fn custom_id(base_url: &str) -> String {
    let host = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest);
    let host = host.split(['/', '?', '#']).next().unwrap_or_default();
    // Credentials in a URL come before the host and are never part of the id.
    let host = host.rsplit_once('@').map_or(host, |(_, rest)| rest);
    let host = host.split(':').next().unwrap_or_default();
    let labels: Vec<&str> = host.split('.').filter(|label| !label.is_empty()).collect();
    let numeric = labels
        .iter()
        .all(|label| label.chars().all(|ch| ch.is_ascii_digit()));
    let stem = if numeric {
        host.replace('.', "-")
    } else {
        match labels.len() {
            0 => String::new(),
            1 => labels[0].to_string(),
            count => labels[count - 2].to_string(),
        }
    };
    // The id is a TOML table key and a flag argument at once: anything that is
    // neither a letter, a digit nor a hyphen would have to be quoted in one and
    // escaped in the other.
    let id: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let id = id.trim_matches('-').to_string();
    if id.is_empty() {
        "custom".to_string()
    } else {
        id
    }
}

/// Turn the answers into the id and the profile that are written.
///
/// Pure: no file, no terminal, no clock. The decisions here are the ones a test
/// should be able to read off — which base URL wins, which id the profile is
/// saved under, and which of the two key fields carries the key.
pub(crate) fn profile_from(answers: &Answers) -> (String, ProviderProfile) {
    let base_url = endpoint_of(answers);
    let preset = preset_at(answers.preset);
    let id = match preset {
        Some(preset) => preset.id.to_string(),
        None => custom_id(&base_url),
    };
    let api_key = answers.api_key.trim().to_string();
    let mut api_key_env = answers.api_key_env.trim().to_string();
    // One of the two, never both: `api_key_for` reads the named variable first
    // and falls back to the key in the file, so a profile that carried both would
    // have a key that is silently never read.
    if !api_key.is_empty() {
        api_key_env = String::new();
    }
    // An endpoint that wants a key and was given neither still gets a name, so
    // the run says "set AIVORA_API_KEY" — something to do — instead of refusing a
    // profile with no key and no way to find one. An endpoint that needs none
    // keeps the empty name, which is the file saying exactly that.
    if api_key.is_empty() && api_key_env.is_empty() && preset.is_some_and(|preset| preset.needs_key)
    {
        api_key_env = DEFAULT_API_KEY_ENV.to_string();
    }
    let profile = ProviderProfile {
        // The table key, so an edit cannot rename the profile it is editing.
        id: id.clone(),
        base_url,
        api_key_env,
        api_key,
        model: answers.model.trim().to_string(),
        context_limit: answers.context,
        max_output_tokens: answers.output,
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    };
    (id, profile)
}

/// Write `profile` under `id`: a new profile the first time, an edit the second.
///
/// Both calls are the config crate's own writers — the file is read, one table is
/// changed, and a sibling temporary file is renamed over it with the old
/// permissions kept — so nothing here opens the file itself. `add_profile`
/// refuses an id the file already holds, and that refusal is also the answer to
/// "is this profile already there"; an existing profile is the one case the first
/// call cannot write, so the second call is its fallback.
pub(crate) fn save(config_path: &Path, id: &str, profile: &ProviderProfile) -> Result<()> {
    match add_profile(config_path, id, profile) {
        Ok(()) => Ok(()),
        // The add's error is the one reported when the edit fails too: both calls
        // read the same file first, so whatever stopped them — a syntax error, a
        // permission, a `providers` that is not a table — is said by the call that
        // tried to write the profile from nothing, and saying it twice would only
        // bury it.
        Err(already) => update_profile(config_path, id, profile).map_err(|_| already),
    }
}

/// The ids `base_url` lists, each with the window it states, or the one line that
/// says why there are none.
pub(crate) type ModelListing<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Vec<(String, Option<u32>)>, String>> + Send + 'a>,
>;

/// Where step 4's list of models comes from.
///
/// A trait rather than a call, so the step can be driven with an answer that did
/// not come from the network: a run hands over [`Endpoints`], and a test hands
/// over a canned listing. Nothing in the wizard opens a socket by itself, which
/// is the property that keeps the tests off the network.
pub(crate) trait ModelSource {
    fn list<'a>(&'a self, base_url: &'a str, api_key: &'a str, lang: Lang) -> ModelListing<'a>;
}

/// The endpoint's own `/models` listing.
///
/// The same walk the model panel makes — both URLs it tries, the context window
/// each entry states, and the same eight second ceiling — because a wizard that
/// gave up sooner than the panel would report an endpoint as unlisted while the
/// panel was still waiting for it.
pub(crate) struct Endpoints;

impl ModelSource for Endpoints {
    fn list<'a>(&'a self, base_url: &'a str, api_key: &'a str, lang: Lang) -> ModelListing<'a> {
        Box::pin(async move {
            let urls = models_urls(base_url);
            if urls.is_empty() {
                return Err(lang::setup::no_base_url(lang).to_string());
            }
            match tokio::time::timeout(MODELS_FETCH_TIMEOUT, fetch_model_ids(&urls, api_key, lang))
                .await
            {
                Ok(answer) => answer,
                Err(_) => Err(lang::listing::timeout(lang)
                    .replace("{seconds}", &MODELS_FETCH_TIMEOUT.as_secs().to_string())),
            }
        })
    }
}

/// What step 4 does with whatever came back.
///
/// The one rule that keeps the wizard alive: a listing that failed, timed out or
/// came back empty is not an error to stop on, it is the reason the step offers
/// to take a model id by hand. The returned line is what the reader is shown
/// before the question — the endpoint's own words when it gave any, so a 401 and
/// a timeout are told apart.
pub(crate) fn model_choices(
    listing: Result<Vec<(String, Option<u32>)>, String>,
    lang: Lang,
) -> (Vec<(String, Option<u32>)>, Option<String>) {
    match listing {
        Ok(ids) if !ids.is_empty() => (ids, None),
        Ok(_) => (
            Vec::new(),
            Some(lang::setup::empty_listing(lang).to_string()),
        ),
        Err(why) => (
            Vec::new(),
            Some(format!("{why}{}", lang::setup::type_model_id(lang))),
        ),
    }
}

/// Run the seven steps, write the profile and the settings they describe, and say
/// where the profile went.
///
/// Returns the key this process should run with, when step 3 named a variable
/// that is not set here and the reader pasted one for the run: that key is not in
/// the file and not in the environment, so the caller is the only one that can
/// carry it to the provider.
pub(crate) async fn run_wizard(
    cfg: &AivoraConfig,
    source: &dyn ModelSource,
) -> Result<Option<String>> {
    // Step 1, and the only question that cannot wait for an answer to itself: the
    // rest of the wizard is written in whatever this one decides, so it asks in
    // both languages at once and takes English for an Enter.
    let path = config_path();
    let lang = ask_language(&path)?;
    println!("{}", lang::setup::heading(lang));
    println!("{}\n", lang::setup::intro(lang));

    // 2. Which endpoint, from the table or a custom one.
    let preset = ask_preset(lang)?;
    // 3. The URL, defaulted to the row's own.
    let base_url = ask_base_url(preset, lang)?;
    // 4. The key: the name of a variable, or the key itself.
    let (api_key_env, api_key, run_key) = ask_key(preset, lang)?;
    let mut answers = Answers {
        preset,
        base_url,
        api_key_env,
        api_key,
        ..Answers::default()
    };
    // 5. The model, asked with the key the run will use rather than a second
    // guess at where it comes from.
    let key = listing_key(cfg, &answers, &run_key);
    let (model, stated) = ask_model(source, &answers.base_url, &key, lang).await?;
    answers.model = model;
    // 6. The window and the answer cap, with what the endpoint stated as a hint
    // rather than as a value: a number the reader did not type must not end up in
    // the file.
    answers.context = ask_context(stated, lang)?;
    answers.output = ask_output_tokens(lang)?;
    // 7. Whether this installation keeps itself current. Asked last because it is
    // the only question here that is about the program rather than about the
    // endpoint, and written at once: it decides what every later start does, and a
    // wizard abandoned on the next line has still answered it.
    ask_auto_update(&path, lang)?;

    let (id, profile) = profile_from(&answers);
    save(&path, &id, &profile)?;
    println!(
        "{}",
        lang::setup::saved(lang)
            .replace("{id}", &id)
            .replace("{model}", &profile.model)
            .replace("{path}", &path.display().to_string())
    );
    Ok((!run_key.is_empty()).then_some(run_key))
}

/// Step 1: the language, written down before anything is asked in it.
///
/// The answer is saved at once rather than at the end, so a wizard abandoned at
/// step 3 still leaves the reader with the language they chose. English is the
/// default because it is the default everywhere else: an Enter here has to mean
/// what an absent key means in the file.
fn ask_language(path: &Path) -> Result<Lang> {
    loop {
        let typed = read_line(lang::setup::LANGUAGE)?;
        if let Some(lang) = language_from(path, &typed)? {
            return Ok(lang);
        }
    }
}

/// The decision behind step 1, apart from the keyboard: the word that was typed,
/// or `None` for one that is not a language and asks again.
///
/// English is the default because it is the default everywhere else: an Enter
/// here has to mean what an absent key means in the file. The answer is written
/// at once rather than at the end of the wizard, so a run abandoned at step 3
/// still leaves the reader with the language they chose.
pub(crate) fn language_from(path: &Path, typed: &str) -> Result<Option<Lang>> {
    let typed = typed.trim();
    let lang = if typed.is_empty() {
        Lang::En
    } else {
        match Lang::parse(typed) {
            Some(lang) => lang,
            None => return Ok(None),
        }
    };
    aivora_config::set_language(path, config_language(lang))
        .with_context(|| format!("write language into {}", path.display()))?;
    Ok(Some(lang))
}

/// The decision behind step 7, apart from the keyboard: the answer that was typed,
/// or `None` for one that is neither and asks again.
///
/// Written at once, like the language and for the same reason: the key decides what
/// every later start does, and a wizard abandoned right after this answer has still
/// answered it. Enter is `true` because an absent key in the file means the same
/// thing — a wizard whose default disagreed with the loader's would be writing the
/// opposite of what its own question says.
pub(crate) fn auto_update_from(path: &Path, typed: &str) -> Result<Option<bool>> {
    let Some(on) = yes_answer(typed) else {
        return Ok(None);
    };
    aivora_config::set_auto_update(path, on)
        .with_context(|| format!("write auto_update into {}", path.display()))?;
    Ok(Some(on))
}

/// The key step 4's fetch goes out with.
///
/// Resolved by the config crate's own rule — the variable the profile names when
/// it is set, else the key in the file — so the listing and the run that follows
/// it cannot disagree about where a key comes from. A key pasted for this run
/// wins over both, because it is the one the reader just typed; an endpoint that
/// needs no key resolves to nothing, and the fetch goes out without one.
fn listing_key(cfg: &AivoraConfig, answers: &Answers, run_key: &str) -> String {
    if !run_key.is_empty() {
        return run_key.to_string();
    }
    let (_, profile) = profile_from(answers);
    cfg.api_key_for(Some(&profile)).unwrap_or_default()
}

// ---------------------------------------------------------------------
// The questions
//
// Everything below is terminal I/O, and only the wizard's own entry points call
// it: the decisions above are testable without a keyboard, and a test never
// reaches a prompt.
// ---------------------------------------------------------------------

/// Step 1: which row, or a custom endpoint past the table.
///
/// The first row is the default answer, because the question is a choice between
/// endpoints a reader has usually already decided about, and Enter should not
/// demand a number for the most common one.
fn ask_preset(lang: Lang) -> Result<usize> {
    let last = PRESETS.len() + 1;
    println!("{}", lang::setup::ask_providers(lang));
    for (index, preset) in PRESETS.iter().enumerate() {
        println!(
            "  {}. {:<12} {} — {}",
            index + 1,
            preset_label(lang, preset),
            preset.base_url,
            preset_note(lang, index)
        );
    }
    println!("  {last}. {}", lang::setup::custom_row(lang));
    loop {
        let prompt = lang::setup::choose_number(lang).replace("{last}", &last.to_string());
        let typed = read_line(&prompt)?;
        let typed = typed.trim();
        if typed.is_empty() {
            return Ok(0);
        }
        match typed.parse::<usize>() {
            Ok(choice) if (1..=last).contains(&choice) => return Ok(choice - 1),
            _ => println!(
                "{}",
                lang::setup::out_of_range(lang).replace("{last}", &last.to_string())
            ),
        }
    }
}

/// Step 2: the base URL.
///
/// The row's own URL is the default and a custom row has none, so the question
/// repeats until there is something to save: an endpoint is the one thing the
/// wizard cannot guess, and a profile written without one is a config file the
/// loader refuses.
fn ask_base_url(preset: usize, lang: Lang) -> Result<String> {
    let default = preset_at(preset).map_or("", |preset| preset.base_url);
    loop {
        let prompt = if default.is_empty() {
            lang::setup::base_url(lang).to_string()
        } else {
            lang::setup::base_url_default(lang).replace("{default}", default)
        };
        let typed = read_line(&prompt)?;
        let typed = typed.trim();
        let url = if typed.is_empty() { default } else { typed };
        if url.is_empty() {
            println!("{}", lang::setup::url_needed(lang));
            continue;
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            println!("{}", lang::setup::url_scheme(lang));
            continue;
        }
        return Ok(url.to_string());
    }
}

/// Step 3: the key, where it is kept, and whether this run already has one.
///
/// Two answers because they are two different promises: the name of a variable is
/// a line in the file that says where the key lives and leaves the key out of the
/// file entirely, while the key itself is one the config layer writes into a file
/// only its owner can read (`0600` on Unix). The empty answer is the third case
/// and exists for the endpoint that needs no key at all.
///
/// Returns `(api_key_env, api_key, run_key)`, where `run_key` is a key pasted only
/// for this process — the named variable being unset is the one situation where
/// the wizard's own next step would otherwise go out without a key.
fn ask_key(preset: usize, lang: Lang) -> Result<(String, String, String)> {
    let needs_key = preset_at(preset).is_none_or(|preset| preset.needs_key);
    println!("{}", lang::setup::key_heading(lang));
    if !needs_key {
        println!("{}", lang::setup::key_optional(lang));
    }
    loop {
        let choice = read_line(lang::setup::key_choice(lang))?;
        match choice.trim().to_ascii_lowercase().as_str() {
            "" | "a" => {
                let typed = read_line(lang::setup::key_env_name(lang))?;
                let name = if typed.trim().is_empty() {
                    DEFAULT_API_KEY_ENV.to_string()
                } else {
                    typed.trim().to_string()
                };
                // A pasted key at this question is the mistake worth catching
                // here rather than in the file: the loader refuses the whole
                // config for it, and losing five answers to a file that cannot be
                // read back is the worse way to learn it.
                if !env_name_shape(&name) {
                    println!("{}", lang::setup::key_env_shape(lang));
                    continue;
                }
                // The variable is this process's only way to a key the file does
                // not hold, so an unset one is said out loud — and worth one
                // optional question, since a key typed here is the difference
                // between a configured run and a run that stops on 401.
                let mut run_key = String::new();
                if std::env::var(&name).map_or(true, |value| value.is_empty()) {
                    println!(
                        "{}",
                        lang::setup::key_env_unset(lang).replace("{name}", &name)
                    );
                    let pasted = read_secret(lang::setup::key_paste_once(lang), lang)?;
                    run_key = pasted.trim().to_string();
                }
                return Ok((name, String::new(), run_key));
            }
            "b" => {
                let key = read_secret(lang::setup::key_paste(lang), lang)?;
                let key = key.trim().to_string();
                if key.is_empty() && needs_key {
                    println!("{}", lang::setup::key_needed(lang));
                    continue;
                }
                return Ok((String::new(), key, String::new()));
            }
            _ => println!("{}", lang::setup::key_choice_shape(lang)),
        }
    }
}

/// Whether `name` can be the name of an environment variable.
///
/// The loader's rule written a second time, and only to be able to repeat a
/// question: the loader's own refusal is a whole-file error, which is the right
/// answer for a file being read and the wrong one for a question being answered —
/// by the time it is raised, the four answers before this one are gone. Its shape
/// is what is restated: ASCII letters, digits and underscores, not starting with a
/// digit.
fn env_name_shape(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Step 4: the model, from the endpoint's list where it has one.
///
/// A model id is required, because a run without one is a usage error a few lines
/// after this returns, and this is the only place that can ask for it. A number
/// is a row of the list and anything else is the id itself, so an endpoint that
/// has no `/models` and a model called `1` both work.
///
/// Returns the id and the window the chosen row stated, which step 5 shows as a
/// hint: the endpoint said it, not the reader.
async fn ask_model(
    source: &dyn ModelSource,
    base_url: &str,
    api_key: &str,
    lang: Lang,
) -> Result<(String, Option<u32>)> {
    let (ids, note) = if ask_yes(lang::setup::ask_models(lang), lang)? {
        println!(
            "{}",
            lang::setup::asking(lang).replace("{base_url}", base_url)
        );
        model_choices(source.list(base_url, api_key, lang).await, lang)
    } else {
        (
            Vec::new(),
            Some(lang::setup::skipped_listing(lang).to_string()),
        )
    };
    if let Some(note) = &note {
        println!("{note}");
    }
    for (index, (id, window)) in ids.iter().enumerate() {
        match window {
            Some(window) => println!("  {}. {id} ({window} token)", index + 1),
            None => println!("  {}. {id}", index + 1),
        }
    }
    loop {
        let typed = read_line(lang::setup::model_prompt(lang))?;
        let typed = typed.trim();
        if let Ok(choice) = typed.parse::<usize>() {
            if let Some((id, window)) = choice.checked_sub(1).and_then(|row| ids.get(row)) {
                return Ok((id.clone(), *window));
            }
        }
        if !typed.is_empty() {
            return Ok((typed.to_string(), None));
        }
        println!("{}", lang::setup::model_needed(lang));
    }
}

/// Step 5: the window, typed the way a person says it (`128k`, `200000`, `1m`).
///
/// Empty is `None`, which writes no key at all: a profile that states nothing is
/// sized from the endpoint, that is the documented default, and a wizard that
/// wrote a number back would freeze today's answer into the file. The parse is
/// the config crate's — the same function the panel's field uses — so the two
/// cannot accept different shapes.
fn ask_context(stated: Option<u32>, lang: Lang) -> Result<Option<u32>> {
    loop {
        let prompt = match stated {
            Some(window) => {
                lang::setup::context_prompt_stated(lang).replace("{window}", &window.to_string())
            }
            None => lang::setup::context_prompt(lang).to_string(),
        };
        let typed = read_line(&prompt)?;
        match parse_context_window(&typed) {
            Ok(window) => return Ok(window),
            // The crate's message already says what shape it wanted and what it
            // got, so the step repeats the question rather than inventing a second
            // sentence about the same mistake.
            Err(error) => println!("{error:#}"),
        }
    }
}

/// The other half of step 5: how much one answer may hold.
///
/// Asked in the same shorthand as the window — `20k`, `8192` — because it is the
/// same kind of number, and parsed by the same crate (`parse_token_count` under
/// `parse_output_tokens`) so the two fields cannot accept different shapes. Empty
/// is `None`, which writes no key: an answer cap nobody typed would be the wizard
/// bounding the endpoint on the reader's behalf, and the endpoint's own default is
/// the only number here that is not a guess.
///
/// No floor is offered or enforced: a window below the compaction floor is a
/// broken run, while a cap of 512 tokens is a short answer and a perfectly good
/// setting.
fn ask_output_tokens(lang: Lang) -> Result<Option<u32>> {
    loop {
        let typed = read_line(lang::setup::output_prompt(lang))?;
        // Named in full rather than imported: this file reaches the window's
        // parser through the crate-root glob, and the answer cap's parser is not
        // in that import list.
        match aivora_config::parse_output_tokens(&typed) {
            Ok(tokens) => return Ok(tokens),
            // The crate's message already says what it wanted and what it got,
            // so the step asks again instead of inventing a second sentence.
            Err(error) => println!("{error:#}"),
        }
    }
}

/// Ask a yes/no question, with `y` as the answer and Enter as the default.
fn ask_yes(prompt: &str, lang: Lang) -> Result<bool> {
    loop {
        let typed = read_line(prompt)?;
        match yes_answer(&typed) {
            Some(answer) => return Ok(answer),
            None => println!("{}", lang::setup::yes_or_no(lang)),
        }
    }
}

/// The answer a yes/no question was given, or `None` for a word that is neither.
///
/// One set of words for both yes/no questions in the wizard — the model listing and
/// auto-update — so the words a reader learned at one of them are accepted at the
/// other. Empty is the default, and the default of both questions is `true`, which is
/// why the empty answer is in the first arm rather than beside the caller that shows
/// the prompt.
pub(crate) fn yes_answer(typed: &str) -> Option<bool> {
    match typed.trim().to_ascii_lowercase().as_str() {
        "" | "y" | "yes" | "c" | "có" => Some(true),
        "n" | "no" | "không" => Some(false),
        _ => None,
    }
}

/// Step 7: whether this installation keeps itself current.
///
/// The question repeats rather than picking an answer for a word it does not know:
/// the key it writes decides what every later start does, and a guess here would be
/// a setting nobody chose. The decision itself is [`auto_update_from`], so what is
/// written is testable without a keyboard.
fn ask_auto_update(path: &Path, lang: Lang) -> Result<()> {
    println!("{}", lang::setup::auto_update_note(lang));
    loop {
        let typed = read_line(lang::setup::auto_update_prompt(lang))?;
        if auto_update_from(path, &typed)?.is_some() {
            return Ok(());
        }
        println!("{}", lang::setup::yes_or_no(lang));
    }
}

/// Ask one question and read the answer the terminal echoes back.
fn read_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        // End of input is not an answer: a wizard that read it as "the default"
        // would write a profile nobody described.
        return Err(exit_error(2, lang::setup::end_of_input(Lang::En)));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Ask one question and read the answer without the terminal echoing it.
///
/// The echo is the terminal's, so the terminal is what gets told: raw mode is what
/// turns it off, and it comes from the console crate the full-screen surface
/// already drives, one frame earlier. Each accepted character is answered with a
/// `*`, so the reader can see that something arrived while nothing of the key
/// itself reaches the screen. Esc empties the answer and ends it, which is how a
/// pasted value is taken back, and Ctrl+C cancels the wizard.
///
/// Where raw mode is refused — a console that is a terminal but will not give up
/// its mode — the key is still read, by the same line reader the other questions
/// use, after one warning on stderr saying it will appear on screen. Stopping
/// there would leave a machine that can be configured unconfigured; a key typed in
/// the open is at least a decision the reader made after being told.
fn read_secret(prompt: &str, lang: Lang) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let Some(_raw) = RawMode::on() else {
        eprintln!("{}", lang::setup::no_raw_mode(lang));
        return read_line("");
    };
    let mut typed = String::new();
    loop {
        let crossterm::event::Event::Key(key) = crossterm::event::read()? else {
            // A resize or a mouse report is not a character: the answer is
            // whatever was typed, and drawing it is the surface's business.
            continue;
        };
        // A key event has a press and a release on some consoles; only the press
        // is a character, and counting both would double every letter.
        if key.kind != crossterm::event::KeyEventKind::Press {
            continue;
        }
        match key.code {
            crossterm::event::KeyCode::Enter => break,
            crossterm::event::KeyCode::Backspace => {
                if typed.pop().is_some() {
                    print!("\u{8} \u{8}");
                    std::io::stdout().flush()?;
                }
            }
            crossterm::event::KeyCode::Esc => {
                typed.clear();
                break;
            }
            crossterm::event::KeyCode::Char('c')
                if key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                return Err(exit_error(130, lang::setup::cancelled(lang)));
            }
            crossterm::event::KeyCode::Char(ch) => {
                typed.push(ch);
                print!("*");
                std::io::stdout().flush()?;
            }
            _ => {}
        }
    }
    println!();
    Ok(typed)
}

/// Raw mode for as long as this value lives.
///
/// A guard rather than a call after the read: every way out of [`read_secret`] —
/// Enter, Esc, a Ctrl+C, an error from the console — has to put the terminal back,
/// and the one path that forgets leaves the next prompt reading keys the console
/// was still supposed to be echoing.
struct RawMode;

impl RawMode {
    fn on() -> Option<Self> {
        crossterm::terminal::enable_raw_mode().ok().map(|()| Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}
