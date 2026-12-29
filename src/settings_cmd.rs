//! `/settings`: the four choices this run keeps in its config file, as the dock
//! draws them and as both surfaces answer the command.
//!
//! The panel draws and asks; the file, the gate and the prompt are all here. One
//! verb, because every row is the same kind of thing — a key the reader chooses and
//! the file keeps:
//!
//! - the write happens first, so a change either reaches the file or says why not;
//! - what the session can take at once is taken at once. The language is the one
//!   `/lang` already moves, through [`aivora_tui::UiEvent::Language`]; the gate's
//!   posture goes through [`answer_mode`], which is the door `Shift+Tab`, `/plan` and
//!   the composer's own label leave by; the commit trailer rides in the system prompt,
//!   which is rebuilt from the config on disk and handed over by [`rebuild_prompt`] —
//!   or kept for the end of a running turn, the same wait a skill switch is;
//! - what a turn owns is not taken behind its back. `answer_mode` refuses while a turn
//!   holds the agent, and the word comes back to the caller so the loop can keep it
//!   for the end of that turn rather than dropping an ask the reader meant.
//!
//! Every answer ends the same way — the four values go back, then the one line about
//! what did not land — because a row that moved and a write that failed are two
//! different facts, and the row can only show the first.

use super::*;

/// The words this command says, in both languages.
///
/// They live here rather than in [`crate::lang`] beside the slash commands' own,
/// because every one of them is a sentence about a key this command just gained or
/// lost, and they are short enough to read beside the code that writes them.
mod words {
    use aivora_tui::lang::{Lang, Words};

    /// A write the config crate refused, with the key and the reason.
    const WRITE_REFUSED: Words = Words {
        en: "could not write {key} into the config file: {error}",
        vi: "không ghi được {key} vào tệp cấu hình: {error}",
    };
    /// A switch asked for with a word that is not one.
    const NOT_A_SWITCH: Words = Words {
        en: "{value} is not `on` or `off`, so nothing changed",
        vi: "{value} không phải `on` hay `off` nên không có gì thay đổi",
    };
    /// A language asked for with a word that is not one.
    const NOT_A_LANGUAGE: Words = Words {
        en: "{value} is not a language; `en` and `vi` are the two",
        vi: "{value} không phải một ngôn ngữ; `en` và `vi` là hai",
    };
    /// A key no row of the panel answers to.
    const NO_SUCH_KEY: Words = Words {
        en: "there is no setting called {key}",
        vi: "không có cài đặt nào tên {key}",
    };
    /// A posture the file took and the gate could not, because a turn owns it.
    const MODE_WAITING: Words = Words {
        en: "mode {mode} is written down; the gate takes it when this turn ends",
        vi: "đã ghi chế độ {mode}; cổng nhận khi lượt này xong",
    };

    pub(super) fn write_refused(lang: Lang, key: &str, error: &str) -> String {
        WRITE_REFUSED
            .of(lang)
            .replace("{key}", key)
            .replace("{error}", error)
    }

    pub(super) fn not_a_switch(lang: Lang, value: &str) -> String {
        NOT_A_SWITCH.of(lang).replace("{value}", value)
    }

    pub(super) fn not_a_language(lang: Lang, value: &str) -> String {
        NOT_A_LANGUAGE.of(lang).replace("{value}", value)
    }

    pub(super) fn no_such_key(lang: Lang, key: &str) -> String {
        NO_SUCH_KEY.of(lang).replace("{key}", key)
    }

    pub(super) fn mode_waiting(lang: Lang, mode: &str) -> String {
        MODE_WAITING.of(lang).replace("{mode}", mode)
    }
}

/// The four values the panel draws, read from the config this setup carries and from
/// the posture the gate is really in.
///
/// The posture is the session's rather than the file's, because that is the one the
/// next tool call is decided under: the row says what the gate holds, not what the
/// last start wrote down.
pub(crate) fn panel_settings(
    cfg: &AivoraConfig,
    mode: PermissionMode,
) -> aivora_tui::settings_panel::Settings {
    aivora_tui::settings_panel::Settings {
        language: lang_of(cfg),
        auto_update: cfg.auto_update(),
        co_author: cfg.co_author(),
        turn_line: cfg.turn_line(),
        mode: mode.as_str().to_string(),
    }
}

/// Answer one of the `/settings` panel's questions.
///
/// Returns the posture the gate refused because a turn owns it, when there is one: the
/// loop keeps that word for the end of the turn, which is where `Shift+Tab` leaves a
/// word it could not apply either.
pub(crate) fn answer_settings(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    skills: &[Skill],
    args: &Args,
    request: aivora_tui::UiRequest,
) -> Option<String> {
    let path = panel_config_path(&setup.cfg);
    let mut note: Option<String> = None;
    let mut waiting: Option<String> = None;
    match request {
        // The four values themselves, asked for when the dock opens.
        aivora_tui::UiRequest::Settings => {}
        aivora_tui::UiRequest::SetSetting { key, value } => {
            match aivora_tui::settings_panel::Item::from_key(&key) {
                Some(aivora_tui::settings_panel::Item::Language) => {
                    note = set_language(event_tx, setup, &path, &value);
                }
                Some(aivora_tui::settings_panel::Item::AutoUpdate) => {
                    note = set_switch(setup, &path, &key, &value, aivora_config::set_auto_update);
                }
                Some(aivora_tui::settings_panel::Item::CoAuthor) => {
                    note = set_switch(setup, &path, &key, &value, aivora_config::set_co_author);
                    // The trailer rides in the system prompt, so a switch that landed
                    // in the file is only half a change until the prompt is built
                    // again from that same file.
                    if note.is_none() {
                        rebuild_prompt(setup, backend, skills, args);
                    }
                }
                // The turn line is the one row with nothing left to do here: the
                // page reads the key from the config it was handed each frame, and
                // the note the model gets is read from the file at the end of the
                // turn — so a write that landed is the whole change, and the
                // prompt is deliberately not rebuilt for it.
                Some(aivora_tui::settings_panel::Item::TurnLine) => {
                    note = set_switch(setup, &path, &key, &value, aivora_config::set_turn_line);
                }
                Some(aivora_tui::settings_panel::Item::Mode) => {
                    match aivora_config::set_permission_mode(&path, &value) {
                        Ok(()) => {
                            // The one door a posture has. It sends the posture really in
                            // force, which is the word asked for unless a turn owns the
                            // gate — and then the ask waits for the end of that turn.
                            let lang = lang_of(&setup.cfg);
                            if !answer_mode(event_tx, setup, backend, skills, args, &value, lang) {
                                note = Some(words::mode_waiting(lang, &value));
                                waiting = Some(value);
                            }
                        }
                        Err(error) => {
                            note = Some(words::write_refused(
                                lang_of(&setup.cfg),
                                &key,
                                &format!("{error:#}"),
                            ));
                        }
                    }
                }
                // A key no row answers to changes nothing, and says so: a panel that
                // wrote a key it did not understand would be writing somebody else's
                // setting.
                None => note = Some(words::no_such_key(lang_of(&setup.cfg), &key)),
            }
        }
        // Every other question belongs to another dock, and the loop routes it there:
        // this arm is the type system's, not the caller's.
        _ => return None,
    }
    send_settings(event_tx, setup);
    let _ = event_tx.send(aivora_tui::UiEvent::SettingsApplied { note });
    waiting
}

/// Write the language down and tell the surface to draw in it.
///
/// The one step `/lang` takes, so a language chosen from a row and a language typed
/// after the command name cannot land differently. The copy of the config this process
/// carries moves with the file, so the next note is written in the language the dock is
/// now drawn in.
fn set_language(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    path: &Path,
    value: &str,
) -> Option<String> {
    let current = lang_of(&setup.cfg);
    let Some(lang) = Lang::parse(value) else {
        return Some(words::not_a_language(current, value));
    };
    match aivora_config::set_language(path, config_language(lang)) {
        Ok(()) => {
            setup.cfg.language = Some(config_language(lang));
            let _ = event_tx.send(aivora_tui::UiEvent::Language(lang));
            None
        }
        Err(error) => Some(words::write_refused(
            current,
            aivora_tui::settings_panel::Item::Language.key(),
            &format!("{error:#}"),
        )),
    }
}

/// Write one of the two switches down, and say why not when the file refuses.
///
/// `write` is the config crate's own setter for that key, so the word the panel asks
/// with and the key the file gains are one call apart and cannot name different rows.
fn set_switch(
    setup: &mut SessionSetup,
    path: &Path,
    key: &str,
    value: &str,
    write: fn(&Path, bool) -> Result<()>,
) -> Option<String> {
    let lang = lang_of(&setup.cfg);
    let Some(on) = switch_of(value) else {
        return Some(words::not_a_switch(lang, value));
    };
    if let Err(error) = write(path, on) {
        return Some(words::write_refused(lang, key, &format!("{error:#}")));
    }
    // The file has the last word now, so this process reads it back: the panel's next
    // answer is the file's own rather than the copy this run opened with.
    reload_config(setup)
}

/// The word a switch was asked for, read back: the panel's two keys, and the two
/// spellings a hand-written config file uses.
fn switch_of(word: &str) -> Option<bool> {
    match word.trim() {
        "on" | "true" => Some(true),
        "off" | "false" => Some(false),
        _ => None,
    }
}

/// Build the system prompt from the config on disk and hand it to the session, or keep
/// it for the turn that owns the history.
///
/// The trailer is decided while the prompt is built — [`build_system_prompt`] reads the
/// config itself — so this runs after the write and never before it. A turn that is
/// running refuses the prompt, and it is kept rather than dropped: the switch the reader
/// just moved has to reach the next turn, and the turn that owns the history is exactly
/// the one it has to wait for.
fn rebuild_prompt(
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    skills: &[Skill],
    args: &Args,
) {
    let prompt = {
        let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
        build_system_prompt(
            args,
            &setup.cwd,
            skills,
            &disabled,
            setup.mode,
            headless_prompt(args),
        )
        .0
    };
    setup.system_prompt = prompt;
    if backend.set_system_prompt(&setup.system_prompt) {
        setup.pending_system_prompt = None;
    } else {
        setup.pending_system_prompt = Some(setup.system_prompt.clone());
    }
    // A prompt that could not be handed over is not a refusal: it is waiting, and the
    // end of the turn it waits out delivers it. The one line the panel gets is the
    // write's, so the row the reader moved says what happened to the file.
}

/// Send the panel the four values it draws.
fn send_settings(event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>, setup: &SessionSetup) {
    let _ = event_tx.send(aivora_tui::UiEvent::Settings {
        values: panel_settings(&setup.cfg, setup.mode),
    });
}

/// `/settings` on a surface that prints rather than draws: one row per setting, the
/// name the panel calls it by on the left and the value it holds on the right.
///
/// The panel draws a table of the same four rows, so a reader who typed the command
/// somewhere without a screen reads the same four answers — and the names come from the
/// same table, so the two surfaces cannot call one setting by two words.
pub(crate) fn settings_listing(cfg: &AivoraConfig, mode: PermissionMode, lang: Lang) -> String {
    let values = panel_settings(cfg, mode);
    aivora_tui::settings_panel::Item::ALL
        .iter()
        .map(|item| format!("{:<16}{}", item.name(lang), values.value(*item, lang)))
        .collect::<Vec<_>>()
        .join("\n")
}
