//! Project-local telemetry sink, atel-style: every protocol event is
//! also appended to .aivora/events.sqlite inside the project, so the
//! history travels with the code and can be queried with plain SQL.
//! Recordings can contain prompts and tool output: never commit .aivora/.

use anyhow::Result;
use aivora_protocol::Envelope;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

pub struct TelemetrySink {
    conn: Connection,
    pub path: PathBuf,
}

impl TelemetrySink {
    pub fn open(project_dir: &Path) -> Result<Self> {
        let dir = project_dir.join(".aivora");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("events.sqlite");
        let conn = Connection::open(&path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                session TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL,
                PRIMARY KEY (session, seq));",
        )?;
        Ok(Self { conn, path })
    }

    pub fn record(&self, envelope: &Envelope) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO events (session, seq, json) VALUES (?1, ?2, ?3)",
            params![envelope.session, envelope.seq as i64, envelope.to_json()],
        )?;
        Ok(())
    }

    /// Most recent events as JSON lines, oldest first. Query stub for
    /// a future `aivora telemetry` command; SQL works today.
    pub fn recent(&self, limit: u32) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM (SELECT rowid, json FROM events ORDER BY rowid DESC LIMIT ?1)
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![limit], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}
