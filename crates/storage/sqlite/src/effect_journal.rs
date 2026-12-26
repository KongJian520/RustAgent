//! Transactional SQLite-backed [`EffectJournal`] surviving process restarts.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use harness_effect::{EffectJournal, EffectRecord, EffectState, PrepareDecision, PrepareParams};
use harness_protocol::{AgentId, EffectId, ProtocolError, SessionId};
use rusqlite::{params, Connection, OptionalExtension};

use crate::migrations::{open_disk_connection, open_memory_connection};

type RawRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

/// Transactional SQLite-backed [`EffectJournal`] surviving process restarts.
pub struct SqliteEffectJournal {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for SqliteEffectJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteEffectJournal")
            .finish_non_exhaustive()
    }
}

impl SqliteEffectJournal {
    /// Opens or initializes a SQLite effect journal at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if opening the database or running migrations fails.
    pub fn open(path: &Path) -> Result<Self, ProtocolError> {
        let conn = open_disk_connection(path)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens an in-memory SQLite effect journal (useful for fast transactional tests).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if initializing SQLite fails.
    pub fn open_in_memory() -> Result<Self, ProtocolError> {
        let conn = open_memory_connection()?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn query_by_key(
        conn: &Connection,
        idempotency_key: &str,
    ) -> Result<Option<EffectRecord>, ProtocolError> {
        conn.query_row(
            "SELECT id, idempotency_key, session_id, tool, args_hash, owner,
                    lease_expires_at_ms, state, bounded_result, artifact_path,
                    retryable_on_failure, updated_at_ms
             FROM effect_journal WHERE idempotency_key = ?1",
            params![idempotency_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                ))
            },
        )
        .optional()
        .map_err(|err| Self::sqlite_err(&err))?
        .map(Self::row_to_record)
        .transpose()
    }

    fn row_to_record(row: RawRow) -> Result<EffectRecord, ProtocolError> {
        let id = row
            .0
            .parse::<EffectId>()
            .map_err(|err| ProtocolError::Storage {
                message: format!("invalid effect_id in journal: {err}"),
            })?;
        let session_id = row
            .2
            .parse::<SessionId>()
            .map_err(|err| ProtocolError::Storage {
                message: format!("invalid session_id in journal: {err}"),
            })?;
        let owner = row
            .5
            .parse::<AgentId>()
            .map_err(|err| ProtocolError::Storage {
                message: format!("invalid agent_id in journal: {err}"),
            })?;
        Ok(EffectRecord {
            id,
            idempotency_key: row.1,
            session_id,
            tool: row.3,
            args_hash: row.4,
            owner,
            lease_expires_at_ms: row.6,
            state: row.7.parse::<EffectState>()?,
            bounded_result: row.8,
            artifact_path: row.9.map(PathBuf::from),
            retryable_on_failure: row.10 != 0,
            updated_at_ms: row.11,
        })
    }

    fn sqlite_err(err: &rusqlite::Error) -> ProtocolError {
        ProtocolError::Storage {
            message: format!("sqlite effect journal error: {err}"),
        }
    }
}

impl EffectJournal for SqliteEffectJournal {
    fn prepare_or_lookup(&self, req: &PrepareParams<'_>) -> Result<PrepareDecision, ProtocolError> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction().map_err(|err| Self::sqlite_err(&err))?;
        if let Some(mut existing) = Self::query_by_key(&tx, req.idempotency_key)? {
            let decision = existing.evaluate_existing(req.owner, req.lease_ms, req.now_ms);
            if matches!(decision, PrepareDecision::Proceed(_)) {
                tx.execute(
                    "UPDATE effect_journal
                     SET owner = ?1, lease_expires_at_ms = ?2, state = ?3, updated_at_ms = ?4
                     WHERE idempotency_key = ?5",
                    params![
                        existing.owner.to_string(),
                        existing.lease_expires_at_ms,
                        existing.state.as_str(),
                        existing.updated_at_ms,
                        req.idempotency_key
                    ],
                )
                .map_err(|err| Self::sqlite_err(&err))?;
            }
            tx.commit().map_err(|err| Self::sqlite_err(&err))?;
            return Ok(decision);
        }

        let rec = EffectRecord::new_prepared(req);
        tx.execute(
            "INSERT INTO effect_journal (
                id, idempotency_key, session_id, tool, args_hash, owner,
                lease_expires_at_ms, state, bounded_result, artifact_path,
                retryable_on_failure, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                rec.id.to_string(),
                rec.idempotency_key,
                rec.session_id.to_string(),
                rec.tool,
                rec.args_hash,
                rec.owner.to_string(),
                rec.lease_expires_at_ms,
                rec.state.as_str(),
                rec.bounded_result,
                rec.artifact_path.as_ref().map(|p| p.display().to_string()),
                i64::from(rec.retryable_on_failure),
                rec.updated_at_ms,
            ],
        )
        .map_err(|err| Self::sqlite_err(&err))?;
        tx.commit().map_err(|err| Self::sqlite_err(&err))?;
        Ok(PrepareDecision::Proceed(rec))
    }

    fn mark_dispatched(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![EffectState::Dispatched.as_str(), now_ms, id.to_string()],
        )
        .map_err(|err| Self::sqlite_err(&err))?;
        Ok(())
    }

    fn mark_completed(
        &self,
        id: &EffectId,
        bounded_result: String,
        artifact_path: Option<PathBuf>,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal
             SET state = ?1, bounded_result = ?2, artifact_path = ?3, updated_at_ms = ?4
             WHERE id = ?5",
            params![
                EffectState::Completed.as_str(),
                bounded_result,
                artifact_path.as_ref().map(|p| p.display().to_string()),
                now_ms,
                id.to_string()
            ],
        )
        .map_err(|err| Self::sqlite_err(&err))?;
        Ok(())
    }

    fn mark_failed(
        &self,
        id: &EffectId,
        bounded_summary: String,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal
             SET state = ?1, bounded_result = ?2, updated_at_ms = ?3
             WHERE id = ?4",
            params![
                EffectState::Failed.as_str(),
                bounded_summary,
                now_ms,
                id.to_string()
            ],
        )
        .map_err(|err| Self::sqlite_err(&err))?;
        Ok(())
    }

    fn mark_unknown(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![EffectState::Unknown.as_str(), now_ms, id.to_string()],
        )
        .map_err(|err| Self::sqlite_err(&err))?;
        Ok(())
    }

    fn recover_dispatched_as_unknown(&self, now_ms: i64) -> Result<usize, ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let updated = conn
            .execute(
                "UPDATE effect_journal SET state = ?1, updated_at_ms = ?2 WHERE state = ?3",
                params![
                    EffectState::Unknown.as_str(),
                    now_ms,
                    EffectState::Dispatched.as_str()
                ],
            )
            .map_err(|err| Self::sqlite_err(&err))?;
        Ok(updated)
    }

    fn get_by_key(&self, idempotency_key: &str) -> Result<Option<EffectRecord>, ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        Self::query_by_key(&conn, idempotency_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_journal_enables_wal_mode() {
        let dir = std::env::temp_dir().join(format!("harness-effect-wal-{}", SessionId::new()));
        let db_path = dir.join("effects.sqlite");
        let journal = SqliteEffectJournal::open(&db_path).expect("open disk journal");
        let mode: String = journal
            .conn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .expect("query journal_mode");
        assert!(
            mode.eq_ignore_ascii_case("wal"),
            "expected WAL journal mode, got {mode}"
        );
        drop(journal);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_restart_recovery_marks_dispatched_as_unknown_and_enforces_single_owner() {
        let journal = SqliteEffectJournal::open_in_memory().expect("sqlite");
        let sid = SessionId::new();
        let owner_a = AgentId::new();
        let owner_b = AgentId::new();

        let p1 = journal
            .prepare_or_lookup(&PrepareParams {
                idempotency_key: "k1",
                session_id: sid,
                tool: "deploy",
                args_hash: "hash",
                owner: owner_a,
                lease_ms: 30_000,
                retryable_on_failure: false,
                now_ms: 1_000,
            })
            .expect("p1");
        let PrepareDecision::Proceed(rec) = p1 else {
            panic!("expected proceed");
        };

        let p2 = journal
            .prepare_or_lookup(&PrepareParams {
                idempotency_key: "k1",
                session_id: sid,
                tool: "deploy",
                args_hash: "hash",
                owner: owner_b,
                lease_ms: 30_000,
                retryable_on_failure: false,
                now_ms: 2_000,
            })
            .expect("p2");
        assert!(matches!(
            p2,
            PrepareDecision::RejectOwnershipConflict { .. }
        ));

        journal.mark_dispatched(&rec.id, 2_500).expect("dispatch");
        let recovered = journal
            .recover_dispatched_as_unknown(3_000)
            .expect("recover");
        assert_eq!(recovered, 1);

        let after = journal.get_by_key("k1").expect("get").expect("exists");
        assert_eq!(after.state, EffectState::Unknown);
    }
}
