//! Durable side-effect journal and single-ownership guard (`WP4b`).
//!
//! Guarantees that non-idempotent (`EffectClass::SideEffecting`) tool calls:
//! - Persist `Prepared` *before* dispatch;
//! - Enforce single-owner lease semantics per idempotency key;
//! - Return cached bounded results for `Completed` keys without re-executing;
//! - Refuse automatic replay for `Dispatched` / `Unknown` keys (returning the `EffectId`
//!   for reconciliation);
//! - Never store raw unredacted arguments (only canonical argument hash + bounded summary).

mod guard;
mod memory;
mod plugin;
mod sqlite;

use std::path::PathBuf;

use harness_protocol::{AgentId, EffectId, ProtocolError, SessionId};
use serde::{Deserialize, Serialize};

pub use guard::EffectGuard;
pub use memory::InMemoryEffectJournal;
pub use plugin::{CAP_EFFECTS_PLUGIN_ID, EffectsCapabilityPlugin};
pub use sqlite::SqliteEffectJournal;

/// Lifecycle state of a journaled side effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectState {
    /// Persisted prior to invoking the side-effecting tool.
    Prepared,
    /// Dispatched to the external tool; outcome not yet confirmed.
    Dispatched,
    /// Confirmed completed with a bounded result summary.
    Completed,
    /// Confirmed failed (retryability governed by the tool's contract).
    Failed,
    /// Outcome became uncertain after disconnect, restart, or post-dispatch cancellation.
    Unknown,
}

impl EffectState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Dispatched => "dispatched",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }
}

impl std::str::FromStr for EffectState {
    type Err = ProtocolError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "prepared" => Ok(Self::Prepared),
            "dispatched" => Ok(Self::Dispatched),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "unknown" => Ok(Self::Unknown),
            other => Err(ProtocolError::Storage {
                message: format!("unknown effect state `{other}`"),
            }),
        }
    }
}

/// Durable journal record for one logical side effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectRecord {
    /// Unique effect identifier.
    pub id: EffectId,
    /// Stable cross-process idempotency key.
    pub idempotency_key: String,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Tool name.
    pub tool: String,
    /// SHA-256 hash of canonical arguments (never raw unredacted arguments).
    pub args_hash: String,
    /// Agent currently holding the single-ownership lease.
    pub owner: AgentId,
    /// Lease expiry timestamp in Unix epoch milliseconds.
    pub lease_expires_at_ms: i64,
    /// Current effect lifecycle state.
    pub state: EffectState,
    /// Bounded redacted result summary when `Completed` or `Failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounded_result: Option<String>,
    /// Optional artifact path associated with the effect output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<PathBuf>,
    /// Whether a `Failed` state may be retried under the same key.
    #[serde(default)]
    pub retryable_on_failure: bool,
    /// Last update timestamp in Unix epoch milliseconds.
    pub updated_at_ms: i64,
}

impl EffectRecord {
    pub(crate) fn new_prepared(req: &PrepareParams<'_>) -> Self {
        Self {
            id: EffectId::new(),
            idempotency_key: req.idempotency_key.to_owned(),
            session_id: req.session_id,
            tool: req.tool.to_owned(),
            args_hash: req.args_hash.to_owned(),
            owner: req.owner,
            lease_expires_at_ms: req.now_ms.saturating_add(req.lease_ms.max(1)),
            state: EffectState::Prepared,
            bounded_result: None,
            artifact_path: None,
            retryable_on_failure: req.retryable_on_failure,
            updated_at_ms: req.now_ms,
        }
    }

    pub(crate) fn evaluate_existing(
        &mut self,
        owner: AgentId,
        lease_ms: i64,
        now_ms: i64,
    ) -> PrepareDecision {
        match self.state {
            EffectState::Completed => PrepareDecision::ReplayCompleted(self.clone()),
            EffectState::Dispatched | EffectState::Unknown => {
                PrepareDecision::RejectReconciliationRequired {
                    effect_id: self.id,
                    state: self.state,
                }
            }
            EffectState::Prepared => {
                if self.owner != owner && self.lease_expires_at_ms > now_ms {
                    PrepareDecision::RejectOwnershipConflict {
                        effect_id: self.id,
                        owner: self.owner,
                    }
                } else {
                    self.owner = owner;
                    self.lease_expires_at_ms = now_ms.saturating_add(lease_ms.max(1));
                    self.updated_at_ms = now_ms;
                    PrepareDecision::Proceed(self.clone())
                }
            }
            EffectState::Failed => {
                if self.retryable_on_failure {
                    self.owner = owner;
                    self.lease_expires_at_ms = now_ms.saturating_add(lease_ms.max(1));
                    self.state = EffectState::Prepared;
                    self.updated_at_ms = now_ms;
                    PrepareDecision::Proceed(self.clone())
                } else {
                    PrepareDecision::RejectNonRetryableFailure {
                        effect_id: self.id,
                        summary: self
                            .bounded_result
                            .clone()
                            .unwrap_or_else(|| "previous effect failed".into()),
                    }
                }
            }
        }
    }
}

/// Decision returned when attempting to prepare a side-effecting call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareDecision {
    /// Safe to proceed with execution under this prepared record.
    Proceed(EffectRecord),
    /// Logical effect already completed; return cached bounded result without re-executing.
    ReplayCompleted(EffectRecord),
    /// Effect is in-flight or outcome is unknown; automatic replay is forbidden.
    RejectReconciliationRequired {
        /// Existing effect identifier to reconcile.
        effect_id: EffectId,
        /// Current uncertain or in-flight state.
        state: EffectState,
    },
    /// Effect previously failed and is not retryable under the same key.
    RejectNonRetryableFailure {
        /// Existing effect identifier.
        effect_id: EffectId,
        /// Stored bounded failure summary.
        summary: String,
    },
    /// Another owner currently holds an active lease for this effect.
    RejectOwnershipConflict {
        /// Existing effect identifier.
        effect_id: EffectId,
        /// Current lease owner.
        owner: AgentId,
    },
}

/// Parameters for [`EffectJournal::prepare_or_lookup`].
#[derive(Debug, Clone)]
pub struct PrepareParams<'a> {
    /// Stable idempotency key.
    pub idempotency_key: &'a str,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Tool name.
    pub tool: &'a str,
    /// Canonical argument hash.
    pub args_hash: &'a str,
    /// Claiming agent identifier.
    pub owner: AgentId,
    /// Lease duration in milliseconds.
    pub lease_ms: i64,
    /// Whether failed executions may be retried under the same key.
    pub retryable_on_failure: bool,
    /// Current wall-clock timestamp in Unix milliseconds.
    pub now_ms: i64,
}

/// Persistence contract for the side-effect journal.
pub trait EffectJournal: Send + Sync + 'static {
    /// Atomically prepares a new effect record or returns the conflict/replay decision
    /// for an existing entry sharing `params.idempotency_key`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on backend persistence errors.
    fn prepare_or_lookup(
        &self,
        params: &PrepareParams<'_>,
    ) -> Result<PrepareDecision, ProtocolError>;

    /// Transitions an effect from `Prepared` to `Dispatched`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if the record does not exist or cannot be updated.
    fn mark_dispatched(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError>;

    /// Transitions an effect to `Completed` with a bounded result summary and optional artifact.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn mark_completed(
        &self,
        id: &EffectId,
        bounded_result: String,
        artifact_path: Option<PathBuf>,
        now_ms: i64,
    ) -> Result<(), ProtocolError>;

    /// Transitions an effect to `Failed` with a bounded diagnostic summary.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn mark_failed(
        &self,
        id: &EffectId,
        bounded_summary: String,
        now_ms: i64,
    ) -> Result<(), ProtocolError>;

    /// Transitions an effect to `Unknown` (e.g., disconnect or post-dispatch cancellation).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn mark_unknown(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError>;

    /// Marks every `Dispatched` effect as `Unknown` during crash/restart recovery.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn recover_dispatched_as_unknown(&self, now_ms: i64) -> Result<usize, ProtocolError>;

    /// Looks up a journal record by its idempotency key.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on backend failure.
    fn get_by_key(&self, idempotency_key: &str) -> Result<Option<EffectRecord>, ProtocolError>;
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use harness_kernel::BoxFuture;
    use harness_protocol::{
        ConcurrencyClass, Tool, ToolCallId, ToolExecContext, ToolInvocation, ToolMutability,
        ToolOutput, ToolSpec, ToolStatus, WorkspaceAccess, WorkspaceView,
    };
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct DummyWorkspace(PathBuf);
    impl WorkspaceView for DummyWorkspace {
        fn root(&self) -> &Path {
            &self.0
        }
        fn access(&self) -> WorkspaceAccess {
            WorkspaceAccess::ReadWrite
        }
        fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
            Ok(self.0.join(candidate))
        }
    }

    struct SideEffectTool {
        runs: Arc<AtomicUsize>,
        cancel_after_start: bool,
        custom_key: Option<String>,
    }

    impl Tool for SideEffectTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "send_webhook".into(),
                description: "non-idempotent webhook".into(),
                input_schema: serde_json::json!({"type": "object"}),
                mutability: ToolMutability::Network,
                concurrency: ConcurrencyClass::Serial,
            }
        }

        fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
            self.custom_key
                .clone()
                .or_else(|| Some(harness_protocol::default_side_effect_idempotency_key(inv)))
        }

        fn execute(
            &self,
            _call: ToolInvocation,
            _ctx: ToolExecContext,
        ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let cancel = self.cancel_after_start;
            Box::pin(async move {
                if cancel {
                    Err(ProtocolError::Cancelled)
                } else {
                    Ok(ToolOutput::ok("sent:200"))
                }
            })
        }
    }

    fn dummy_ctx(session_id: SessionId, agent_id: AgentId) -> ToolExecContext {
        ToolExecContext {
            session_id,
            agent_id,
            workspace: Arc::new(DummyWorkspace(std::env::temp_dir())),
            cancel: CancellationToken::new(),
            output_sink: None,
            interceptors: None,
            tool_registry: None,
            tool_executor: None,
        }
    }

    #[tokio::test]
    async fn completed_effect_replays_cached_result_across_new_call_ids_and_arg_key_orders() {
        let journal = Arc::new(SqliteEffectJournal::open_in_memory().expect("sqlite"));
        let guard = EffectGuard::with_defaults(journal);
        let runs = Arc::new(AtomicUsize::new(0));
        let tool = SideEffectTool {
            runs: Arc::clone(&runs),
            cancel_after_start: false,
            custom_key: None,
        };

        let sid = SessionId::new();
        let aid = AgentId::new();
        let inv1 = ToolInvocation {
            call_id: ToolCallId::new("call_1"),
            tool: "send_webhook".into(),
            arguments: serde_json::json!({ "b": 2, "a": 1 }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::Network,
        };
        let inv2 = ToolInvocation {
            call_id: ToolCallId::new("call_2_after_reconnect"),
            tool: "send_webhook".into(),
            arguments: serde_json::json!({ "a": 1, "b": 2 }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::Network,
        };

        let out1 = guard
            .execute_guarded(&tool, inv1, dummy_ctx(sid, aid))
            .await
            .expect("first");
        let out2 = guard
            .execute_guarded(&tool, inv2, dummy_ctx(sid, aid))
            .await
            .expect("second");

        assert_eq!(out1.content, "sent:200");
        assert_eq!(out2.content, "sent:200");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn post_dispatch_cancellation_marks_unknown_and_forbids_auto_replay() {
        let journal = Arc::new(InMemoryEffectJournal::new());
        let guard = EffectGuard::with_defaults(Arc::clone(&journal) as Arc<dyn EffectJournal>);
        let runs = Arc::new(AtomicUsize::new(0));
        let tool = SideEffectTool {
            runs: Arc::clone(&runs),
            cancel_after_start: true,
            custom_key: Some("biz-order-42".into()),
        };

        let sid = SessionId::new();
        let aid = AgentId::new();
        let inv = ToolInvocation {
            call_id: ToolCallId::new("c1"),
            tool: "send_webhook".into(),
            arguments: serde_json::json!({ "order": 42 }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::Network,
        };

        let err = guard
            .execute_guarded(&tool, inv.clone(), dummy_ctx(sid, aid))
            .await
            .expect_err("cancelled");
        assert!(matches!(err, ProtocolError::Cancelled));

        let rec = journal
            .get_by_key("biz-order-42")
            .expect("lookup")
            .expect("record");
        assert_eq!(rec.state, EffectState::Unknown);

        let retry = guard
            .execute_guarded(&tool, inv, dummy_ctx(sid, aid))
            .await
            .expect("refused");
        assert_eq!(retry.status, ToolStatus::Error);
        assert!(retry.content.contains("automatic replay is forbidden"));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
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
