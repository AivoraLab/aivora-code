use super::*;

/// The switches this run made that the config file does not hold: a skill's name
/// and whether this session keeps it in the prompt.
///
/// The panel's `Space` lands here and nowhere else, so a reader can try a pack
/// off for one session and leave the file alone; `Enter` is what writes it down.
/// It is shared rather than owned because three things read it — the prompt the
/// next session opens with, the `/context` numbers and the list the panel draws —
/// and they must be reading one set.
pub(crate) type SkillSwitch = Arc<Mutex<BTreeMap<String, bool>>>;

/// The names the prompt leaves out: the config's own `disabled_skills` and this
/// session's switch, joined into the one list the prompt and the panel both take.
///
/// The session's word wins for the names it has touched, in both directions: a
/// pack the file switched off can be turned back on for this run, and one the
/// file keeps on can be put away for it. A name in neither list is on.
pub(crate) fn disabled_names(cfg: &AivoraConfig, session: &BTreeMap<String, bool>) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for name in &cfg.disabled_skills {
        if session.get(name) != Some(&true) {
            names.insert(name.clone());
        }
    }
    for (name, on) in session {
        if !*on {
            names.insert(name.clone());
        }
    }
    names.into_iter().collect()
}

/// Answer one of the `/skills` panel's questions.
///
/// The panel draws and asks; the skill directories, the config file and the
/// prompt are all here. `save` writes the switch to the file through the one
/// atomic edit the config crate offers and re-reads what it left behind; without
/// it the switch lives in this process's own set and outlives neither the run nor
/// the row. Every answer ends the same way — the list goes back, then the one
/// line about what happened — because a keypress that changes nothing visible
/// reads as a bug.
pub(crate) fn answer_skills(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    skills: &[Skill],
    args: &Args,
    request: aivora_tui::UiRequest,
) {
    let path = panel_config_path(&setup.cfg);
    let mut note: Option<String> = None;
    match request {
        // The list itself, asked for when the dock opens.
        aivora_tui::UiRequest::Skills => {}
        aivora_tui::UiRequest::SetSkill { name, on, save } => {
            let name = name.trim().to_string();
            // The language the dock was drawn in, from the config this setup
            // carries: `/lang` writes the file and moves this copy with it.
            let word = lang::skills_cmd::word(lang_of(&setup.cfg), on);
            if save {
                note = Some(match set_skill_enabled(&path, &name, on) {
                    Ok(()) => lang::skills_cmd::saved(lang_of(&setup.cfg))
                        .replace("{name}", &name)
                        .replace("{word}", word)
                        .replace("{path}", &path.display().to_string()),
                    Err(error) => lang::skills_cmd::refused(lang_of(&setup.cfg))
                        .replace("{name}", &name)
                        .replace("{error}", &format!("{error:#}")),
                });
                // The file has the last word now, so the session's own word for
                // that name is spent: an override left behind would outlive the
                // write it was standing in for.
                setup.session_skills.lock().unwrap().remove(&name);
                if let Some(why) = reload_config(setup) {
                    note = Some(why);
                }
            } else {
                setup
                    .session_skills
                    .lock()
                    .unwrap()
                    .insert(name.clone(), on);
                note = Some(
                    lang::skills_cmd::session_only(lang_of(&setup.cfg))
                        .replace("{name}", &name)
                        .replace("{word}", word),
                );
            }
            // The prompt is built again from the switches, so the session this
            // process opens next carries what the reader just decided — and the
            // `/context` numbers count the catalog the panel is showing.
            let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
            setup.system_prompt = build_system_prompt(
                args,
                &setup.cwd,
                skills,
                &disabled,
                setup.mode,
                headless_prompt(args),
            )
            .0;
            // The session already running gets the same prompt at the head of its
            // own history: the row the reader just switched says what the next
            // turn sends, not what the next *session* sends. A turn that is
            // running owns that history and the runtime refuses on its behalf, in
            // which case the prompt is kept rather than dropped: the switch the
            // reader just made has to reach the next turn, and the turn that owns
            // the history is exactly the one it has to wait for.
            if backend.set_system_prompt(&setup.system_prompt) {
                setup.pending_system_prompt = None;
            } else {
                setup.pending_system_prompt = Some(setup.system_prompt.clone());
            }
        }
        // Every other question belongs to another dock, and the loop routes it
        // there: this arm is the type system's, not the caller's.
        _ => return,
    }
    send_skills(event_tx, setup, skills);
    let _ = event_tx.send(aivora_tui::UiEvent::SkillsApplied { note });
}

/// Hand the session a prompt it could not take while a turn was running.
///
/// The runtime refuses while a turn owns the history: that turn already sent its
/// request, and rewriting the head underneath it would change a conversation it
/// is in the middle of. So the prompt waits, and this is the first moment it can
/// land — before the next turn opens, which is the one the reader's switch was
/// meant to reach. A prompt still refused here is kept for the turn after, not
/// dropped: the answer to the panel already said the switch was taken.
pub(crate) fn flush_pending_prompt(setup: &mut SessionSetup, backend: &InProcessBackend) {
    let Some(prompt) = setup.pending_system_prompt.clone() else {
        return;
    };
    if backend.set_system_prompt(&prompt) {
        setup.pending_system_prompt = None;
    }
}

/// The list the panel draws: every discovered skill, in the order discovery
/// walks them, with the switch the prompt reads.
fn send_skills(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &SessionSetup,
    skills: &[Skill],
) {
    let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
    let rows = skill_rows(&setup.cwd, skills, &disabled);
    let _ = event_tx.send(aivora_tui::UiEvent::Skills {
        skills: rows.into_iter().map(panel_skill).collect(),
    });
}

/// One discovered skill as the panel draws it: the name it is switched by, the
/// root it came from in one word, the description its preview shows, what its line
/// costs and whether it is on.
///
/// The root's word is translated here rather than in the discovery: the config
/// crate's row says `repo` for a root inside the project, and the panel says the
/// palette's word for the same thing — `project` — because that is the word the
/// reader met when the palette listed the skill, and two words for one place is one
/// word too many.
pub(crate) fn panel_skill(row: SkillRow) -> skills_panel::Skill {
    skills_panel::Skill {
        name: row.name,
        source: source_label(&row.source),
        description: row.description,
        tokens: row.tokens,
        enabled: row.enabled,
    }
}

/// The panel's word for a root: `global` is already one, and `repo` is `project`.
fn source_label(source: &str) -> String {
    match source {
        "repo" => "project".to_string(),
        other => other.to_string(),
    }
}

/// `/skills` on a surface that prints rather than draws: one row per discovered
/// skill, the `●`/`○` this listing has always printed and what the row costs the
/// prompt. The panel's table draws `[x]`/`[ ]` instead, but the words of a listing
/// are read by scripts as much as by people, so they do not change here.
pub(crate) fn skills_listing(cwd: &Path, skills: &[Skill], disabled: &[String]) -> String {
    let rows = skill_rows(cwd, skills, disabled);
    if rows.is_empty() {
        return "no skills discovered".to_string();
    }
    rows.iter()
        .map(|row| {
            format!(
                "{} {} ~{} tok",
                if row.enabled { "●" } else { "○" },
                row.name,
                row.tokens
            )
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// The palette's entries: every command this build answers, then every skill
/// discovery found.
///
/// The commands come from `aivora_tui::commands::COMMANDS`, the same list
/// `/help` renders and both surfaces are tested against, so the popup cannot
/// advertise a command no arm answers. A skill under the working directory is
/// labelled `project`; one found elsewhere is the reader's own, `user`.
pub(crate) fn palette_items(
    skills: &[Skill],
    cwd: &Path,
    lang: Lang,
) -> Vec<aivora_tui::palette::Item> {
    let mut items: Vec<aivora_tui::palette::Item> = aivora_tui::commands::COMMANDS
        .iter()
        .map(|command| aivora_tui::palette::Item::command(command, lang))
        .collect();
    for skill in skills {
        items.push(aivora_tui::palette::Item::skill(
            &skill.name,
            skill_source(&skill.path, cwd),
            &skill.description,
        ));
    }
    items
}

/// Whether a skill file belongs to the reader or to the project.
///
/// Discovery tries the two personal roots first and the two project roots
/// after, so the question is answered by the same list that found the file: a
/// project that happens to live under the home directory must not have its
/// skills relabelled as the reader's own.
fn skill_source(path: &Path, cwd: &Path) -> aivora_tui::palette::Source {
    let roots = aivora_config::skill_dirs(cwd);
    let personal = roots.len().saturating_sub(2);
    if roots
        .iter()
        .take(personal)
        .any(|root| path.starts_with(root))
    {
        aivora_tui::palette::Source::User
    } else {
        aivora_tui::palette::Source::Project
    }
}
