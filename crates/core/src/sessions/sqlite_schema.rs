//! SQLite schema initialization and migrations for [`SqliteSessionStore`](super::sqlite_store::SqliteSessionStore).

use crate::SessionStoreError;
use rusqlite::{Connection, TransactionBehavior};

const CURRENT_SCHEMA_VERSION: i64 = 8;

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
#[expect(
    clippy::too_many_lines,
    reason = "sequential schema migrations are clearer in one versioned function"
)]
pub(super) fn migrate(
    conn: &mut Connection,
    legacy_workspace_root: &str,
) -> Result<(), SessionStoreError> {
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
        // v4 must not claim the final schema version: if the process stops
        // before the v5 table rebuild commits, the next open must still run v5.
        tx.pragma_update(None, "user_version", 4_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 5 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch(
            "CREATE TABLE session_events_v5 (
                 session_id      TEXT NOT NULL,
                 seq             INTEGER NOT NULL,
                 turn_id         TEXT,
                 created_at_ms   INTEGER NOT NULL,
                 event_type      TEXT NOT NULL,
                 event_json      TEXT NOT NULL,
                 PRIMARY KEY (session_id, seq)
             );
             INSERT INTO session_events_v5 (
                 session_id, seq, turn_id, created_at_ms, event_type, event_json
             )
             SELECT
                 session_id,
                 ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY seq),
                 turn_id, created_at_ms, event_type, event_json
             FROM session_events;
             DROP TABLE session_events;
             ALTER TABLE session_events_v5 RENAME TO session_events;
             CREATE INDEX IF NOT EXISTS idx_session_events_session_seq
             ON session_events(session_id, seq);
             UPDATE sessions
             SET last_seq = COALESCE(
                 (SELECT MAX(seq) FROM session_events
                  WHERE session_events.session_id = sessions.id),
                 0
             );",
        )
        .map_err(backend_err)?;
        tx.pragma_update(None, "user_version", 5_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 6 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch(
            "ALTER TABLE sessions ADD COLUMN workspace_root TEXT NOT NULL DEFAULT '';
             ALTER TABLE sessions ADD COLUMN system_prompt_override TEXT;",
        )
        .map_err(backend_err)?;
        tx.execute(
            "UPDATE sessions SET workspace_root = ?1 WHERE workspace_root = ''",
            [legacy_workspace_root],
        )
        .map_err(backend_err)?;
        tx.pragma_update(None, "user_version", 6_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 7 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch(
            "ALTER TABLE sessions ADD COLUMN extra_roots_json TEXT NOT NULL DEFAULT '[]';",
        )
        .map_err(backend_err)?;
        tx.pragma_update(None, "user_version", 7_i64)
            .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;
    }

    if version < 8 {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;
        tx.execute_batch(
            "DROP INDEX IF EXISTS idx_session_events_session_seq;
             CREATE INDEX IF NOT EXISTS idx_sessions_updated_at_id
             ON sessions(updated_at_ms DESC, id ASC);",
        )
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
