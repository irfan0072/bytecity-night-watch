//! SQLite persistence (WAL). Snapshots are written in batches by the flush loop, not per event.

use super::snapshot::Snapshot;
use rusqlite::{params, Connection};
use std::path::Path;

pub struct Store {
    conn: Connection,
}

fn now_ms() -> i64 {
    crate::session::manager::now_ms()
}

impl Store {
    pub fn open(path: &str) -> rusqlite::Result<Store> {
        if path != ":memory:" {
            if let Some(dir) = Path::new(path).parent() {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS sessions (
               session_id TEXT PRIMARY KEY,
               snapshot_json TEXT NOT NULL,
               updated_at INTEGER NOT NULL
             );",
        )?;
        Ok(Store { conn })
    }

    /// Writes many snapshots in one transaction.
    pub fn save_many(&mut self, rows: &[(String, String)]) -> rusqlite::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO sessions (session_id, snapshot_json, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id) DO UPDATE SET snapshot_json = excluded.snapshot_json, updated_at = excluded.updated_at",
            )?;
            let now = now_ms();
            for (id, json) in rows {
                stmt.execute(params![id, json, now])?;
            }
        }
        tx.commit()
    }

    pub fn delete(&mut self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM sessions WHERE session_id = ?1", params![id])?;
        Ok(())
    }

    /// Loads every stored night. A row that no longer parses is skipped with a warning.
    pub fn load_all(&self) -> rusqlite::Result<Vec<Snapshot>> {
        let mut stmt = self.conn.prepare("SELECT session_id, snapshot_json FROM sessions")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, json) = row?;
            match serde_json::from_str::<Snapshot>(&json) {
                Ok(s) => out.push(s),
                Err(e) => eprintln!("[store] skipping session {id}: {e}"),
            }
        }
        Ok(out)
    }
}
