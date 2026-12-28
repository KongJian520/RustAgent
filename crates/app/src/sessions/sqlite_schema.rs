//! SQLite schema initialization and migrations for [`SqliteSessionStore`](super::sqlite_store::SqliteSessionStore).

use harness_core::SessionStoreError;
use rusqlite::{Connection, TransactionBehavior};

const CURRENT_SCHEMA_VERSION: i64 = 4;

const SCHEMA_V1: &str = r"
CREATE TABLE IF NOT EXISTS sessions (
    id              TEXT PRIMARY KEY NOT NULL,
    title           TEXT,
    status          TEXT NOT NULL,
    turn_status     TEXT NOT NULL,
    active_turn_id  TEXT,
    provider_id     TEXT NOT NULL,
    model_id        TEXT NOT NULL,
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    last_seq        INTEGER NOT NULL DEFAULT 0,
    messages_json   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_events (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL,
    turn_id         TEXT,
    created_at_ms   INTEGER NOT NULL,
    event_type      TEXT NOT NULL,
    event_json      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_events_session_seq
ON session_events(session_id, seq);
";

/// Configures connection pragmas for durable single-writer operation.
pub(super) fn configure_connection(conn: &Connection) -> Result<(), SessionStoreError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(backend_err)
}

/// Applies idempotent schema migrations using `PRAGMA user_version`.
pub(super) fn migrate(conn: &mut Connection) -> Result<(), SessionStoreError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(backend_err)?;

    if version > CURRENT_SCHEMA_VERSION {
        return Err(SessionStoreError::Backend(format!(
            "unsupported session schema version {version} (expected <= {CURRENT_SCHEMA_VERSION})"
        )));
    }

    if version < 1 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch(SCHEMA_V1).map_err(backend_err)?;
        tx.pragma_update(None, "user_version", 1_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 2 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch("ALTER TABLE sessions ADD COLUMN usage_json TEXT;")
            .map_err(backend_err)?;
        tx.pragma_update(None, "user_version", 2_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 3 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch(
            "ALTER TABLE sessions ADD COLUMN preset_id TEXT NOT NULL DEFAULT 'standard';",
        )
        .map_err(backend_err)?;
        tx.pragma_update(None, "user_version", 3_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 4 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch("ALTER TABLE sessions ADD COLUMN compaction_json TEXT;")
            .map_err(backend_err)?;
        tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    Ok(())
}

pub(super) fn backend_err(error: impl std::fmt::Display) -> SessionStoreError {
    SessionStoreError::Backend(error.to_string())
}
