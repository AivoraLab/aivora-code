//! Durable sessions: an append-only event log plus the message
//! history needed to resume, in one SQLite file under ~/.aivora.

use anyhow::Result;
use rusqlite::{params, Connection};
use std::path::Path;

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
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY, cwd TEXT NOT NULL, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS events (
                session TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL,
                PRIMARY KEY (session, seq));
             CREATE TABLE IF NOT EXISTS messages (
                session TEXT NOT NULL, idx INTEGER NOT NULL, json TEXT NOT NULL,
                PRIMARY KEY (session, idx));",
        )?;
        Ok(Self { conn })
    }

    pub fn create_session(&self, id: &str, cwd: &str) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.conn.execute(
            "INSERT OR IGNORE INTO sessions (id, cwd, created_at) VALUES (?1, ?2, ?3)",
            params![id, cwd, now],
        )?;
        Ok(())
    }

    pub fn append_event(&self, session: &str, seq: u64, json: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO events (session, seq, json) VALUES (?1, ?2, ?3)",
            params![session, seq as i64, json],
        )?;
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

    pub fn replace_messages(&self, session: &str, messages: &[String]) -> Result<()> {
        self.conn.execute("DELETE FROM messages WHERE session = ?1", params![session])?;
        for (i, m) in messages.iter().enumerate() {
            self.conn.execute(
                "INSERT INTO messages (session, idx, json) VALUES (?1, ?2, ?3)",
                params![session, i as i64, m],
            )?;
        }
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
}
