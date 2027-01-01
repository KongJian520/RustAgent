//! SQLite schema initialization and migrations for [`SqliteSessionStore`](super::sqlite_store::SqliteSessionStore).
//!
//! Schema DDL lives in numbered `.sql` files under `crates/core/migrations/`
//! and is embedded at compile time via `include_str!`, tracked by SQLite's
//! native `PRAGMA user_version` (ready for drop-in `rusqlite_migration` adoption
//! once it supports `rusqlite 0.44`).

use crate::SessionStoreError;
use rusqlite::{Connection, Transaction, TransactionBehavior};

const CURRENT_SCHEMA_VERSION: i64 = 11;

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

const PRE_V6_MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/0001_initial_schema.sql")),
    (2, include_str!("../../migrations/0002_add_usage_json.sql")),
    (3, include_str!("../../migrations/0003_add_preset_id.sql")),
    (
        4,
        include_str!("../../migrations/0004_add_compaction_json.sql"),
    ),
    (
        5,
        include_str!("../../migrations/0005_session_local_seq.sql"),
    ),
];

const V6_SQL: &str = include_str!("../../migrations/0006_add_workspace_and_prompt.sql");

const POST_V6_MIGRATIONS: &[(i64, &str)] = &[
    (
        7,
        include_str!("../../migrations/0007_add_extra_roots_json.sql"),
    ),
    (
        8,
        include_str!("../../migrations/0008_session_list_index.sql"),
    ),
    (9, include_str!("../../migrations/0009_tool_audit_logs.sql")),
    (10, include_str!("../../migrations/0010_add_tree_json.sql")),
    (
        CURRENT_SCHEMA_VERSION,
        include_str!("../../migrations/0011_add_todos_json.sql"),
    ),
];

fn run_migration<F>(
    conn: &mut Connection,
    target_version: i64,
    apply: F,
) -> Result<(), SessionStoreError>
where
    F: FnOnce(&Transaction<'_>) -> Result<(), SessionStoreError>,
{
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(backend_err)?;
    apply(&tx)?;
    tx.pragma_update(None, "user_version", target_version)
        .map_err(backend_err)?;
    tx.commit().map_err(backend_err)?;
    Ok(())
}

fn run_sql_migration(
    conn: &mut Connection,
    target_version: i64,
    sql: &str,
) -> Result<(), SessionStoreError> {
    run_migration(conn, target_version, |tx| {
        tx.execute_batch(sql).map_err(backend_err)
    })
}

/// Applies idempotent schema migrations using `PRAGMA user_version`.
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

    for &(target, sql) in PRE_V6_MIGRATIONS {
        if version < target {
            run_sql_migration(conn, target, sql)?;
        }
    }

    if version < 6 {
        run_migration(conn, 6, |tx| {
            tx.execute_batch(V6_SQL).map_err(backend_err)?;
            tx.execute(
                "UPDATE sessions SET workspace_root = ?1 WHERE workspace_root = ''",
                [legacy_workspace_root],
            )
            .map_err(backend_err)?;
            Ok(())
        })?;
    }

    for &(target, sql) in POST_V6_MIGRATIONS {
        if version < target {
            run_sql_migration(conn, target, sql)?;
        }
    }

    Ok(())
}

pub(super) fn backend_err(error: impl std::fmt::Display) -> SessionStoreError {
    SessionStoreError::Backend(error.to_string())
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{CURRENT_SCHEMA_VERSION, POST_V6_MIGRATIONS, PRE_V6_MIGRATIONS, migrate};

    #[test]
    fn migrations_have_contiguous_versions_and_apply_cleanly_to_fresh_db() {
        let mut versions: Vec<i64> = PRE_V6_MIGRATIONS.iter().map(|&(v, _)| v).collect();
        versions.push(6);
        versions.extend(POST_V6_MIGRATIONS.iter().map(|&(v, _)| v));
        let expected: Vec<i64> = (1..=CURRENT_SCHEMA_VERSION).collect();
        assert_eq!(versions, expected);

        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        migrate(&mut conn, "/tmp/legacy").expect("initial migrate");
        migrate(&mut conn, "/tmp/legacy").expect("idempotent re-migrate");

        let final_version: i64 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .expect("read user_version");
        assert_eq!(final_version, CURRENT_SCHEMA_VERSION);
    }
}
