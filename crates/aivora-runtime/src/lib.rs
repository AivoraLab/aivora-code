//! Durable sessions: an append-only event log plus the message
//! history needed to resume, in one SQLite file under ~/.aivora.
//!
//! A session row carries enough metadata for a session list: title
//! (an explicit name, else the first user prompt, truncated), cwd,
//! model, created/updated timestamps, message count, the last turn
//! state, an opaque permission-grants blob, and a simple lease so two
//! processes do not drive one session at the same time. It also carries
//! what the sessions page draws: an archive stamp, a read stamp, the git
//! branch the working directory was on, provider token totals, and the
//! session that started this one. Those five are nullable by design, so
//! "never recorded" never has to be guessed from a zero.
//!
//! Crash marker: starting a turn records `running`; ending it records
//! `completed` (or `interrupted`). If a process dies mid-turn the row
//! stays `running`, and the next store open flips it to `interrupted`
//! once no fresh lease protects it. Interrupted sessions are only
//! reported, never auto-retried: resuming is the caller's decision.
//!
//! Deferred, deliberately not built yet: creating a child session (only
//! the parent link is stored), entry-tree branching / fork / clone,
//! full-text search over sessions, and a separate daemon-owned event
//! database.

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

mod pid;

/// A lease whose heartbeat is older than this many seconds may be
/// reclaimed by another process.
pub const LEASE_STALE_SECS: i64 = 60;
/// Derived titles are truncated to this many characters.
pub const TITLE_MAX_CHARS: usize = 80;
/// Tool results in a Markdown transcript are clipped to this many lines.
pub const MARKDOWN_TOOL_CLIP_LINES: usize = 20;
/// Version written into the header line of a `.aivora.jsonl` export.
pub const EXPORT_VERSION: u32 = 1;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// State of the most recent turn of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnState {
    Running,
    Completed,
    Interrupted,
}

impl TurnState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TurnState::Running => "running",
            TurnState::Completed => "completed",
            TurnState::Interrupted => "interrupted",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "running" => TurnState::Running,
            "interrupted" => TurnState::Interrupted,
            _ => TurnState::Completed,
        }
    }
}

/// Everything a session list or a resume banner needs to show.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: String,
    /// Explicit name if renamed, else derived from the first user
    /// prompt, else `None` (no user prompt recorded yet).
    pub title: Option<String>,
    pub cwd: String,
    pub model: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: u64,
    /// Effective state: a stored `running` with no fresh lease is
    /// reported as `Interrupted` (the driver is gone).
    pub last_turn_state: TurnState,
    /// Opaque blob owned by the gate layer; stored, never interpreted
    /// here, and never carried by export/import.
    pub permission_grants: Option<String>,
    pub lease_pid: Option<i64>,
    pub lease_heartbeat: Option<i64>,
    /// Unix seconds when the session was archived; `None` means live.
    /// The sessions page hides archived rows by default and shows them
    /// only when its `. archived` filter is on.
    pub archived_at: Option<i64>,
    /// Unix seconds when the reader last saw this session after its
    /// latest turn ended; `None` means unread, which the page draws as
    /// `●`. The store never flips this by itself — only the binary
    /// knows whether the user was looking when a turn finished.
    pub read_at: Option<i64>,
    /// Git branch of `cwd` when the session was recorded; `None` when
    /// the directory was not in a repository or nothing was recorded.
    pub branch: Option<String>,
    /// Provider-reported input tokens summed over the session's turns.
    /// `None` means never recorded, which the page must show as "no
    /// `Tokens` line" rather than "0", so a real zero report from the
    /// provider stays visible as zero.
    pub tokens_in: Option<u64>,
    /// Output counterpart of `tokens_in`, with the same `None` meaning.
    pub tokens_out: Option<u64>,
    /// Session that started this one, if any. Stored even though no
    /// Aivora command creates a child session yet, so the page can
    /// indent `├` / `└` as soon as the binary starts recording edges.
    pub parent_id: Option<String>,
}

impl SessionInfo {
    /// Title for display, falling back to the id.
    pub fn display_title(&self) -> &str {
        match &self.title {
            Some(t) if !t.trim().is_empty() => t,
            _ => &self.id,
        }
    }

    /// True while some process holds a lease with a fresh heartbeat.
    pub fn lease_is_fresh(&self) -> bool {
        match self.lease_heartbeat {
            Some(hb) => hb >= now_secs() - LEASE_STALE_SECS,
            None => false,
        }
    }
}

/// A resumed session: metadata plus the full stored message history
/// (one JSON string per message, exactly as saved).
#[derive(Debug, Clone)]
pub struct ResumedSession {
    pub info: SessionInfo,
    pub messages: Vec<String>,
}

/// Who holds a session lease.
#[derive(Debug, Clone, Copy)]
pub struct LeaseInfo {
    pub pid: i64,
    pub heartbeat: i64,
}

impl LeaseInfo {
    pub fn is_stale(&self) -> bool {
        self.heartbeat < now_secs() - LEASE_STALE_SECS
    }
}

/// Whether the process behind a lease has provably ended.
///
/// Only a definite answer from the operating system counts as gone. A pid that
/// cannot be asked about — another user's process, one the platform refuses to
/// describe, a stored value that is not a pid at all — reads as alive, which keeps
/// the caller waiting out the stale window instead of taking a lease from a process
/// that may be in the middle of the work it is holding the session for.
fn holder_is_gone(holder: &LeaseInfo) -> bool {
    let Ok(pid) = u32::try_from(holder.pid) else {
        return false;
    };
    pid::is_alive(pid) == Some(false)
}

/// Outcome of trying to take a session lease.
#[derive(Debug, Clone, Copy)]
pub enum LeaseOutcome {
    Acquired,
    /// Another process holds a fresh lease; do not drive the session.
    HeldBy(LeaseInfo),
}

// The sessions page columns are appended after the original ones so
// the positional reads in `info_from_row` keep their existing indices;
// `SessionInfo` is the only place these indices are interpreted, and
// every read of them is optional, so an old database with NULLs in the
// new columns loads exactly like a fresh one.
const SESSION_COLUMNS: &str = "id, title, cwd, model, created_at, updated_at, \
    message_count, last_turn_state, permission_grants, lease_pid, lease_heartbeat, \
    archived_at, read_at, branch, tokens_in, tokens_out, parent_id";

/// Read a token counter. SQLite stores these as signed integers, but a
/// token count is never negative, so anything below zero (which no code
/// path writes) reads back as zero instead of an absurd number.
fn opt_counter(row: &Row<'_>, idx: usize) -> rusqlite::Result<Option<u64>> {
    let raw: Option<i64> = row.get(idx)?;
    Ok(raw.map(|v| v.max(0) as u64))
}

fn info_from_row(row: &Row<'_>) -> rusqlite::Result<SessionInfo> {
    let created_at: i64 = row.get(4)?;
    let updated_at: Option<i64> = row.get(5)?;
    let message_count: Option<i64> = row.get(6)?;
    let stored_state: Option<String> = row.get(7)?;
    let lease_heartbeat: Option<i64> = row.get(10)?;
    let mut state = TurnState::parse(stored_state.as_deref().unwrap_or("completed"));
    if state == TurnState::Running {
        let fresh = lease_heartbeat
            .map(|hb| hb >= now_secs() - LEASE_STALE_SECS)
            .unwrap_or(false);
        if !fresh {
            state = TurnState::Interrupted;
        }
    }
    Ok(SessionInfo {
        id: row.get(0)?,
        title: row.get(1)?,
        cwd: row.get(2)?,
        model: row.get(3)?,
        created_at,
        updated_at: updated_at.unwrap_or(created_at),
        message_count: message_count.unwrap_or(0).max(0) as u64,
        last_turn_state: state,
        permission_grants: row.get(8)?,
        lease_pid: row.get(9)?,
        lease_heartbeat,
        archived_at: row.get(11)?,
        read_at: row.get(12)?,
        branch: row.get(13)?,
        tokens_in: opt_counter(row, 14)?,
        tokens_out: opt_counter(row, 15)?,
        parent_id: row.get(16)?,
    })
}

/// First non-empty line of `text`, whitespace collapsed and truncated to
/// `TITLE_MAX_CHARS` characters.
///
/// Only one line may name a session. A prompt typed over several lines is
/// a paragraph, and joining it back into one line turns the sessions list
/// into a run-on sentence that is clipped before it says anything useful;
/// the first line is the part the user would have written as a title. The
/// rest of the prompt is not lost, because the transcript still shows the
/// message in full. Blank leading lines are skipped so a message that
/// opens with a stray newline still gets a title, and a message with no
/// text at all yields `None` so the page can keep saying `Untitled
/// session` rather than being handed an invented one.
fn make_title(text: &str) -> Option<String> {
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    // `find` only accepted a line whose `trim` is non-empty, so there is at
    // least one token here and no empty-title case left to guard.
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= TITLE_MAX_CHARS {
        return Some(collapsed);
    }
    let mut out: String = collapsed.chars().take(TITLE_MAX_CHARS - 1).collect();
    out.push('…');
    Some(out)
}

/// Store the crash marker for `session`. Takes the connection so a caller that
/// is already inside a transaction writes it there instead of opening a second
/// one that would wait on the first.
fn set_turn_state_in(conn: &Connection, session: &str, state: TurnState) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET last_turn_state = ?2, updated_at = ?3 WHERE id = ?1",
        params![session, state.as_str(), now_secs()],
    )?;
    Ok(())
}

/// Set the derived title of `session` if it has none yet and the user never
/// named one.
fn derive_title_in(conn: &Connection, session: &str, title: &str) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET title = ?2
         WHERE id = ?1 AND title IS NULL AND title_explicit = 0",
        params![session, title],
    )?;
    Ok(())
}

/// Title a single stored message supplies, when it is the user's own
/// words. Shared by the first-prompt title and the migration backfill
/// so both treat a prompt exactly the same way.
fn user_message_title(line: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("role").and_then(|r| r.as_str()) != Some("user") {
        return None;
    }
    make_title(value.get("content").and_then(|c| c.as_str())?)
}

/// First user-message text in a slice of message JSON strings.
fn first_user_text(messages: &[String]) -> Option<String> {
    messages.iter().find_map(|line| user_message_title(line))
}

/// Add `column` to `table` if a pre-existing database lacks it.
/// Table/column names are internal constants, never user input.
fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let names: Vec<String> = {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({})", table))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut out = Vec::new();
        for name in rows {
            out.push(name?);
        }
        out
    };
    if names.iter().any(|name| name == column) {
        return Ok(());
    }
    conn.execute_batch(&format!(
        "ALTER TABLE {} ADD COLUMN {} {}",
        table, column, decl
    ))?;
    Ok(())
}

/// Fill in a missing title from the first stored user message.
/// Rows with no stored messages are skipped: they have no prompt to
/// derive from, and leaving them out keeps every open from re-scanning
/// sessions that will never gain a title.
fn backfill_derived_titles(conn: &Connection) -> Result<()> {
    let untitled: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM sessions
             WHERE title IS NULL AND title_explicit = 0
               AND EXISTS (SELECT 1 FROM messages WHERE messages.session = sessions.id)",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for id in rows {
            out.push(id?);
        }
        out
    };
    for id in untitled {
        // Rows stream in `idx` order, so this stops at the first user
        // message instead of loading a long history into memory.
        let mut stmt = conn.prepare("SELECT json FROM messages WHERE session = ?1 ORDER BY idx")?;
        let mut rows = stmt.query(params![id])?;
        let mut title = None;
        while let Some(row) = rows.next()? {
            let line: String = row.get(0)?;
            if let Some(found) = user_message_title(&line) {
                title = Some(found);
                break;
            }
        }
        if let Some(title) = title {
            conn.execute(
                "UPDATE sessions SET title = ?2 WHERE id = ?1 AND title IS NULL",
                params![id, title],
            )?;
        }
    }
    Ok(())
}

pub struct SessionStore {
    conn: Connection,
}

impl SessionStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path)?;
        // Two processes may share the store (lease holder + a lister);
        // WAL plus a busy timeout keeps that from erroring out.
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        // WAL makes a committed transaction durable across a crash without an
        // fsync per commit; `NORMAL` is the pairing that trusts the file system
        // to have the bytes, which is what turns one event from a disk round
        // trip into an append to the log. The alternative, `FULL`, fsyncs the
        // log on every single event, and a streaming turn records hundreds.
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        // One connection migrates at a time. A run opens this store more than
        // once — the lease heartbeat thread, a listing — and a deferred
        // migration let two of them read the same empty `PRAGMA table_info`,
        // then both try to add a column the other had just added, which SQLite
        // refuses as `duplicate column name` on whichever lost. `BEGIN
        // IMMEDIATE` takes the write lock before the first read, so the second
        // opener waits out its busy timeout and finds every column there.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY, cwd TEXT NOT NULL, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS events (
                session TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL,
                PRIMARY KEY (session, seq));
             CREATE TABLE IF NOT EXISTS messages (
                session TEXT NOT NULL, idx INTEGER NOT NULL, json TEXT NOT NULL,
                PRIMARY KEY (session, idx));",
        )?;
        // Additive migration for databases created by older builds.
        ensure_column(&tx, "sessions", "title", "TEXT")?;
        ensure_column(
            &tx,
            "sessions",
            "title_explicit",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(&tx, "sessions", "updated_at", "INTEGER")?;
        ensure_column(&tx, "sessions", "model", "TEXT")?;
        ensure_column(
            &tx,
            "sessions",
            "message_count",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &tx,
            "sessions",
            "last_turn_state",
            "TEXT NOT NULL DEFAULT 'completed'",
        )?;
        ensure_column(&tx, "sessions", "permission_grants", "TEXT")?;
        ensure_column(&tx, "sessions", "lease_pid", "INTEGER")?;
        ensure_column(&tx, "sessions", "lease_heartbeat", "INTEGER")?;
        // Sessions-page state. Every column is nullable on purpose: no
        // backfill can invent an archive stamp, a read stamp, a branch,
        // a token count or a parent, and a default of 0 would make
        // "never recorded" look like a measured zero for token counts.
        ensure_column(&tx, "sessions", "archived_at", "INTEGER")?;
        ensure_column(&tx, "sessions", "read_at", "INTEGER")?;
        ensure_column(&tx, "sessions", "branch", "TEXT")?;
        ensure_column(&tx, "sessions", "tokens_in", "INTEGER")?;
        ensure_column(&tx, "sessions", "tokens_out", "INTEGER")?;
        ensure_column(&tx, "sessions", "parent_id", "TEXT")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions (updated_at DESC);
             CREATE INDEX IF NOT EXISTS idx_sessions_cwd ON sessions (cwd, updated_at DESC);",
        )?;
        // Backfill rows that predate the new columns.
        tx.execute(
            "UPDATE sessions SET updated_at = created_at WHERE updated_at IS NULL",
            [],
        )?;
        tx.execute(
            "UPDATE sessions SET message_count =
                (SELECT COUNT(*) FROM messages WHERE messages.session = sessions.id)
             WHERE message_count = 0",
            [],
        )?;
        // A database written before titles were derived, or one whose
        // history was imported without its events, can hold a user
        // prompt with no title on the row. The sessions page can only
        // fall back to `Untitled session` for those, which hides a
        // prompt the user did write, so derive the missing title here.
        // Explicit renames are never touched, and a session with no
        // stored messages is left alone rather than scanned on every
        // open.
        backfill_derived_titles(&tx)?;
        // Crash marker: a turn left `running` with no fresh lease
        // belonged to a process that is gone. Report it interrupted;
        // never retry it automatically.
        tx.execute(
            "UPDATE sessions SET last_turn_state = 'interrupted'
             WHERE last_turn_state = 'running'
               AND (lease_heartbeat IS NULL OR lease_heartbeat < ?1)",
            params![now_secs() - LEASE_STALE_SECS],
        )?;
        tx.commit()?;
        Ok(Self { conn })
    }

    /// Create the session row if absent. Resuming an existing id is a
    /// no-op apart from filling in a model/name when supplied, so the
    /// binary can call this unconditionally on startup.
    pub fn create_session(&self, id: &str, cwd: &str) -> Result<()> {
        self.create_session_with(id, cwd, None, None)
    }

    pub fn create_session_with(
        &self,
        id: &str,
        cwd: &str,
        model: Option<&str>,
        name: Option<&str>,
    ) -> Result<()> {
        let now = now_secs();
        self.conn.execute(
            "INSERT INTO sessions (id, cwd, created_at, updated_at, model)
             VALUES (?1, ?2, ?3, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                model = COALESCE(excluded.model, sessions.model)",
            params![id, cwd, now, model],
        )?;
        if let Some(name) = name {
            self.rename_session(id, name)?;
        }
        Ok(())
    }

    pub fn append_event(&self, session: &str, seq: u64, json: &str) -> Result<()> {
        // One event is one unit: its row, the session's `updated_at` and the
        // turn marker or title it implies either all land or none does. Run as
        // three autocommitted statements they were three WAL commits, which is
        // most of the cost of recording a streaming turn.
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO events (session, seq, json) VALUES (?1, ?2, ?3)",
            params![session, seq as i64, json],
        )?;
        tx.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![session, now_secs()],
        )?;
        // Keep the crash marker and derived title current even if the
        // caller only records events and never calls begin/end_turn.
        // The substring gate avoids parsing large tool-result events;
        // the parsed `type` check keeps tool output that merely
        // mentions these words from flipping state.
        if json.contains("turn_started")
            || json.contains("turn_ended")
            || json.contains("user_message")
        {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(json) {
                let event = v.get("event").unwrap_or(&v);
                match event.get("type").and_then(|t| t.as_str()) {
                    Some("turn_started") => {
                        set_turn_state_in(&tx, session, TurnState::Running)?;
                    }
                    Some("turn_ended") => {
                        let stop = event.get("stop").and_then(|s| s.as_str()).unwrap_or("");
                        let state = if stop.contains("interrupt")
                            || stop.contains("cancel")
                            || stop.contains("abort")
                        {
                            TurnState::Interrupted
                        } else {
                            TurnState::Completed
                        };
                        set_turn_state_in(&tx, session, state)?;
                    }
                    Some("user_message") => {
                        if let Some(text) = event.get("text").and_then(|t| t.as_str()) {
                            if let Some(title) = make_title(text) {
                                derive_title_in(&tx, session, &title)?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn next_seq(&self, session: &str) -> Result<u64> {
        let max: Option<i64> = self.conn.query_row(
            "SELECT MAX(seq) FROM events WHERE session = ?1",
            params![session],
            |row| row.get(0),
        )?;
        Ok(max.map(|m| (m + 1) as u64).unwrap_or(0))
    }

    /// Replace the stored history wholesale (the active history is
    /// the resume source of truth), refreshing count, updated-at,
    /// and the derived title when none is set yet.
    pub fn replace_messages(&self, session: &str, messages: &[String]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM messages WHERE session = ?1", params![session])?;
        for (i, m) in messages.iter().enumerate() {
            tx.execute(
                "INSERT INTO messages (session, idx, json) VALUES (?1, ?2, ?3)",
                params![session, i as i64, m],
            )?;
        }
        tx.execute(
            "UPDATE sessions SET message_count = ?2, updated_at = ?3 WHERE id = ?1",
            params![session, messages.len() as i64, now_secs()],
        )?;
        if let Some(title) = first_user_text(messages) {
            tx.execute(
                "UPDATE sessions SET title = ?2 WHERE id = ?1 AND title IS NULL",
                params![session, title],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_messages(&self, session: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM messages WHERE session = ?1 ORDER BY idx")?;
        let rows = stmt.query_map(params![session], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Stored events as `(seq, json)` pairs, oldest first.
    pub fn load_events(&self, session: &str) -> Result<Vec<(u64, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT seq, json FROM events WHERE session = ?1 ORDER BY seq")?;
        let rows = stmt.query_map(params![session], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (seq, json) = r?;
            out.push((seq.max(0) as u64, json));
        }
        Ok(out)
    }

    // ---- session list / lookup ------------------------------------

    /// Newest first. `cwd_filter` restricts to one project directory;
    /// `limit` of 0 means the default page of 20.
    pub fn list_sessions(&self, cwd_filter: Option<&str>, limit: u32) -> Result<Vec<SessionInfo>> {
        let limit = if limit == 0 { 20 } else { limit.min(1000) };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM sessions
             WHERE (?1 IS NULL OR cwd = ?1)
             ORDER BY updated_at DESC, created_at DESC, id DESC
             LIMIT ?2",
            SESSION_COLUMNS
        ))?;
        let rows = stmt.query_map(params![cwd_filter, limit], info_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Most recently updated session in `cwd`, for `--continue`.
    pub fn latest_session_in(&self, cwd: &str) -> Result<Option<SessionInfo>> {
        Ok(self.list_sessions(Some(cwd), 1)?.into_iter().next())
    }

    /// Exact-id lookup; `None` when the id is unknown.
    pub fn session_info(&self, id: &str) -> Result<Option<SessionInfo>> {
        let info = self
            .conn
            .query_row(
                &format!("SELECT {} FROM sessions WHERE id = ?1", SESSION_COLUMNS),
                params![id],
                info_from_row,
            )
            .optional()?;
        Ok(info)
    }

    /// Resolve a full id or a unique id prefix. An exact match wins
    /// even when it also prefixes other ids. Errors on an unknown or
    /// ambiguous prefix, naming a few candidates when ambiguous.
    pub fn resolve_prefix(&self, prefix: &str) -> Result<SessionInfo> {
        let prefix = prefix.trim();
        if prefix.is_empty() {
            bail!("empty session id");
        }
        if let Some(info) = self.session_info(prefix)? {
            return Ok(info);
        }
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM sessions
             WHERE substr(id, 1, length(?1)) = ?1
             ORDER BY updated_at DESC LIMIT 6",
            SESSION_COLUMNS
        ))?;
        let rows = stmt.query_map(params![prefix], info_from_row)?;
        let mut matches = Vec::new();
        for r in rows {
            matches.push(r?);
        }
        match matches.len() {
            0 => Err(anyhow!("no session matches '{}'", prefix)),
            1 => Ok(matches.into_iter().next().unwrap()),
            _ => {
                let ids: Vec<&str> = matches.iter().map(|m| m.id.as_str()).collect();
                Err(anyhow!(
                    "session prefix '{}' is ambiguous: {}",
                    prefix,
                    ids.join(", ")
                ))
            }
        }
    }

    /// Set an explicit title (by id or unique prefix). An explicit
    /// title is never overwritten by prompt-derived titles.
    pub fn rename_session(&self, id_or_prefix: &str, name: &str) -> Result<SessionInfo> {
        let name = name.trim();
        if name.is_empty() {
            bail!("session name must not be empty");
        }
        let capped: String = name.chars().take(200).collect();
        let info = self.resolve_prefix(id_or_prefix)?;
        self.conn.execute(
            "UPDATE sessions SET title = ?2, title_explicit = 1 WHERE id = ?1",
            params![info.id, capped],
        )?;
        self.session_info(&info.id)?
            .ok_or_else(|| anyhow!("session '{}' vanished during rename", info.id))
    }

    pub fn set_model(&self, session: &str, model: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET model = ?2 WHERE id = ?1",
            params![session, model],
        )?;
        Ok(())
    }

    /// Store (or clear, with `None`) the gate layer's grants blob.
    pub fn set_permission_grants(&self, session: &str, grants: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET permission_grants = ?2 WHERE id = ?1",
            params![session, grants],
        )?;
        Ok(())
    }

    // ---- sessions-page state ---------------------------------------
    //
    // The sessions page shows what the store did not keep before:
    // whether a row is archived, whether the reader has seen its latest
    // turn, the branch its directory was on, the provider's token
    // totals, and which session started it. All of it lives in nullable
    // columns, so "nothing recorded" stays distinguishable from a real
    // zero, and every setter resolves an id or unique prefix the way
    // `rename_session` does: an unknown session is an error rather than
    // a silent no-op that leaves the page showing stale state.

    /// Re-read a session after writing to it, so a caller gets the
    /// stored row back instead of the values it just supplied.
    fn reload(&self, id: &str) -> Result<SessionInfo> {
        self.session_info(id)?
            .ok_or_else(|| anyhow!("session '{}' vanished during update", id))
    }

    /// Archive the session, or restore it with `archived: false`.
    /// Archiving only stamps a moment; it never touches the messages,
    /// the events or the lease, so an archived session stays resumable
    /// and shows up again once the page's archived filter is on.
    pub fn set_archived(&self, id: &str, archived: bool) -> Result<SessionInfo> {
        let info = self.resolve_prefix(id)?;
        let stamp = if archived { Some(now_secs()) } else { None };
        self.conn.execute(
            "UPDATE sessions SET archived_at = ?2 WHERE id = ?1",
            params![info.id, stamp],
        )?;
        self.reload(&info.id)
    }

    /// Mark the session read, or unread with `read: false`. The store
    /// cannot decide this on its own: a finished turn is unread only if
    /// the user was looking somewhere else at the time, which only the
    /// binary knows, so it calls this when the reader arrives or leaves.
    pub fn set_read(&self, id: &str, read: bool) -> Result<SessionInfo> {
        let info = self.resolve_prefix(id)?;
        let stamp = if read { Some(now_secs()) } else { None };
        self.conn.execute(
            "UPDATE sessions SET read_at = ?2 WHERE id = ?1",
            params![info.id, stamp],
        )?;
        self.reload(&info.id)
    }

    /// Record the git branch of the session's working directory.
    /// `None` clears it, and so does a blank name: a directory outside
    /// a repository has no branch, and the page must hide `Branch`
    /// rather than print an empty one.
    pub fn set_branch(&self, id: &str, branch: Option<&str>) -> Result<()> {
        let info = self.resolve_prefix(id)?;
        let branch = branch.map(str::trim).filter(|b| !b.is_empty());
        self.conn.execute(
            "UPDATE sessions SET branch = ?2 WHERE id = ?1",
            params![info.id, branch],
        )?;
        Ok(())
    }

    /// Add one turn's provider-reported token counts to the session's
    /// running totals, starting from zero the first time. A report of
    /// zero is real data and is stored as zero, which is why the
    /// columns begin NULL: only NULL means the provider never told us,
    /// and only that hides the page's `Tokens` line.
    pub fn add_tokens(&self, id: &str, input: u64, output: u64) -> Result<()> {
        let info = self.resolve_prefix(id)?;
        // SQLite integers are signed 64-bit, so saturate here instead of
        // letting an implausible count wrap into a negative total.
        let input = i64::try_from(input).unwrap_or(i64::MAX);
        let output = i64::try_from(output).unwrap_or(i64::MAX);
        self.conn.execute(
            "UPDATE sessions SET
                tokens_in = COALESCE(tokens_in, 0) + ?2,
                tokens_out = COALESCE(tokens_out, 0) + ?3
             WHERE id = ?1",
            params![info.id, input, output],
        )?;
        Ok(())
    }

    /// Record which session started this one, or clear the relation
    /// with `None`. The parent must already exist and must not close a
    /// loop: the page draws children by walking this chain, and a
    /// dangling or circular edge would either lose the child or nest it
    /// inside itself forever. Nothing enforces this at the SQL level
    /// because the column has to stay nullable and free of foreign-key
    /// constraints that older databases do not declare.
    pub fn set_parent(&self, id: &str, parent: Option<&str>) -> Result<()> {
        let info = self.resolve_prefix(id)?;
        let parent = match parent {
            Some(p) => Some(self.resolve_prefix(p)?.id),
            None => None,
        };
        if let Some(parent) = &parent {
            self.ensure_no_parent_cycle(&info.id, parent)?;
        }
        self.conn.execute(
            "UPDATE sessions SET parent_id = ?2 WHERE id = ?1",
            params![info.id, parent],
        )?;
        Ok(())
    }

    /// Walk up from `parent` to prove that reparenting `child` under it
    /// cannot form a cycle. The hop cap stops an already-broken chain in
    /// a very old database from spinning here instead of reporting that
    /// the chain is unusable.
    fn ensure_no_parent_cycle(&self, child: &str, parent: &str) -> Result<()> {
        const MAX_HOPS: usize = 256;
        let mut cursor = Some(parent.to_string());
        let mut hops = 0;
        while let Some(id) = cursor {
            if id == child {
                bail!("session '{}' cannot be its own ancestor", child);
            }
            hops += 1;
            if hops > MAX_HOPS {
                bail!("session parent chain above '{}' is cyclic", parent);
            }
            let stored: Option<Option<String>> = self
                .conn
                .query_row(
                    "SELECT parent_id FROM sessions WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            cursor = stored.flatten();
        }
        Ok(())
    }

    // ---- turn state ------------------------------------------------

    pub fn set_turn_state(&self, session: &str, state: TurnState) -> Result<()> {
        set_turn_state_in(&self.conn, session, state)
    }

    pub fn begin_turn(&self, session: &str) -> Result<()> {
        self.set_turn_state(session, TurnState::Running)
    }

    pub fn end_turn(&self, session: &str, state: TurnState) -> Result<()> {
        self.set_turn_state(session, state)
    }

    /// Resume by id or unique prefix: metadata (title, cwd, model,
    /// permission grants, effective turn state) plus full history.
    /// A session left `running` by a dead process is reported — and
    /// persisted — as `interrupted`; it is never auto-retried. If a
    /// fresh lease says another process is driving it, the state
    /// stays `running` and `acquire_lease` will refuse.
    pub fn resume_session(&self, id_or_prefix: &str) -> Result<ResumedSession> {
        let mut info = self.resolve_prefix(id_or_prefix)?;
        if info.last_turn_state == TurnState::Interrupted && !info.lease_is_fresh() {
            // Persist the crash marker so later listers agree.
            self.conn.execute(
                "UPDATE sessions SET last_turn_state = 'interrupted'
                 WHERE id = ?1 AND last_turn_state = 'running'",
                params![info.id],
            )?;
            info.last_turn_state = TurnState::Interrupted;
        }
        let messages = self.load_messages(&info.id)?;
        Ok(ResumedSession { info, messages })
    }

    // ---- lease ------------------------------------------------------
    //
    // One row, one owner: `lease_pid` + `lease_heartbeat` (unix
    // seconds). The holder refreshes the heartbeat while driving;
    // anyone may reclaim a lease stale for over LEASE_STALE_SECS.
    // Acquisition is a single conditional UPDATE, so two processes
    // racing for a stale lease cannot both win. This is a courtesy
    // lock between cooperating processes, not a security boundary:
    // pid reuse after a crash can make a dead holder look alive
    // until its heartbeat goes stale, which is the safe direction.
    //
    // Which is now the fallback rather than the only rule. A holder
    // that is provably gone — [`pid::is_alive`] says so — cannot be
    // about to refresh anything, and waiting out its stale window
    // would lock the session for a minute over a process that no
    // longer exists. So a fresh lease is reclaimed at once when the
    // pid behind it is not running. Everything else keeps the slow
    // path: a pid that is alive (this may be pid reuse, and the
    // reused owner's heartbeat decides), and a pid this process
    // cannot ask about at all (another user's, an invalid one) is
    // treated as alive, because being slow is recoverable and taking
    // a live lease is not.

    /// Try to take (or refresh, for the same pid) the session lease.
    pub fn acquire_lease(&self, session: &str, pid: u32) -> Result<LeaseOutcome> {
        if self.session_info(session)?.is_none() {
            bail!("no such session '{}'", session);
        }
        // Two attempts: if the holder releases between our failed
        // update and the read-back, retry once instead of reporting
        // a lease we do not actually hold.
        for _ in 0..2 {
            let now = now_secs();
            let changed = self.conn.execute(
                "UPDATE sessions SET lease_pid = ?2, lease_heartbeat = ?3
                 WHERE id = ?1
                   AND (lease_pid IS NULL OR lease_pid = ?2 OR lease_heartbeat < ?4)",
                params![session, pid as i64, now, now - LEASE_STALE_SECS],
            )?;
            if changed > 0 {
                return Ok(LeaseOutcome::Acquired);
            }
            let Some(holder) = self.lease_info(session)? else {
                continue;
            };
            if holder.is_stale() || holder.pid == pid as i64 {
                continue;
            }
            if !holder_is_gone(&holder) {
                return Ok(LeaseOutcome::HeldBy(holder));
            }
            // The holder is dead and its heartbeat is not old enough to prove it:
            // take the lease over by naming the holder in the condition, so a
            // holder that released in the meantime — or another process that got
            // here first — leaves this writing nothing rather than overwriting a
            // live owner.
            let changed = self.conn.execute(
                "UPDATE sessions SET lease_pid = ?2, lease_heartbeat = ?3
                 WHERE id = ?1 AND lease_pid = ?4",
                params![session, pid as i64, now, holder.pid],
            )?;
            if changed > 0 {
                return Ok(LeaseOutcome::Acquired);
            }
        }
        match self.lease_info(session)? {
            Some(holder) => Ok(LeaseOutcome::HeldBy(holder)),
            None => Err(anyhow!("could not acquire lease for session '{}'", session)),
        }
    }

    pub fn acquire_lease_current(&self, session: &str) -> Result<LeaseOutcome> {
        self.acquire_lease(session, std::process::id())
    }

    /// Refresh the heartbeat. `false` means this pid no longer holds
    /// the lease (it was reclaimed or released) — stop driving.
    pub fn heartbeat_lease(&self, session: &str, pid: u32) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE sessions SET lease_heartbeat = ?3 WHERE id = ?1 AND lease_pid = ?2",
            params![session, pid as i64, now_secs()],
        )?;
        Ok(changed > 0)
    }

    /// Release the lease if `pid` holds it. Returns whether it did.
    pub fn release_lease(&self, session: &str, pid: u32) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE sessions SET lease_pid = NULL, lease_heartbeat = NULL
             WHERE id = ?1 AND lease_pid = ?2",
            params![session, pid as i64],
        )?;
        Ok(changed > 0)
    }

    pub fn lease_info(&self, session: &str) -> Result<Option<LeaseInfo>> {
        let row = self
            .conn
            .query_row(
                "SELECT lease_pid, lease_heartbeat FROM sessions WHERE id = ?1",
                params![session],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((Some(pid), Some(heartbeat))) => Some(LeaseInfo { pid, heartbeat }),
            _ => None,
        })
    }

    // ---- export / import -------------------------------------------
    //
    // `.aivora.jsonl`: one JSON object per line. Line 1 is a header
    // with session metadata; then one `message` line per stored
    // message and one `event` line per stored event, payloads
    // embedded as JSON (or `{"raw": "..."}` when a stored payload is
    // not valid JSON, so nothing is silently dropped). Permission
    // grants and the lease are never exported, so an import can
    // never smuggle approvals into a new session.

    /// Export to `path` (conventionally `*.aivora.jsonl`). Refuses
    /// to overwrite an existing file unless `force` is set.
    pub fn export_session_jsonl(
        &self,
        id_or_prefix: &str,
        path: &Path,
        force: bool,
    ) -> Result<PathBuf> {
        let info = self.resolve_prefix(id_or_prefix)?;
        let messages = self.load_messages(&info.id)?;
        let events = self.load_events(&info.id)?;
        let mut out = open_for_export(path, force)?;
        let header = serde_json::json!({
            "kind": "aivora-session",
            "version": EXPORT_VERSION,
            "exported_at": now_secs(),
            "session": {
                "id": info.id,
                "title": info.title,
                "cwd": info.cwd,
                "model": info.model,
                "created_at": info.created_at,
                "updated_at": info.updated_at,
                "message_count": info.message_count,
                "last_turn_state": info.last_turn_state.as_str(),
            },
        });
        writeln!(out, "{}", header)?;
        for (idx, message) in messages.iter().enumerate() {
            let line = serde_json::json!({
                "kind": "message", "idx": idx, "message": embed_json(message),
            });
            writeln!(out, "{}", line)?;
        }
        for (seq, event) in &events {
            let line = serde_json::json!({
                "kind": "event", "seq": seq, "event": embed_json(event),
            });
            writeln!(out, "{}", line)?;
        }
        out.flush()?;
        Ok(path.to_path_buf())
    }

    /// Import a `.aivora.jsonl` export as a brand-new session in
    /// `cwd` (the header's original cwd is kept only as history in
    /// the file, not adopted). Title and model carry over;
    /// permission grants do not. Returns the new session's info.
    pub fn import_session_jsonl(&self, path: &Path, cwd: &str) -> Result<SessionInfo> {
        let base = format!("s{}", now_secs());
        let mut candidate = base.clone();
        let mut attempt = 0;
        while self.session_info(&candidate)?.is_some() {
            attempt += 1;
            candidate = format!("{}-{}-{}", base, std::process::id(), attempt);
        }
        self.import_session_jsonl_with_id(path, cwd, &candidate)
    }

    /// Import with a caller-chosen id; errors if that id exists.
    pub fn import_session_jsonl_with_id(
        &self,
        path: &Path,
        cwd: &str,
        new_id: &str,
    ) -> Result<SessionInfo> {
        if self.session_info(new_id)?.is_some() {
            bail!("session '{}' already exists", new_id);
        }
        let text = std::fs::read_to_string(path)?;
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let header_line = lines
            .next()
            .ok_or_else(|| anyhow!("{}: empty export file", path.display()))?;
        let header: serde_json::Value = serde_json::from_str(header_line)
            .map_err(|e| anyhow!("{}: bad header line: {}", path.display(), e))?;
        if header.get("kind").and_then(|k| k.as_str()) != Some("aivora-session") {
            bail!("{}: not an aivora session export", path.display());
        }
        let version = header.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        if version == 0 || version > EXPORT_VERSION as u64 {
            bail!("{}: unsupported export version {}", path.display(), version);
        }
        let meta = header
            .get("session")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let title = meta
            .get("title")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string());
        let model = meta
            .get("model")
            .and_then(|m| m.as_str())
            .map(|s| s.to_string());

        let mut messages: Vec<String> = Vec::new();
        let mut events: Vec<(i64, String)> = Vec::new();
        for (n, line) in lines.enumerate() {
            let value: serde_json::Value = serde_json::from_str(line)
                .map_err(|e| anyhow!("{}: bad JSON on line {}: {}", path.display(), n + 2, e))?;
            match value.get("kind").and_then(|k| k.as_str()) {
                Some("message") => {
                    let payload = value
                        .get("message")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    messages.push(unembed_json(&payload));
                }
                Some("event") => {
                    let seq = value
                        .get("seq")
                        .and_then(|s| s.as_i64())
                        .unwrap_or(events.len() as i64);
                    let payload = value
                        .get("event")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    events.push((seq, unembed_json(&payload)));
                }
                // Unknown line kinds are skipped for forward
                // compatibility within the same export version.
                _ => {}
            }
        }

        let now = now_secs();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sessions
                (id, cwd, created_at, updated_at, title, model, message_count, last_turn_state)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, 'completed')",
            params![new_id, cwd, now, title, model, messages.len() as i64],
        )?;
        for (i, m) in messages.iter().enumerate() {
            tx.execute(
                "INSERT INTO messages (session, idx, json) VALUES (?1, ?2, ?3)",
                params![new_id, i as i64, m],
            )?;
        }
        for (seq, event) in &events {
            tx.execute(
                "INSERT INTO events (session, seq, json) VALUES (?1, ?2, ?3)",
                params![new_id, seq, event],
            )?;
        }
        if title.is_none() {
            if let Some(derived) = first_user_text(&messages) {
                tx.execute(
                    "UPDATE sessions SET title = ?2 WHERE id = ?1 AND title IS NULL",
                    params![new_id, derived],
                )?;
            }
        }
        tx.commit()?;
        self.session_info(new_id)?
            .ok_or_else(|| anyhow!("imported session '{}' not found after import", new_id))
    }

    /// Markdown transcript of the active history only (the stored
    /// messages; superseded event-log detail stays out). Tool
    /// results and tool-call payloads are clipped to
    /// `MARKDOWN_TOOL_CLIP_LINES` lines. Refuses to overwrite
    /// unless `force` is set.
    pub fn export_session_markdown(
        &self,
        id_or_prefix: &str,
        path: &Path,
        force: bool,
    ) -> Result<PathBuf> {
        let info = self.resolve_prefix(id_or_prefix)?;
        let messages = self.load_messages(&info.id)?;
        let mut out = open_for_export(path, force)?;
        writeln!(out, "# {}", info.display_title())?;
        writeln!(out)?;
        writeln!(out, "- Session: `{}`", info.id)?;
        writeln!(out, "- Directory: `{}`", info.cwd)?;
        if let Some(model) = &info.model {
            writeln!(out, "- Model: `{}`", model)?;
        }
        writeln!(out, "- Messages: {}", messages.len())?;
        for line in &messages {
            writeln!(out)?;
            let value: serde_json::Value =
                serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
            let role = value
                .get("role")
                .and_then(|r| r.as_str())
                .unwrap_or("message");
            let heading = match role {
                "user" => "User",
                "assistant" => "Assistant",
                "system" => "System",
                "tool" => "Tool result",
                other => other,
            };
            writeln!(out, "## {}", heading)?;
            writeln!(out)?;
            if let Some(content) = value.get("content").and_then(|c| c.as_str()) {
                if role == "tool" {
                    writeln!(out, "````text")?;
                    writeln!(out, "{}", clip_lines(content, MARKDOWN_TOOL_CLIP_LINES))?;
                    writeln!(out, "````")?;
                } else {
                    writeln!(out, "{}", content)?;
                }
            }
            if let Some(calls) = value.get("tool_calls") {
                if !calls.is_null() {
                    let pretty =
                        serde_json::to_string_pretty(calls).unwrap_or_else(|_| calls.to_string());
                    writeln!(out)?;
                    writeln!(out, "Tool calls:")?;
                    writeln!(out)?;
                    writeln!(out, "````json")?;
                    writeln!(out, "{}", clip_lines(&pretty, MARKDOWN_TOOL_CLIP_LINES))?;
                    writeln!(out, "````")?;
                }
            }
            if value.is_null() {
                // Stored payload was not JSON; keep it verbatim.
                writeln!(out, "{}", clip_lines(line, MARKDOWN_TOOL_CLIP_LINES))?;
            }
        }
        out.flush()?;
        Ok(path.to_path_buf())
    }
}

/// Create an export file, refusing to clobber unless `force`.
fn open_for_export(path: &Path, force: bool) -> Result<std::io::BufWriter<std::fs::File>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut opts = OpenOptions::new();
    opts.write(true);
    if force {
        opts.create(true).truncate(true);
    } else {
        // create_new is the atomic no-overwrite check.
        opts.create_new(true);
    }
    let file = opts.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow!(
                "{} already exists (pass force to overwrite)",
                path.display()
            )
        } else {
            anyhow!("cannot create {}: {}", path.display(), e)
        }
    })?;
    Ok(std::io::BufWriter::new(file))
}

/// Embed a stored JSON string as JSON; keep non-JSON payloads
/// losslessly under a `raw` key instead of dropping them.
fn embed_json(stored: &str) -> serde_json::Value {
    match serde_json::from_str::<serde_json::Value>(stored) {
        Ok(v) => v,
        Err(_) => serde_json::json!({ "raw": stored }),
    }
}

fn unembed_json(payload: &serde_json::Value) -> String {
    if let Some(raw) = payload.get("raw").and_then(|r| r.as_str()) {
        if payload.as_object().map(|o| o.len()) == Some(1) {
            return raw.to_string();
        }
    }
    payload.to_string()
}

fn clip_lines(text: &str, max_lines: usize) -> String {
    let mut lines = text.lines();
    let kept: Vec<&str> = lines.by_ref().take(max_lines).collect();
    let rest = lines.count();
    if rest == 0 {
        kept.join("\n")
    } else {
        format!("{}\n… ({} more lines)", kept.join("\n"), rest)
    }
}

mod backend;

pub use backend::{count_window, InProcessBackend, Recorder, WindowFacts};
