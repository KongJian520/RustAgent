//! Persistence trait (`PlanStore`) and in-memory backends for [`PlanState`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use harness_protocol::{event_kind, record_audit, AgentId, PlanItemId, ProtocolError, SessionId};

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
