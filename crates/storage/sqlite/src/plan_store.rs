//! Transactional SQLite-backed [`PlanStore`] ensuring atomic claims and durable cancellation history.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use harness_plan::{CancelledPlanItem, PlanConfig, PlanItem, PlanState, PlanStore, WaitCondition};
use harness_protocol::{AgentId, PlanItemId, ProtocolError, SessionId, event_kind, record_audit};
use rusqlite::{Connection, OptionalExtension, params};

use crate::migrations::{open_disk_connection, open_memory_connection};

/// Transactional SQLite-backed [`PlanStore`] ensuring atomic claims and durable cancellation history.
pub struct SqlitePlanStore {
    conn: Mutex<Connection>,
    plan_key: String,
    default_config: PlanConfig,
}

impl std::fmt::Debug for SqlitePlanStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePlanStore")
            .field("plan_key", &self.plan_key)
            .finish_non_exhaustive()
    }
}

impl SqlitePlanStore {
    /// Opens or initializes a SQLite plan store at `path` for logical `plan_key`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on database initialization errors.
    pub fn open(
        path: &Path,
        plan_key: impl Into<String>,
        default_config: PlanConfig,
    ) -> Result<Self, ProtocolError> {
        let conn = open_disk_connection(path)?;
        Ok(Self {
            conn: Mutex::new(conn),
            plan_key: plan_key.into(),
            default_config,
        })
    }

    /// Opens an in-memory SQLite plan store (for transactional tests).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on SQLite error.
    pub fn open_in_memory(
        plan_key: impl Into<String>,
        default_config: PlanConfig,
    ) -> Result<Self, ProtocolError> {
        let conn = open_memory_connection()?;
        Ok(Self {
            conn: Mutex::new(conn),
            plan_key: plan_key.into(),
            default_config,
        })
    }

    fn load_from_conn(&self, conn: &Connection) -> Result<PlanState, ProtocolError> {
        let raw: Option<String> = conn
            .query_row(
                "SELECT state_json FROM plan_snapshots WHERE plan_key = ?1",
                params![self.plan_key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| sql_err(&err))?;
        match raw {
            Some(json) => serde_json::from_str(&json).map_err(|err| ProtocolError::Storage {
                message: format!("failed to deserialize plan state: {err}"),
            }),
            None => Ok(PlanState::new(self.default_config)),
        }
    }

    fn save_to_conn(&self, conn: &Connection, state: &PlanState) -> Result<(), ProtocolError> {
        let json = serde_json::to_string(state).map_err(|err| ProtocolError::Storage {
            message: format!("failed to serialize plan state: {err}"),
        })?;
        conn.execute(
            "INSERT INTO plan_snapshots (plan_key, state_json) VALUES (?1, ?2)
             ON CONFLICT(plan_key) DO UPDATE SET state_json = excluded.state_json",
            params![self.plan_key, json],
        )
        .map_err(|err| sql_err(&err))?;
        Ok(())
    }
}

fn sql_err(err: &rusqlite::Error) -> ProtocolError {
    ProtocolError::Storage {
        message: format!("sqlite plan store error: {err}"),
    }
}

impl PlanStore for SqlitePlanStore {
    fn load(&self) -> Result<PlanState, ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        self.load_from_conn(&conn)
    }

    fn mutate<R>(
        &self,
        f: impl FnOnce(&mut PlanState) -> Result<R, ProtocolError>,
    ) -> Result<R, ProtocolError> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction().map_err(|err| sql_err(&err))?;
        let mut state = self.load_from_conn(&tx)?;
        let out = f(&mut state)?;
        self.save_to_conn(&tx, &state)?;
        tx.commit().map_err(|err| sql_err(&err))?;
        Ok(out)
    }

    fn claim_next(
        &self,
        session_id: SessionId,
        agent_id: AgentId,
        now_ms: i64,
    ) -> Result<Option<PlanItem>, ProtocolError> {
        let claimed = self.mutate(|state| Ok(state.claim_next(agent_id, now_ms)))?;
        if let Some(item) = &claimed {
            record_audit(
                event_kind::PLAN_CLAIMED,
                Some(session_id),
                Some(agent_id),
                None,
                serde_json::json!({ "plan_item_id": item.id, "key": item.key, "lane": item.lane }),
            );
        }
        Ok(claimed)
    }

    fn resolve_wait(
        &self,
        session_id: SessionId,
        condition: &WaitCondition,
    ) -> Result<Vec<PlanItemId>, ProtocolError> {
        let promoted = self.mutate(|state| Ok(state.resolve_wait(condition)))?;
        if !promoted.is_empty() {
            record_audit(
                event_kind::PLAN_CHANGED,
                Some(session_id),
                None,
                None,
                serde_json::json!({ "action": "wait_resolved", "promoted": promoted }),
            );
        }
        Ok(promoted)
    }

    fn cancel_item(
        &self,
        session_id: SessionId,
        id: PlanItemId,
        reason: &str,
        cancelled_by: &str,
        now_ms: i64,
    ) -> Result<CancelledPlanItem, ProtocolError> {
        let rec = self.mutate(|state| state.cancel_item(id, reason, cancelled_by, now_ms))?;
        record_audit(
            event_kind::PLAN_CANCELLED,
            Some(session_id),
            None,
            None,
            serde_json::json!({ "plan_item_id": id, "reason": reason, "cancelled_by": cancelled_by }),
        );
        Ok(rec)
    }
}

#[cfg(test)]
mod tests {
    use harness_plan::PlanItemStatus;
    use harness_protocol::JobId;

    use super::*;

    #[test]
    fn disk_plan_store_enables_wal_mode() {
        let dir = std::env::temp_dir().join(format!("harness-plan-wal-{}", SessionId::new()));
        let db_path = dir.join("plan.sqlite");
        let store =
            SqlitePlanStore::open(&db_path, "test-plan", PlanConfig::default()).expect("open");
        let mode: String = store
            .conn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .expect("query journal_mode");
        assert!(
            mode.eq_ignore_ascii_case("wal"),
            "expected WAL journal mode, got {mode}"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_condition_blocks_item_until_resolved_and_sqlite_persists_atomically() {
        let store = SqlitePlanStore::open_in_memory("s1", PlanConfig::default()).expect("sqlite");
        let sid = SessionId::new();
        let job_id = JobId::new();
        let make = |key: &str, lane: &str| PlanItem {
            id: PlanItemId::new(),
            key: key.into(),
            title: format!("Task {key}"),
            description: String::new(),
            phase: "p1".into(),
            lane: lane.into(),
            status: PlanItemStatus::Pending,
            priority: 0,
            after: Vec::new(),
            waiting_on: None,
            owner: None,
            lease_expires_at_ms: None,
        };
        let i1 = make("build", "ci");
        let i1_id = i1.id;
        let i2 = make("docs", "docs");

        store
            .mutate(|state| {
                state.add_item(i1)?;
                state.add_item(i2)?;
                state.set_waiting_on(i1_id, Some(WaitCondition::Job(job_id)))
            })
            .expect("setup");

        let claimed = store
            .claim_next(sid, AgentId::new(), 1_000)
            .expect("claim")
            .expect("docs claimed");
        assert_eq!(claimed.key, "docs");

        let promoted = store
            .resolve_wait(sid, &WaitCondition::Job(job_id))
            .expect("resolve");
        assert_eq!(promoted, vec![i1_id]);
        let next = store
            .claim_next(sid, AgentId::new(), 1_100)
            .expect("claim build")
            .expect("build claimed");
        assert_eq!(next.key, "build");
    }
}
