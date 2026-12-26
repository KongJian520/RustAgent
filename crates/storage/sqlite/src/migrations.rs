//! Unified SQLite connection setup and versioned schema migrations.
//!
//! All SQLite persistence in the workspace (`sessions`, `runtime_state`, `effect_journal`,
//! `plan_snapshots`) flows through this module so PRAGMAs and schema versions stay consistent.

use std::path::Path;

use harness_protocol::{now_unix_ms, ProtocolError};
use rusqlite::{params, Connection, OptionalExtension};

const MIGRATIONS: &[(i64, &str, &str)] = &[
    (
        1,
        "core_state",
        "
        CREATE TABLE IF NOT EXISTS sessions (
            session_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            head_event_id TEXT,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agents (
            agent_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            record_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_agents_session ON agents(session_id, created_at_ms);

        CREATE TABLE IF NOT EXISTS approval_memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL,
            session_id TEXT,
            tool TEXT NOT NULL,
            pattern TEXT NOT NULL,
            entry_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_approvals_scope ON approval_memories(scope, session_id);

        CREATE TABLE IF NOT EXISTS tasks (
            task_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            version INTEGER NOT NULL,
            task_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_tasks_session ON tasks(session_id);

        CREATE TABLE IF NOT EXISTS mailbox_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            timestamp_ms INTEGER NOT NULL,
            message_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_mailbox_session ON mailbox_messages(session_id, id);

        CREATE TABLE IF NOT EXISTS runtime_state (
            namespace TEXT NOT NULL,
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            PRIMARY KEY (namespace, key)
        );
        ",
    ),
    (
        2,
        "effect_journal",
        "
        CREATE TABLE IF NOT EXISTS effect_journal (
            id TEXT NOT NULL UNIQUE,
            idempotency_key TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            tool TEXT NOT NULL,
            args_hash TEXT NOT NULL,
            owner TEXT NOT NULL,
            lease_expires_at_ms INTEGER NOT NULL,
            state TEXT NOT NULL,
            bounded_result TEXT,
            artifact_path TEXT,
            retryable_on_failure INTEGER NOT NULL DEFAULT 0,
            updated_at_ms INTEGER NOT NULL
        );
        ",
    ),
    (
        3,
        "plan_snapshots",
        "
        CREATE TABLE IF NOT EXISTS plan_snapshots (
            plan_key TEXT PRIMARY KEY,
            state_json TEXT NOT NULL
        );
        ",
    ),
];

fn storage_err(err: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::Storage {
        message: err.to_string(),
    }
}

/// Opens a disk-backed SQLite database with WAL mode, busy timeout, foreign keys,
/// and applies all pending versioned schema migrations.
///
/// # Errors
///
/// Returns [`ProtocolError::Storage`] on directory creation, open, PRAGMA, or migration failure.
pub(crate) fn open_disk_connection(path: &Path) -> Result<Connection, ProtocolError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| ProtocolError::Storage {
            message: format!("failed to create directory {}: {err}", parent.display()),
        })?;
    }
    let conn = Connection::open(path).map_err(storage_err)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(storage_err)?;
    apply_migrations(&conn)?;
    Ok(conn)
}

/// Opens an in-memory SQLite database with busy timeout, foreign keys, and all schema migrations.
///
/// # Errors
///
/// Returns [`ProtocolError::Storage`] on open, PRAGMA, or migration failure.
pub(crate) fn open_memory_connection() -> Result<Connection, ProtocolError> {
    let conn = Connection::open_in_memory().map_err(storage_err)?;
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(storage_err)?;
    apply_migrations(&conn)?;
    Ok(conn)
}

fn apply_migrations(conn: &Connection) -> Result<(), ProtocolError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at_ms INTEGER NOT NULL
        );",
    )
    .map_err(storage_err)?;

    for &(version, name, sql) in MIGRATIONS {
        let already_applied: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = ?1",
                params![version],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_err)?;
        if already_applied.is_some() {
            continue;
        }
        conn.execute_batch(sql).map_err(storage_err)?;
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![version, name, now_unix_ms()],
        )
        .map_err(storage_err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_apply_idempotently_and_record_versions() {
        let conn = open_memory_connection().expect("open memory");
        apply_migrations(&conn).expect("idempotent re-run");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .expect("count");
        assert_eq!(count, i64::try_from(MIGRATIONS.len()).unwrap_or(0));
    }
}
