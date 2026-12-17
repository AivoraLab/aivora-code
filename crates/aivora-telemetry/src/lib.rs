//! Project-local telemetry sink: every protocol event is also
//! appended to `.aivora/events.sqlite` inside the project, so the
//! history travels with the code and can be queried with plain SQL.
//!
//! Recordings can contain prompts and tool output: never commit
//! `.aivora/`. Opening the sink drops a `.aivora/.gitignore`
//! containing `*` (only when absent) so the directory stays out of
//! git even in projects whose root `.gitignore` forgets it.
//!
//! Deferred, deliberately not built yet: a separate daemon-owned
//! event database aggregating every project.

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

pub struct TelemetrySink {
    conn: Connection,
    pub path: PathBuf,
}

impl TelemetrySink {
    /// Where the sink for `project_dir` lives, without creating it.
    pub fn events_path(project_dir: &Path) -> PathBuf {
        project_dir.join(".aivora").join("events.sqlite")
    }

    /// Open (creating if needed) `<project_dir>/.aivora/events.sqlite`.
    /// Creation is idempotent and safe to race: directory creation
    /// tolerates an existing directory, the `.gitignore` guard is
    /// create-new only, and WAL plus a busy timeout let two
    /// processes append at once. If `.aivora` exists as a plain
    /// file, this errors rather than deleting anything.
    pub fn open(project_dir: &Path) -> Result<Self> {
        let dir = project_dir.join(".aivora");
        std::fs::create_dir_all(&dir)?;
        // Never-commit guard, best effort: never overwrite a
        // .gitignore the user may have customized.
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
        let path = dir.join("events.sqlite");
        let conn = Connection::open(&path)?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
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
        Ok(Self { conn, path })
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
            "INSERT OR REPLACE INTO events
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
