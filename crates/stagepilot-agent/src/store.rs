//! SQLite persistence. No raw bearer, arguments, response text or error messages enter the DB.

use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub struct Store(Mutex<Connection>);

/// What every store call returns, so callers need no SQLite crate of their own.
pub type Result<T> = rusqlite::Result<T>;

pub const AUDIT_RETENTION_SECONDS: i64 = 30 * 24 * 60 * 60;
pub const MAX_AUDIT_ROWS: usize = 100;

#[derive(Serialize)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: i64,
    pub token_id: Option<i64>,
    pub tool: String,
    pub ok: bool,
    pub status: u16,
    pub bytes: u32,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Store {
    pub fn open(path: Option<&Path>) -> rusqlite::Result<Self> {
        let mut db = match path {
            Some(path) => {
                // Fail closed if we cannot secure the file, including an existing database.
                let prepare = || -> std::io::Result<()> {
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        fs::create_dir_all(parent)?;
                    }
                    let mut opts = OpenOptions::new();
                    opts.write(true).create(true).truncate(false);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        opts.mode(0o600);
                    }
                    let file = opts.open(path)?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        file.set_permissions(fs::Permissions::from_mode(0o600))?;
                    }
                    drop(file);
                    Ok(())
                };
                prepare().map_err(|_| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
                Connection::open(path)?
            }
            None => Connection::open_in_memory()?,
        };
        db.busy_timeout(Duration::from_secs(1))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER PRIMARY KEY CHECK (version >= 0));")?;
        let version: i64 = tx.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )?;
        if version > 10 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        if version < 1 {
            tx.execute_batch(
                "CREATE TABLE tokens (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
                   hash BLOB NOT NULL CHECK(length(hash)=32), scopes TEXT NOT NULL CHECK(scopes IN ('read','propose')),
                   created_at INTEGER NOT NULL, expires_at INTEGER, revoked_at INTEGER, last_used_at INTEGER);
                 CREATE TABLE audit (id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, token_id INTEGER,
                   tool TEXT NOT NULL, ok INTEGER NOT NULL, status INTEGER NOT NULL, bytes INTEGER NOT NULL);
                 CREATE INDEX audit_ts ON audit(ts);
                 CREATE INDEX tokens_active ON tokens(expires_at) WHERE revoked_at IS NULL;
                 INSERT INTO schema_version VALUES (1);",
            )?;
        }
        if version < 2 {
            crate::proposals::migrate_v2(&tx)?;
        }
        if version < 3 {
            crate::proposals::migrate_v3(&tx)?;
        }
        if version < 4 {
            crate::journal::migrate_v4(&tx)?;
        }
        if version < 5 {
            crate::routines::migrate_v5(&tx)?;
        }
        if version < 6 {
            crate::oauth::migrate_v6(&tx)?;
        }
        if version < 7 {
            crate::proposals::migrate_v7(&tx)?;
        }
        if version < 8 {
            crate::lights_snapshots::migrate_v8(&tx)?;
        }
        if version < 9 {
            crate::order_snapshots::migrate_v9(&tx)?;
        }
        if version < 10 {
            crate::connection_snapshots::migrate_v10(&tx)?;
        }
        // A restart never silently re-runs anything that was approved or running.
        crate::proposals::recover_and_trim(&tx, now())?;
        tx.execute(
            "DELETE FROM audit WHERE ts <= ?1",
            [now() - AUDIT_RETENTION_SECONDS],
        )?;
        tx.commit()?;
        Ok(Self(Mutex::new(db)))
    }

    pub(crate) fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Only pass a registered tool name or a static label, never a request path or arguments.
    pub fn record(
        &self,
        ts: i64,
        id: Option<i64>,
        tool: &'static str,
        status: u16,
        bytes: u32,
    ) -> rusqlite::Result<()> {
        let tx = self.db();
        tx.execute(
            "DELETE FROM audit WHERE ts <= ?1",
            [ts - AUDIT_RETENTION_SECONDS],
        )?;
        tx.execute(
            "INSERT INTO audit(ts,token_id,tool,ok,status,bytes) VALUES (?1,?2,?3,?4,?5,?6)",
            params![ts, id, tool, (200..300).contains(&status), status, bytes],
        )?;
        Ok(())
    }

    pub fn audit(&self, ts: i64, limit: usize) -> rusqlite::Result<Vec<AuditEntry>> {
        let db = self.db();
        db.execute(
            "DELETE FROM audit WHERE ts <= ?1",
            [ts - AUDIT_RETENTION_SECONDS],
        )?;
        let mut stmt = db.prepare(
            "SELECT id,ts,token_id,tool,ok,status,bytes FROM audit ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit.min(MAX_AUDIT_ROWS) as u32], |r| {
            Ok(AuditEntry {
                id: r.get(0)?,
                ts: r.get(1)?,
                token_id: r.get(2)?,
                tool: r.get(3)?,
                ok: r.get(4)?,
                status: r.get(5)?,
                bytes: r.get(6)?,
            })
        })?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_expires_at_thirty_days_and_is_bounded() {
        let store = Store::open(None).unwrap();
        let now = now();
        store
            .record(now - AUDIT_RETENTION_SECONDS, None, "expired", 401, 0)
            .unwrap();
        store
            .record(now - AUDIT_RETENTION_SECONDS + 1, None, "keep", 401, 0)
            .unwrap();
        let entries = store.audit(now, usize::MAX).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].tool, "keep");
        for _ in 0..MAX_AUDIT_ROWS {
            store.record(now, Some(3), "test", 200, 99).unwrap();
        }
        assert_eq!(store.audit(now, usize::MAX).unwrap().len(), MAX_AUDIT_ROWS);
    }
}
