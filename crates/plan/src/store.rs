//! Persistence backends (`InMemoryPlanStore` and `SqlitePlanStore`) for [`PlanState`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use harness_protocol::{AgentId, PlanItemId, ProtocolError, SessionId, event_kind, record_audit};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{CancelledPlanItem, PlanConfig, PlanItem, PlanState, WaitCondition};

/// Persistence and atomic scheduling contract for a session's plan.
pub trait PlanStore: Send + Sync + 'static {
    /// Loads a snapshot of the current [`PlanState`].
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn load(&self) -> Result<PlanState, ProtocolError>;

    /// Loads the [`PlanState`] scoped to `session_id` (defaults to [`Self::load`]).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn load_for_session(&self, _session_id: SessionId) -> Result<PlanState, ProtocolError> {
        self.load()
    }

    /// Atomically mutates the plan state inside a lock/transaction and persists the result.
    ///
    /// # Errors
    ///
    /// Returns domain or storage [`ProtocolError`].
    fn mutate<R>(
        &self,
        f: impl FnOnce(&mut PlanState) -> Result<R, ProtocolError>,
    ) -> Result<R, ProtocolError>
    where
        Self: Sized;

    /// Atomically mutates the [`PlanState`] scoped to `session_id` (defaults to [`Self::mutate`]).
    ///
    /// # Errors
    ///
    /// Returns domain or storage [`ProtocolError`].
    fn mutate_for_session<R>(
        &self,
        _session_id: SessionId,
        f: impl FnOnce(&mut PlanState) -> Result<R, ProtocolError>,
    ) -> Result<R, ProtocolError>
    where
        Self: Sized,
    {
        self.mutate(f)
    }

    /// Atomically claims the next ready item for `agent_id` at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn claim_next(
        &self,
        session_id: SessionId,
        agent_id: AgentId,
        now_ms: i64,
    ) -> Result<Option<PlanItem>, ProtocolError>;

    /// Resolves a [`WaitCondition`] across waiting items and returns promoted item IDs.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn resolve_wait(
        &self,
        session_id: SessionId,
        condition: &WaitCondition,
    ) -> Result<Vec<PlanItemId>, ProtocolError>;

    /// Cancels an active item and records cancellation history.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError`] if the item does not exist or persistence fails.
    fn cancel_item(
        &self,
        session_id: SessionId,
        id: PlanItemId,
        reason: &str,
        cancelled_by: &str,
        now_ms: i64,
    ) -> Result<CancelledPlanItem, ProtocolError>;
}

/// Thread-safe in-memory [`PlanStore`] for unit tests and ephemeral sessions.
#[derive(Debug, Clone)]
pub struct InMemoryPlanStore {
    state: Arc<Mutex<PlanState>>,
}

impl InMemoryPlanStore {
    /// Creates a new in-memory plan store with `config`.
    #[must_use]
    pub fn new(config: PlanConfig) -> Self {
        Self {
            state: Arc::new(Mutex::new(PlanState::new(config))),
        }
    }
}

impl PlanStore for InMemoryPlanStore {
    fn load(&self) -> Result<PlanState, ProtocolError> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    fn mutate<R>(
        &self,
        f: impl FnOnce(&mut PlanState) -> Result<R, ProtocolError>,
    ) -> Result<R, ProtocolError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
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

/// Session-partitioned in-memory [`PlanStore`] isolating concurrent sessions and challenges.
#[derive(Debug, Clone)]
pub struct SessionPlanStore {
    config: PlanConfig,
    sessions: Arc<Mutex<BTreeMap<SessionId, PlanState>>>,
}

impl SessionPlanStore {
    /// Creates an empty session-partitioned plan store using `config` for each new session.
    #[must_use]
    pub fn new(config: PlanConfig) -> Self {
        Self {
            config,
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
}

impl PlanStore for SessionPlanStore {
    fn load(&self) -> Result<PlanState, ProtocolError> {
        Ok(PlanState::new(self.config))
    }

    fn load_for_session(&self, session_id: SessionId) -> Result<PlanState, ProtocolError> {
        let guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(guard
            .get(&session_id)
            .cloned()
            .unwrap_or_else(|| PlanState::new(self.config)))
    }

    fn mutate<R>(
        &self,
        f: impl FnOnce(&mut PlanState) -> Result<R, ProtocolError>,
    ) -> Result<R, ProtocolError> {
        let mut ephemeral = PlanState::new(self.config);
        f(&mut ephemeral)
    }

    fn mutate_for_session<R>(
        &self,
        session_id: SessionId,
        f: impl FnOnce(&mut PlanState) -> Result<R, ProtocolError>,
    ) -> Result<R, ProtocolError> {
        let mut guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let state = guard
            .entry(session_id)
            .or_insert_with(|| PlanState::new(self.config));
        f(state)
    }

    fn claim_next(
        &self,
        session_id: SessionId,
        agent_id: AgentId,
        now_ms: i64,
    ) -> Result<Option<PlanItem>, ProtocolError> {
        let claimed =
            self.mutate_for_session(session_id, |state| Ok(state.claim_next(agent_id, now_ms)))?;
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
        let promoted =
            self.mutate_for_session(session_id, |state| Ok(state.resolve_wait(condition)))?;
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
        let rec = self.mutate_for_session(session_id, |state| {
            state.cancel_item(id, reason, cancelled_by, now_ms)
        })?;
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
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| ProtocolError::Storage {
                message: format!("failed to create plan db directory: {err}"),
            })?;
        }
        let conn = Connection::open(path).map_err(|err| sql_err(&err))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|err| sql_err(&err))?;
        Self::init_schema(&conn)?;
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
        let conn = Connection::open_in_memory().map_err(|err| sql_err(&err))?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|err| sql_err(&err))?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            plan_key: plan_key.into(),
            default_config,
        })
    }

    fn init_schema(conn: &Connection) -> Result<(), ProtocolError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS plan_snapshots (
                plan_key TEXT PRIMARY KEY,
                state_json TEXT NOT NULL
            );",
        )
        .map_err(|err| sql_err(&err))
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
}
