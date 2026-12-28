use super::*;

// ---------------------------------------------------------------------
// The Sessions page: the data it shows, and the open it asks for.
// ---------------------------------------------------------------------

/// One sentence of the table with the two holes a notice has filled: the
/// session it is about, and the store's own words for what went wrong.
///
/// The words are the table's, in the language it was asked for; only the parts
/// that are not words come from here.
fn said(template: &str, id: &str, error: &dyn std::fmt::Display) -> String {
    template
        .replace("{id}", id)
        .replace("{error}", &format!("{error:#}"))
}

/// How many stored messages a preview carries, and how wide one may be.
pub(crate) const PREVIEW_MESSAGES: usize = 120;
pub(crate) const PREVIEW_WIDTH: usize = 200;

/// How many untitled sessions one list reads the store for.
///
/// Naming a session from its first prompt means opening its conversation, and
/// this machine has hundreds: reading all of them would put the disk in front
/// of the page every time it lists. The most recently updated rows without a
/// title are read, and the rest keep [`aivora_tui::sessions::UNTITLED`] until
/// they are listed again.
pub(crate) const NAME_LOOKUPS: usize = 40;

/// How wide a name taken from a prompt may be, in characters.
pub(crate) const NAME_WIDTH: usize = 80;

/// The rows the page lists: every directory this machine has a session in, so
/// the folder column can count them, newest first.
pub(crate) fn session_rows(store: &SessionStore) -> Result<Vec<aivora_tui::sessions::Row>> {
    let me = i64::from(std::process::id());
    let mut rows: Vec<aivora_tui::sessions::Row> = store
        .list_sessions(None, 200)?
        .into_iter()
        .map(|info| aivora_tui::sessions::Row {
            state: match info.last_turn_state {
                TurnState::Running => aivora_tui::sessions::State::Working,
                TurnState::Interrupted => aivora_tui::sessions::State::Failed,
                TurnState::Completed => aivora_tui::sessions::State::Idle,
            },
            // A fresh lease held by another pid is the one thing that stops a
            // session being driven here; our own lease is the session the
            // surface is already in, which the page marks as the current row.
            open_elsewhere: info
                .lease_is_fresh()
                .then_some(info.lease_pid)
                .flatten()
                .filter(|pid| *pid != me)
                .and_then(|pid| u32::try_from(pid).ok()),
            // The store's title first; `name_titleless` fills in the rows it
            // never titled. The id is not a name and is never sent as one.
            title: stored_title(&info).unwrap_or_default().to_string(),
            // The page hides sessions whose project was deleted, so the row
            // says which ones those are. Nothing is removed from the store:
            // only the page decides what a reader is shown.
            gone: info.cwd.trim().is_empty() || !Path::new(&info.cwd).is_dir(),
            id: info.id,
            cwd: info.cwd,
            model: info.model.unwrap_or_default(),
            messages: info.message_count,
            updated: info.updated_at,
            // The store's own bits, carried over unchanged: whether the reader
            // has seen the session since its last turn ended, whether it is
            // filed away, and the session that started it. None of them is the
            // page's to decide, or it could not outlive the process.
            unread: info.read_at.is_none(),
            archived: info.archived_at.is_some(),
            parent: info.parent_id,
            // Empty is what the page hides `Branch` for, so a session that
            // never recorded one and one recorded outside a repository look
            // the same, which they should.
            branch: info.branch.unwrap_or_default(),
            // Both columns are written together and begin as `NULL`, so one
            // without the other is not a state the store produces; `zip` keeps
            // an unrecorded pair unrecorded rather than showing `0 in · 0 out`.
            tokens: info.tokens_in.zip(info.tokens_out),
        })
        .collect();
    name_titleless(store, &mut rows);
    Ok(rows)
}

/// The title a reader gave the session, if they gave one.
fn stored_title(info: &SessionInfo) -> Option<&str> {
    info.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
}

/// Name the rows the store never titled, so no row reaches the page as its id.
///
/// `SessionInfo::title` is written by a rename, so most rows arrive with
/// nothing. Their first prompt is in the store and names them far better than
/// [`aivora_tui::sessions::UNTITLED`], but only the newest [`NAME_LOOKUPS`] of
/// them are opened (see the constant); the rest say `Untitled session` until a
/// later list reads them. A session whose store cannot be read — or that has no
/// user message yet — keeps that name too: one unreadable conversation must not
/// blank the page.
/// Returns the ids the list could not afford to read, newest first: the page
/// names them as those reads land, so a session that really has a name does not
/// keep a placeholder for the rest of the page's life.
pub(crate) fn name_titleless(
    store: &SessionStore,
    rows: &mut [aivora_tui::sessions::Row],
) -> Vec<String> {
    // Which rows to open is decided while their titles are still empty, so the
    // choice is made before `UNTITLED` is written over them.
    let lookups = name_lookups(rows);
    for row in rows.iter_mut().filter(|row| row.title.trim().is_empty()) {
        row.title = aivora_tui::sessions::UNTITLED.to_string();
    }
    for &i in &lookups {
        let name = prompt_name(store, &rows[i].id)
            .unwrap_or_else(|| aivora_tui::sessions::UNTITLED.to_string());
        rows[i].title = name;
    }
    rows.iter()
        .filter(|row| row.title == aivora_tui::sessions::UNTITLED)
        .map(|row| row.id.clone())
        .collect()
}

/// Read the names the first pass skipped, one session at a time, and send each
/// as it lands.
///
/// The page is already on screen and usable while this runs: nothing here
/// touches a turn, and a page that closes drops the receiver, which stops the
/// walk at the next send.
fn name_the_rest(
    event_tx: std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: Arc<Mutex<SessionStore>>,
    pending: Vec<String>,
) {
    tokio::task::spawn_blocking(move || {
        for id in pending {
            let name = {
                let store = store.lock().unwrap();
                prompt_name(&store, &id)
            };
            let Some(name) = name else { continue };
            let sent = event_tx.send(aivora_tui::UiEvent::SessionName {
                id: id.clone(),
                name,
            });
            if sent.is_err() {
                return;
            }
        }
    });
}

/// Which untitled rows are worth opening in the store this time: the most
/// recently updated, at most [`NAME_LOOKUPS`] of them.
pub(crate) fn name_lookups(rows: &[aivora_tui::sessions::Row]) -> Vec<usize> {
    let mut titleless: Vec<usize> = (0..rows.len())
        .filter(|i| rows[*i].title.trim().is_empty())
        .collect();
    // Newest first, which is the order a reader looks for a session in.
    titleless.sort_by_key(|i| std::cmp::Reverse(rows[*i].updated));
    titleless.truncate(NAME_LOOKUPS);
    titleless
}

/// What a session's first prompt calls it: the first non-empty line of its
/// first `user` message, whitespace collapsed and clipped.
///
/// `None` when no stored user message carries text.
fn prompt_name(store: &SessionStore, id: &str) -> Option<String> {
    let stored = store.load_messages(id).ok()?;
    for json in &stored {
        let Ok(message) = serde_json::from_str::<Message>(json) else {
            continue;
        };
        if message.role != "user" {
            continue;
        }
        // A blank user message says nothing about the session, so the next one
        // is asked rather than leaving the row untitled.
        if let Some(name) = name_line(message.content.as_deref().unwrap_or("")) {
            return Some(name);
        }
    }
    None
}

/// The first non-empty line of `text`, one line and cut on a `char` boundary so
/// a Vietnamese word is never split in half.
pub(crate) fn name_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let flat = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= NAME_WIDTH {
        return Some(flat);
    }
    let mut out: String = flat.chars().take(NAME_WIDTH - 1).collect();
    out.push('…');
    Some(out)
}

/// The branch the preview prints for a session, when there is one at all.
///
/// What the store recorded wins, because that is the branch the session actually
/// ran on. A session stored before the column existed has none, and for those
/// the issue allows the directory's current branch to stand in — but only while
/// that directory is still on this disk and still inside a repository, since a
/// branch read from a folder that is gone, or from one that never was a
/// checkout, would be a name nobody can act on. It is a stand-in and nothing
/// more: such a row keeps showing the branch as it is now, which is where the
/// reader would work if they opened it.
fn preview_branch(info: &SessionInfo) -> Option<String> {
    if let Some(stored) = info
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
    {
        return Some(stored.to_string());
    }
    if !in_git_work_tree(&info.cwd) {
        return None;
    }
    working_branch(&info.cwd)
}

/// A token count written compactly: three significant digits behind a
/// `k`/`M`/`B`/`T` suffix, so `1234` reads `1.23k` and `12345` reads `12.3k`.
///
/// The preview column is narrow and a stored total can run to seven digits, so
/// the count is rounded to be read at a glance. It is only ever rounded for
/// display: what the store keeps is exact, and nothing here guesses a count the
/// store never recorded.
pub(crate) fn compact_count(tokens: u64) -> String {
    const SUFFIXES: [&str; 5] = ["", "k", "M", "B", "T"];
    const SIGNIFICANT: u32 = 3;
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let value = u128::from(tokens);
    // Rounding happens on the digit that falls off the third significant digit,
    // before the group is chosen, so 999 949 becomes `1M` rather than `1000k`.
    let step = 10u128.pow(decimal_digits(value) - SIGNIFICANT);
    let rounded = (value + step / 2) / step * step;
    let group = ((decimal_digits(rounded) - 1) / 3).min(SUFFIXES.len() as u32 - 1);
    let unit = 1_000u128.pow(group);
    let whole = rounded / unit;
    let fraction = format!("{:03}", rounded % unit * 1_000 / unit);
    let decimals = fraction.trim_end_matches('0');
    match decimals.is_empty() {
        true => format!("{whole}{}", SUFFIXES[group as usize]),
        false => format!("{whole}.{decimals}{}", SUFFIXES[group as usize]),
    }
}

/// How many decimal digits `value` is written in.
fn decimal_digits(value: u128) -> u32 {
    value.to_string().len() as u32
}

/// The right-hand column: what the store records about one session, and the tail
/// of its stored conversation as lines that carry what wrote them.
///
/// The page prints the session's name and its status above these facts, so they
/// are only what no other column says, and they are printed in this order:
/// `First`, `Folder`, `Branch`, `Model`, `Tokens`, `Id`. A fact the store holds
/// nothing for is left out rather than filled with a guess.
pub(crate) fn session_preview(
    store: &SessionStore,
    id: &str,
    lang: Lang,
) -> Result<Option<aivora_tui::sessions::Preview>> {
    let Some(info) = store.session_info(id)? else {
        return Ok(None);
    };
    let fact = |which: lang::page::Fact| lang::page::fact(lang, which).to_string();
    let mut facts = vec![(fact(lang::page::Fact::First), stamp(info.created_at))];
    if !info.cwd.trim().is_empty() {
        facts.push((fact(lang::page::Fact::Folder), info.cwd.clone()));
    }
    if let Some(branch) = preview_branch(&info) {
        facts.push((fact(lang::page::Fact::Branch), branch));
    }
    // The model is printed only when the session actually ran with one.
    if let Some(model) = info
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        facts.push((fact(lang::page::Fact::Model), model.to_string()));
    }
    // Compact in both directions, `12.3k in · 456 out`, and only when the store
    // has numbers: a session whose turns never reported leaves the line out. A
    // stored zero is a report and prints as `0`, which is why the pair is
    // printed as it is stored rather than filtered on its total.
    if let Some((input, output)) = info.tokens_in.zip(info.tokens_out) {
        facts.push((
            fact(lang::page::Fact::Tokens),
            lang::page::tokens(lang)
                .replace("{input}", &compact_count(input))
                .replace("{output}", &compact_count(output)),
        ));
    }
    facts.push((fact(lang::page::Fact::Id), info.id.clone()));

    let body = conversation_lines(&store.load_messages(id)?, lang);
    Ok(Some(aivora_tui::sessions::Preview {
        id: info.id,
        facts,
        lines: body,
    }))
}

/// The tail of a session's stored conversation, as the lines both the preview
/// column and a reopened transcript are drawn from.
///
/// One builder for the two readers of a stored conversation, because they have
/// to agree: the preview the reader chooses by and the transcript they land in
/// are the same conversation, told the same way, so a switch cannot show them a
/// page that says something the column beside it did not.
///
/// A conversation longer than [`PREVIEW_MESSAGES`] keeps its newest lines and
/// starts with a note saying how many were left behind, so a reader who is
/// looking at the end of a long session is told they are not looking at its
/// beginning. The note is nobody's words, which is why it is a note.
fn conversation_lines(stored: &[String], lang: Lang) -> Vec<aivora_tui::sessions::PreviewLine> {
    let (hidden, mut lines) = preview_lines(stored);
    if hidden > 0 {
        lines.insert(
            0,
            aivora_tui::sessions::PreviewLine {
                kind: aivora_tui::sessions::Kind::Note,
                text: lang::page::older_messages(lang).replace("{hidden}", &hidden.to_string()),
            },
        );
    }
    lines
}

/// The checklist a session's history holds: the last `update_todos` call it
/// kept, step by step.
///
/// The tool replaces the whole list, so the last call the store holds *is* the
/// list the session ended on — merging what several calls wrote would invent a
/// plan nobody wrote. Only a call whose arguments arrived whole is read, which
/// is what the live turn does: a call that never parsed moved nothing, and the
/// list beside it stayed where it was.
///
/// This is what makes a reopened session the session it was: the transcript
/// comes back from the same messages, and the bar above the composer names the
/// step that was in hand when the reader left. Only a call that wrote no step
/// at all leaves nothing behind, since an empty list is the bar taken down.
fn stored_plan(stored: &[String]) -> Option<Vec<aivora_tui::TodoItem>> {
    let mut plan = None;
    for json in stored {
        let Ok(message) = serde_json::from_str::<Message>(json) else {
            continue;
        };
        for call in message
            .tool_calls
            .as_ref()
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let Some(function) = call.get("function") else {
                continue;
            };
            let name = function
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            // The call's arguments travel as the string the provider sent, and
            // that is what the store keeps; a store that kept the object
            // instead is the same call, already parsed.
            let arguments = function.get("arguments").and_then(|raw| match raw {
                serde_json::Value::String(text) => serde_json::from_str(text).ok(),
                other if other.is_object() => Some(other.clone()),
                _ => None,
            });
            if let Some(arguments) = arguments {
                if let Some(written) = todo_plan(name, &arguments) {
                    plan = Some(written);
                }
            }
        }
    }
    plan
}

/// Put a session's stored conversation and its checklist back on the page the
/// reader just switched into.
///
/// The switch clears the transcript, and clearing it for a conversation that
/// exists would leave the reader looking at an empty page where a session they
/// chose used to be. This is the same tail the preview column drew, so the
/// conversation they picked is the one on screen, in the kinds the TUI turns
/// back into prompts, answers, steps and notes.
///
/// The plan travels with it, out of the same read: the bar above the composer is
/// the session's, and a bar left empty until the model happens to write a list
/// again would say this session never had one. It is sent after the
/// conversation, because a step named on a bar over a page that is still empty
/// would be the only thing the switch had restored.
///
/// A session with nothing stored sends nothing: its page was cleared by the
/// header already, and a replay of no lines would be a second clear of a
/// transcript that is correctly empty because the session is new.
fn restore(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    id: &str,
    lang: Lang,
) {
    let stored = match store.lock().unwrap().load_messages(id) {
        Ok(stored) => stored,
        Err(error) => {
            let notice = said(lang::page::conversation_failed(lang), id, &*error);
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
            return;
        }
    };
    let lines = conversation_lines(&stored, lang);
    if !lines.is_empty() {
        let _ = event_tx.send(aivora_tui::UiEvent::SessionReplay(lines));
    }
    if let Some(plan) = stored_plan(&stored) {
        let _ = event_tx.send(aivora_tui::UiEvent::Todos(plan));
    }
}

/// One line per stored message, oldest first, each carrying what wrote it, with
/// how many lines were dropped off the front so the page can say the
/// conversation goes further back.
///
/// No line repeats its speaker in the text: the kind is what the page turns
/// into the marker at the front of the row, so `you: ` or `tool <name>: `
/// written into the text would say who spoke twice. A tool call is a line of
/// its own and so is its result, which is what lets the page fold a run of
/// steps into one row and open it again on a click.
pub(crate) fn preview_lines(stored: &[String]) -> (usize, Vec<aivora_tui::sessions::PreviewLine>) {
    let mut lines: Vec<aivora_tui::sessions::PreviewLine> = Vec::new();
    // Whether the turn the last prompt opened has already done something. A
    // prompt that arrives after that is not a new question: it was spoken into a
    // turn that was running, which is the one thing the stored roles cannot say
    // on their own — both arrive as `user`.
    let mut turn_ran = false;
    for json in stored {
        let Ok(message) = serde_json::from_str::<Message>(json) else {
            continue;
        };
        match message.role.as_str() {
            // The system prompt opens every session and says nothing about the
            // conversation the reader is choosing between.
            "system" => {}
            "user" => {
                let kind = if turn_ran {
                    aivora_tui::sessions::Kind::Steer
                } else {
                    aivora_tui::sessions::Kind::User
                };
                push_preview_line(&mut lines, kind, message.content.as_deref().unwrap_or(""));
                turn_ran = false;
            }
            "assistant" => {
                turn_ran = true;
                let text = message.content.as_deref().unwrap_or("").trim();
                if !text.is_empty() {
                    push_preview_line(&mut lines, aivora_tui::sessions::Kind::Agent, text);
                }
                // The call is a step in its own right, and its name is the one
                // thing that reads as a name: the result that answers it says
                // only what came back, since the call is right above it.
                for call in message
                    .tool_calls
                    .as_ref()
                    .and_then(serde_json::Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    let name = call
                        .get("function")
                        .and_then(|function| function.get("name"))
                        .and_then(serde_json::Value::as_str);
                    if let Some(name) = name {
                        push_preview_line(&mut lines, aivora_tui::sessions::Kind::Tool, name);
                    }
                }
            }
            // A tool result is the other half of a step, not a note from the
            // harness: the page folds it with the call it answers, and its
            // summary counts the calls rather than both halves.
            "tool" => push_preview_line(
                &mut lines,
                aivora_tui::sessions::Kind::ToolResult,
                message.content.as_deref().unwrap_or(""),
            ),
            _ => {}
        }
    }
    let hidden = lines.len().saturating_sub(PREVIEW_MESSAGES);
    if hidden > 0 {
        lines.drain(..hidden);
    }
    (hidden, lines)
}

/// Append one stored message to the preview as the single clipped row it is
/// drawn as, with the kind the page marks it by.
fn push_preview_line(
    lines: &mut Vec<aivora_tui::sessions::PreviewLine>,
    kind: aivora_tui::sessions::Kind,
    text: &str,
) {
    lines.push(aivora_tui::sessions::PreviewLine {
        kind,
        text: clip(text),
    });
}

/// A message flattened to one plain line of at most [`PREVIEW_WIDTH`]
/// characters, cut between characters so Vietnamese survives the cut.
pub(crate) fn clip(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PREVIEW_WIDTH {
        return flat;
    }
    let mut out: String = flat.chars().take(PREVIEW_WIDTH - 1).collect();
    out.push('…');
    out
}

/// A stored timestamp as a date, for the `First` fact.
///
/// `std` exposes no UTC offset, and this file may not grow a date crate, so the
/// value is the UTC date with `UTC` written beside it rather than a local time
/// guessed from nothing.
pub(crate) fn stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        (rest % 3600) / 60
    )
}

/// Days since the Unix epoch to a calendar date: Howard Hinnant's civil
/// algorithm, which shifts to a March-based year so the leap day lands last.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Send the page its rows, in the language the run speaks, or say why the store
/// could not be read.
pub(crate) fn send_rows_in(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    lang: Lang,
) {
    let read = {
        let store = store.lock().unwrap();
        session_rows(&store).map(|mut rows| {
            let pending = name_titleless(&store, &mut rows);
            (rows, pending)
        })
    };
    match read {
        Ok((rows, pending)) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Sessions(rows));
            // The list is on screen; the names it could not afford to read
            // follow it, so every row ends up named.
            if !pending.is_empty() {
                name_the_rest(event_tx.clone(), store.clone(), pending);
            }
        }
        Err(error) => {
            // This sentence names no session — the list is everything the store
            // has — so the id `said` fills goes nowhere.
            let notice = said(lang::page::list_failed(lang), "", &*error);
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
        }
    }
}

/// Send the page the preview it asked for, or say why there is none.
fn send_preview(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    id: &str,
    lang: Lang,
) {
    match session_preview(&store.lock().unwrap(), id, lang) {
        Ok(Some(preview)) => {
            let _ = event_tx.send(aivora_tui::UiEvent::SessionPreview(preview));
        }
        Ok(None) => {
            let notice = lang::page::session_missing(lang).replace("{id}", id);
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
        }
        Err(error) => {
            let notice = said(lang::page::session_failed(lang), id, &*error);
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
        }
    }
}

/// Follow one of the page's writes with the list the store now holds, or with a
/// notice naming the failure.
///
/// `refusal` is the sentence the page says when the store will not do it, with
/// its subject already in it. A refusal the page makes itself never reaches
/// here: the model will not ask to archive the session this process is driving,
/// nor one another process holds a lease on, so anything that fails is the
/// store's own answer and the reader is told what it said rather than left
/// looking at a row that never moved.
fn write_and_list(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    written: Result<SessionInfo>,
    refusal: String,
    lang: Lang,
) {
    match written {
        // The list carries the store's own bits, so re-sending it is what puts
        // the new archive mark, name or `●` on the row the reader is looking at.
        Ok(_) => send_rows_in(event_tx, store, lang),
        Err(error) => {
            // One sentence, not two clauses bolted together: the refusal names
            // the session and the store says why, in whichever language the run
            // speaks.
            let notice = format!("{refusal}: {error:#}");
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
        }
    }
}

/// Mark the session the surface now shows as read, for the `●` the page draws.
///
/// The reader is looking at it, so whatever its last turn ended with has been
/// seen; the TUI asks for the opposite when a turn ends while the page is open
/// and the reader is somewhere else. A store that refuses is worth a line, but
/// not worth failing the open over: the conversation is on screen either way.
fn mark_read(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    id: &str,
    lang: Lang,
) {
    if let Err(error) = store.lock().unwrap().set_read(id, true) {
        let notice = said(lang::page::mark_read_failed(lang), id, &*error);
        let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
    }
}

/// Answer one question from the Sessions page.
///
/// Returns the backend and the id of the session to drive from now on when the
/// page asked for a different one and the switch went through. Nothing else the
/// surface talks over changes: a switch moves the agent, never the channel, so
/// the page and the transcript both survive it.
pub(crate) fn serve_page(
    request: aivora_tui::UiRequest,
    setup: &SessionSetup,
    store: &Arc<Mutex<SessionStore>>,
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    session: &str,
    busy: bool,
    stats: &Arc<Mutex<TurnStats>>,
) -> Option<(Arc<InProcessBackend>, String)> {
    // The language the run speaks, read from the config this setup carries: the
    // same read the surface's own frames make, so a notice cannot arrive in a
    // language the page is not drawn in. `/lang` writes it back here, so a
    // reader who switches mid-session is answered in the language they chose.
    let lang = lang::lang_of(&setup.cfg);
    match request {
        aivora_tui::UiRequest::List => {
            send_rows_in(event_tx, store, lang);
            None
        }
        // `/context` is answered before it gets here: the breakdown needs the
        // running backend and the skills this process discovered, and a page
        // question is given neither. Saying nothing is the honest answer for a
        // request this function cannot serve; the caller already handled it.
        aivora_tui::UiRequest::Context => None,
        // The model panel's questions are answered before they get here: they
        // edit the config file and the running provider, and this function is
        // handed neither. A page question cannot be one of them.
        aivora_tui::UiRequest::Models
        | aivora_tui::UiRequest::ApplyModel { .. }
        | aivora_tui::UiRequest::SetContext { .. }
        | aivora_tui::UiRequest::SetThinking { .. }
        | aivora_tui::UiRequest::AddModel { .. }
        | aivora_tui::UiRequest::UpdateModel { .. }
        | aivora_tui::UiRequest::DeleteModel { .. }
        | aivora_tui::UiRequest::FetchModels { .. } => None,
        // The skills panel's questions are answered before they get here for the
        // same reason: they edit the config file and the prompt, and a page
        // question is handed neither.
        aivora_tui::UiRequest::Skills | aivora_tui::UiRequest::SetSkill { .. } => None,
        // The MCP panel's questions are answered before they get here too: they
        // start and stop processes and edit the config file, and a page question is
        // handed neither.
        aivora_tui::UiRequest::Mcp
        | aivora_tui::UiRequest::SetMcp { .. }
        | aivora_tui::UiRequest::SaveMcp { .. }
        | aivora_tui::UiRequest::ReloadMcp { .. } => None,
        // The settings panel's questions are answered before they get here as
        // well: they write the config file, rebuild the prompt a commit trailer
        // rides in and move the gate, and a page question is handed none of the
        // three.
        aivora_tui::UiRequest::Settings | aivora_tui::UiRequest::SetSetting { .. } => None,
        // A posture is answered before it gets here too: the gate and the
        // prompt live with the loop, not with the page's store.
        aivora_tui::UiRequest::SetMode { .. } => None,
        aivora_tui::UiRequest::Preview(id) => {
            send_preview(event_tx, store, &id, lang);
            None
        }
        // The store's own three: they move nothing on the surface, so the write
        // and the fresh list are the whole answer. They are answered here rather
        // than off the loop because a single store call is cheap and the channel
        // back to the page is here.
        aivora_tui::UiRequest::Archive { id, archived } => {
            let written = store.lock().unwrap().set_archived(&id, archived);
            let refusal = lang::page::archive_refused(lang, archived).replace("{id}", &id);
            write_and_list(event_tx, store, written, refusal, lang);
            None
        }
        aivora_tui::UiRequest::Rename { id, name } => {
            let written = store.lock().unwrap().rename_session(&id, &name);
            let refusal = lang::page::rename_refused(lang).replace("{id}", &id);
            write_and_list(event_tx, store, written, refusal, lang);
            None
        }
        aivora_tui::UiRequest::Read { id, read } => {
            let written = store.lock().unwrap().set_read(&id, read);
            let refusal = lang::page::read_refused(lang, read).replace("{id}", &id);
            write_and_list(event_tx, store, written, refusal, lang);
            None
        }
        // The row the reader came from is not a switch: the conversation on
        // screen is this session's already, and rebuilding it would clear it.
        // The reader did arrive at it though, so it is read from here on.
        aivora_tui::UiRequest::Open(id) if id.trim() == session => {
            mark_read(event_tx, store, session, lang);
            send_rows_in(event_tx, store, lang);
            None
        }
        aivora_tui::UiRequest::Open(id) => {
            // A switch would take the agent out from under the running turn, so
            // the page waits for it instead: the turn is never cancelled or
            // paused to look at another session.
            if busy {
                let notice = lang::page::wait_for_turn(lang).to_string();
                let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
                return None;
            }
            let wanted = id.trim().to_string();
            // An empty id is the page's `n`: a session created here and switched
            // to, which is why it has no lease of its own to check.
            let fresh = wanted.is_empty();
            let target = if fresh { new_session_id() } else { wanted };
            let info = match store.lock().unwrap().session_info(&target) {
                Ok(info) => info,
                Err(error) => {
                    let notice = said(lang::page::session_failed(lang), &target, &*error);
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
                    return None;
                }
            };
            if !fresh {
                let Some(info) = info.as_ref() else {
                    let notice = lang::page::session_missing(lang).replace("{id}", &target);
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
                    return None;
                };
                // Another process holds it: two drivers of one session is what
                // the lease exists to prevent.
                let me = i64::from(std::process::id());
                if info.lease_is_fresh() && info.lease_pid.is_some_and(|pid| pid != me) {
                    let notice = lang::page::held_elsewhere(lang).to_string();
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
                    return None;
                }
            }
            // The directory the session was created in, not the one this
            // process runs in: a session of another project keeps its tree.
            let session_cwd = info
                .as_ref()
                .map(|info| info.cwd.clone())
                .filter(|cwd| !cwd.trim().is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| setup.cwd.clone());
            // The model the target last ran with, when the store kept one: a
            // switch must not quietly rewrite it to this process's default.
            let model = info
                .and_then(|info| info.model)
                .filter(|model| !model.trim().is_empty())
                .unwrap_or_else(|| setup.model.clone());
            // A screen is driving this switch, so the header it redraws with
            // is asked for even though nothing here pays for a banner it would
            // not draw: the page is the one drawing it.
            // A screen is driving this switch, so the header it redraws with is
            // asked for: the page is the one drawing it.
            let want = OpenSession {
                session: &target,
                model: &model,
                cwd: &session_cwd,
                resuming: !fresh,
                screen: true,
            };
            match setup.open(want, store.clone(), None) {
                Ok((next, header)) => {
                    // This page is a screen with a reader at it, and a backend
                    // does not know that when it is opened. Without this the turn
                    // after a switch would treat a question to the reader as a
                    // stall and answer it on their behalf.
                    let _ = next.set_interactive(true);
                    // The same for the tools: the servers belong to this
                    // process, and a session the page switches to is driven by
                    // the same manager the one it left was.
                    let _ = next.set_extra_tools(setup.mcp.extra());
                    // The session being left keeps its lease through the old
                    // runtime, which lives until this loop lets it go: release it
                    // by hand so the next process to want that session does not
                    // wait for this one to exit.
                    if let Err(error) = store
                        .lock()
                        .unwrap()
                        .release_lease(session, std::process::id())
                    {
                        eprintln!(
                            "warning: session {session}: could not release the lease: {error:#}"
                        );
                    }
                    // A new conversation, and every gauge that measured the old
                    // one: the surface starts over from this header.
                    *stats.lock().unwrap() = TurnStats::default();
                    // The reader is in this session now, so its finished turn has
                    // been seen: the `●` comes off before the list is re-sent.
                    mark_read(event_tx, store, &target, lang);
                    if let Some(header) = header {
                        let _ = event_tx.send(aivora_tui::UiEvent::Session(header));
                    }
                    // Right after the header, because the header is what
                    // cleared the transcript: the stored conversation follows it
                    // into the page the reader is now standing in, and the plan
                    // it ended on follows the conversation.
                    restore(event_tx, store, &target, lang);
                    send_rows_in(event_tx, store, lang);
                    Some((next, target))
                }
                Err(error) => {
                    let notice = said(lang::page::open_failed(lang), &target, &*error);
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(notice));
                    None
                }
            }
        }
    }
}
