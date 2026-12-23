//! Event telemetry: every protocol event is appended to a database that can be
//! queried with plain SQL.
//!
//! The database lives in the *state* directory, not in the workspace
//! ([`TelemetrySink::open_in`]): a command's output and the user's prompts are
//! not the project's content, a diff of the tree must not find files the session
//! wrote about itself, and a workspace on a read-only mount would have nowhere to
//! put them. The caller decides where the state directory is — in the binary that
//! is `aivora_config::workspace_state_dir`, one folder per workspace — so this
//! crate holds no opinion about `AIVORA_HOME` or about a workspace's path.
//!
//! An older build wrote the database inside the workspace at
//! `<project>/.aivora/events.sqlite`. [`TelemetrySink::open_in`] adopts that file
//! once: it is copied to the state directory and only deleted after the copy is
//! open and holds at least as many rows. A copy that fails leaves the original
//! exactly where it was and the sink keeps writing to it, because losing a
//! session's history to a migration is the one outcome worth any amount of care.
//!
//! Recordings can contain prompts and tool output, so the one place that can
//! still be inside a repository — the adopted-for-fallback location — keeps the
//! `.gitignore` guard an older build wrote: a directory holding `*` and nothing
//! else, created only when absent, so a customized one is never overwritten.
//!
//! Deferred, deliberately not built yet: a separate daemon-owned event database
//! aggregating every project.

use aivora_protocol::{Envelope, Event};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Stable snake_case kind for an event, matching its wire `type`.
/// Delegates to the protocol crate so new event variants are
/// projected correctly without a matching arm here.
fn event_kind(event: &Event) -> &str {
    event.type_tag()
}

fn event_tool(event: &Event) -> Option<&str> {
    match event {
        Event::ToolCall { name, .. }
        | Event::ToolCallState { name, .. }
        | Event::ToolGate { name, .. }
        | Event::ToolResult { name, .. } => Some(name),
        _ => None,
    }
}

/// Token totals for one session, summed over its usage events.
#[derive(Debug, Clone)]
pub struct SessionUsage {
    pub session: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// How many usage events the totals were summed from.
    pub usage_events: u64,
}

/// Add `column` to `table` if a pre-existing database lacks it.
/// Table/column names are internal constants, never user input.
fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let names: Vec<String> = {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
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
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
    Ok(())
}

/// The name the database has inside a state directory. One file, so a
/// workspace's events are one thing to copy, inspect or delete.
pub const EVENTS_FILE: &str = "events.sqlite";

/// What happened to the database an older build kept inside the workspace.
///
/// The caller reports it: a move the user can see is a move they can trust, and a
/// copy that could not be made is a reason to fix permissions rather than a
/// silent reason for their history to be split in two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adoption {
    /// Nothing was there, or the state directory already had its own database:
    /// the one in the state directory was opened.
    None,
    /// The workspace's database became the state directory's own, and the
    /// workspace's copy is gone.
    Moved { from: PathBuf, events: u64 },
    /// The copy could not be made or did not verify. Nothing was deleted, and the
    /// sink is still writing to the workspace's file.
    Kept { from: PathBuf, why: String },
}

impl Adoption {
    /// The line a surface may show, or `None` when nothing moved.
    pub fn notice(&self) -> Option<String> {
        match self {
            Adoption::None => None,
            Adoption::Moved { from, events } => Some(format!(
                "moved {events} recorded event(s) out of the workspace: {} is now kept with \
                 this workspace's state",
                from.display()
            )),
            Adoption::Kept { from, why } => Some(format!(
                "warning: could not move {} out of the workspace ({why}); its events are still \
                 being written there, and nothing was deleted",
                from.display()
            )),
        }
    }
}

pub struct TelemetrySink {
    conn: Connection,
    pub path: PathBuf,
}

impl TelemetrySink {
    /// Where the sink lives inside a state directory, without creating it.
    pub fn events_path(state_dir: &Path) -> PathBuf {
        state_dir.join(EVENTS_FILE)
    }

    /// Open (creating if needed) the database of one workspace, adopting the one
    /// an older build left inside the workspace at `legacy`.
    ///
    /// Creation is idempotent and safe to race: directory creation tolerates an
    /// existing directory, WAL plus a busy timeout let two processes append at
    /// once, and the table and its projection columns are created only when
    /// missing. If the state directory exists as a plain file, this errors rather
    /// than deleting anything.
    ///
    /// The legacy database is copied, verified and only then removed, and a
    /// failure leaves it untouched and keeps writing to it (see [`Adoption`]).
    /// When both databases exist the state directory's one wins and the legacy
    /// file is left exactly as it is: it may hold rows the other one does not, and
    /// deleting it would be the one loss this move must not cause.
    pub fn open_in(state_dir: &Path, legacy: Option<&Path>) -> Result<(Self, Adoption)> {
        let target = Self::events_path(state_dir);
        let legacy = legacy.filter(|path| path.is_file());
        let Some(legacy) = legacy else {
            return Ok((Self::open_at(&target)?, Adoption::None));
        };
        if target.is_file() {
            return Ok((Self::open_at(&target)?, Adoption::None));
        }
        match adopt(legacy, &target) {
            Ok(events) => Ok((
                Self::open_at(&target)?,
                Adoption::Moved {
                    from: legacy.to_path_buf(),
                    events,
                },
            )),
            // The sink stays where the rows already are. Opening a fresh empty
            // database beside a file that could not be read would look like the
            // history had been lost, which is the opposite of what happened.
            Err(error) => Ok((
                Self::open_at(legacy)?,
                Adoption::Kept {
                    from: legacy.to_path_buf(),
                    why: format!("{error:#}"),
                },
            )),
        }
    }

    /// Open `path` as the sink, creating its directory and its schema.
    fn open_at(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
            keep_out_of_git(dir);
        }
        let conn = Connection::open(path)?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        // The sink is an audit trail, not a write-ahead log of its own: under
        // WAL, `NORMAL` keeps every committed row visible to readers and
        // recoverable after a crash while leaving the fsync to the checkpoints
        // instead of to every event.
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                session TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL,
                PRIMARY KEY (session, seq));",
        )?;
        // Queryable projections of the JSON payload, added additively
        // so older databases keep working.
        ensure_column(&conn, "events", "recorded_at", "INTEGER")?;
        ensure_column(&conn, "events", "kind", "TEXT")?;
        ensure_column(&conn, "events", "tool", "TEXT")?;
        ensure_column(&conn, "events", "input_tokens", "INTEGER")?;
        ensure_column(&conn, "events", "output_tokens", "INTEGER")?;
        ensure_column(&conn, "events", "cached_tokens", "INTEGER")?;
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_events_tool ON events (tool);
             CREATE INDEX IF NOT EXISTS idx_events_kind ON events (kind);",
        )?;
        backfill_projections(&conn)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn record(&self, envelope: &Envelope) -> Result<()> {
        let (input, output, cached) = match &envelope.event {
            Event::Usage { usage } => (
                Some(usage.input_tokens as i64),
                Some(usage.output_tokens as i64),
                Some(usage.cached_tokens as i64),
            ),
            _ => (None, None, None),
        };
        self.conn.execute(
            "INSERT INTO events
                (session, seq, json, recorded_at, kind, tool,
                 input_tokens, output_tokens, cached_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                envelope.session,
                envelope.seq as i64,
                envelope.to_json(),
                now_secs(),
                event_kind(&envelope.event),
                event_tool(&envelope.event),
                input,
                output,
                cached,
            ],
        )?;
        Ok(())
    }

    /// Most recent events as JSON lines, oldest first.
    pub fn recent(&self, limit: u32) -> Result<Vec<String>> {
        self.recent_events(None, None, limit)
    }

    /// Most recent events, optionally filtered by session and/or
    /// tool name, oldest first within the returned window. A
    /// `limit` of 0 means the default page of 50.
    pub fn recent_events(
        &self,
        session: Option<&str>,
        tool: Option<&str>,
        limit: u32,
    ) -> Result<Vec<String>> {
        let limit = if limit == 0 { 50 } else { limit.min(5000) };
        let mut stmt = self.conn.prepare(
            "SELECT json FROM (
                SELECT rowid, json FROM events
                WHERE (?1 IS NULL OR session = ?1)
                  AND (?2 IS NULL OR tool = ?2)
                ORDER BY rowid DESC LIMIT ?3)
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![session, tool, limit], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn recent_by_session(&self, session: &str, limit: u32) -> Result<Vec<String>> {
        self.recent_events(Some(session), None, limit)
    }

    pub fn recent_by_tool(&self, tool: &str, limit: u32) -> Result<Vec<String>> {
        self.recent_events(None, Some(tool), limit)
    }

    /// Token totals per session (only sessions with usage events),
    /// heaviest first.
    pub fn usage_summary(&self) -> Result<Vec<SessionUsage>> {
        let mut stmt = self.conn.prepare(
            "SELECT session,
                    COALESCE(SUM(input_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cached_tokens), 0),
                    SUM(CASE WHEN kind = 'usage' THEN 1 ELSE 0 END)
             FROM events
             GROUP BY session
             HAVING SUM(CASE WHEN kind = 'usage' THEN 1 ELSE 0 END) > 0
             ORDER BY COALESCE(SUM(input_tokens), 0)
                    + COALESCE(SUM(output_tokens), 0) DESC",
        )?;
        let rows = stmt.query_map([], usage_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Token totals for one session; `None` when it has no usage
    /// events recorded here.
    pub fn usage_for_session(&self, session: &str) -> Result<Option<SessionUsage>> {
        let usage = self
            .conn
            .query_row(
                "SELECT session,
                        COALESCE(SUM(input_tokens), 0),
                        COALESCE(SUM(output_tokens), 0),
                        COALESCE(SUM(cached_tokens), 0),
                        SUM(CASE WHEN kind = 'usage' THEN 1 ELSE 0 END)
                 FROM events WHERE session = ?1
                 GROUP BY session
                 HAVING SUM(CASE WHEN kind = 'usage' THEN 1 ELSE 0 END) > 0",
                params![session],
                usage_from_row,
            )
            .optional()?;
        Ok(usage)
    }
}

/// Copy the workspace's database into the state directory, verify it, and only
/// then remove the workspace's copy. Answers how many events moved.
///
/// The copy is SQLite's own `VACUUM INTO`, not a byte copy of the file: a
/// database with a write-ahead log can hold committed rows that are in the `-wal`
/// file and not yet in the main file, and copying the main file alone would lose
/// them. `VACUUM INTO` reads through the log and writes one self-contained file.
///
/// The write goes to a staging name and is renamed into place only after it opens
/// and holds at least as many rows as the original. A half-written database at the
/// real path would look like a successful migration on the next run, so the real
/// path never sees a file that has not been checked.
fn adopt(legacy: &Path, target: &Path) -> Result<u64> {
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| anyhow::anyhow!("create {}: {error}", dir.display()))?;
    }
    let staging = target.with_extension("adopting");
    let _ = std::fs::remove_file(&staging);
    let original = rows_in(legacy)?;
    {
        let source = Connection::open(legacy)?;
        source
            .execute("VACUUM INTO ?1", params![staging.to_string_lossy()])
            .map_err(|error| anyhow::anyhow!("copy {}: {error}", legacy.display()))?;
    }
    let copied = match rows_in(&staging) {
        Ok(copied) => copied,
        Err(error) => {
            let _ = std::fs::remove_file(&staging);
            return Err(error);
        }
    };
    if copied < original {
        let _ = std::fs::remove_file(&staging);
        anyhow::bail!("the copy holds {copied} of {original} recorded events, so it was discarded");
    }
    std::fs::rename(&staging, target)
        .map_err(|error| anyhow::anyhow!("place {}: {error}", target.display()))?;
    // Verified and in place: the workspace's copy may go. A sidecar left beside it
    // belongs to the file it was written for and would be stale without it.
    let _ = std::fs::remove_file(legacy);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(sidecar(legacy, suffix));
    }
    Ok(copied)
}

/// `path` with SQLite's suffix for one of its sidecar files.
fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// How many events a database holds, or 0 when it cannot be read as one.
fn rows_in(path: &Path) -> Result<u64> {
    let conn = Connection::open(path)
        .map_err(|error| anyhow::anyhow!("open {}: {error}", path.display()))?;
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .unwrap_or(0);
    Ok(count.max(0) as u64)
}

/// Keep a directory that may be inside a repository out of git.
///
/// The state directory is outside every repository, so this is for the one place
/// that can still be inside a checkout: the `.aivora` directory an older build
/// used, which the sink falls back to when the move fails. The guard is
/// create-new only, so a `.gitignore` the user has customized is never
/// overwritten, and it is a best effort: a failure here is not a reason to stop
/// recording.
fn keep_out_of_git(dir: &Path) {
    let guard = dir.join(".gitignore");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&guard)
    {
        use std::io::Write;
        let _ = writeln!(
            file,
            "# Aivora telemetry: prompts and tool output. Never commit."
        );
        let _ = writeln!(file, "*");
    }
}

fn usage_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionUsage> {
    Ok(SessionUsage {
        session: row.get(0)?,
        input_tokens: row.get::<_, i64>(1)?.max(0) as u64,
        output_tokens: row.get::<_, i64>(2)?.max(0) as u64,
        cached_tokens: row.get::<_, i64>(3)?.max(0) as u64,
        usage_events: row.get::<_, Option<i64>>(4)?.unwrap_or(0).max(0) as u64,
    })
}

/// Fill the projection columns for rows recorded before they
/// existed, by parsing their stored JSON once. Unparseable rows are
/// marked `unknown` so they are not rescanned on every open.
fn backfill_projections(conn: &Connection) -> Result<()> {
    let pending: Vec<(i64, String)> = {
        let mut stmt = conn.prepare("SELECT rowid, json FROM events WHERE kind IS NULL")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        out
    };
    for (rowid, json) in pending {
        match serde_json::from_str::<Envelope>(&json) {
            Ok(envelope) => {
                let (input, output, cached) = match &envelope.event {
                    Event::Usage { usage } => (
                        Some(usage.input_tokens as i64),
                        Some(usage.output_tokens as i64),
                        Some(usage.cached_tokens as i64),
                    ),
                    _ => (None, None, None),
                };
                conn.execute(
                    "UPDATE events SET kind = ?2, tool = ?3,
                        input_tokens = ?4, output_tokens = ?5, cached_tokens = ?6
                     WHERE rowid = ?1",
                    params![
                        rowid,
                        event_kind(&envelope.event),
                        event_tool(&envelope.event),
                        input,
                        output,
                        cached,
                    ],
                )?;
            }
            Err(_) => {
                conn.execute(
                    "UPDATE events SET kind = 'unknown' WHERE rowid = ?1",
                    params![rowid],
                )?;
            }
        }
    }
    Ok(())
}
