//! Runtime guard wrapping side-effecting tool execution with durable effect journaling.

use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::sha256::{canonical_json_string, sha256_hex};
use harness_protocol::{
    event_kind, record_audit, Clock, EffectClass, GuardedToolExecutor, ProtocolError, SystemClock,
    Tool, ToolExecContext, ToolInvocation, ToolOutput, ToolStatus,
};

use crate::{EffectJournal, EffectRecord, PrepareDecision, PrepareParams};

/// Runtime guard wrapping tool execution with durable effect journaling.
pub struct EffectGuard {
    journal: Arc<dyn EffectJournal>,
    clock: Arc<dyn Clock>,
    lease_ms: i64,
    max_result_bytes: usize,
}

impl std::fmt::Debug for EffectGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectGuard")
            .field("lease_ms", &self.lease_ms)
            .field("max_result_bytes", &self.max_result_bytes)
            .finish_non_exhaustive()
    }
}

impl GuardedToolExecutor for EffectGuard {
    fn execute_guarded<'a>(
        &'a self,
        tool: &'a dyn Tool,
        invocation: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move { Self::execute_guarded(self, tool, invocation, ctx).await })
    }
}

impl EffectGuard {
    /// Creates a new [`EffectGuard`] backed by `journal` and `clock`.
    #[must_use]
    pub fn new(
        journal: Arc<dyn EffectJournal>,
        clock: Arc<dyn Clock>,
        lease_ms: i64,
        max_result_bytes: usize,
    ) -> Self {
        Self {
            journal,
            clock,
            lease_ms: lease_ms.max(1_000),
            max_result_bytes: max_result_bytes.max(128),
        }
    }

    /// Creates an [`EffectGuard`] using [`SystemClock`] with sensible defaults (60s lease, 2KiB summary).
    #[must_use]
    pub fn with_defaults(journal: Arc<dyn EffectJournal>) -> Self {
        Self::new(journal, Arc::new(SystemClock), 60_000, 2_048)
    }

    /// Determines the effect class and enforces the idempotency-key contract.
    fn classify_and_key(
        tool: &dyn Tool,
        inv: &ToolInvocation,
    ) -> Result<Option<String>, ProtocolError> {
        let class = tool.effect_class();
        let maybe_key = tool.idempotency_key(inv);
        match (class, maybe_key) {
            (EffectClass::Pure | EffectClass::Idempotent, _) => Ok(None),
            (EffectClass::SideEffecting, Some(key)) if !key.trim().is_empty() => Ok(Some(key)),
            (EffectClass::SideEffecting, _) => Err(ProtocolError::Tool {
                tool: inv.tool.clone(),
                call_id: Some(inv.call_id.clone()),
                message:
                    "SideEffecting tool violated contract by returning empty/None idempotency_key"
                        .into(),
            }),
            _ => Err(ProtocolError::Tool {
                tool: inv.tool.clone(),
                call_id: Some(inv.call_id.clone()),
                message: "unsupported effect class; refusing unguarded execution".into(),
            }),
        }
    }

    async fn run_journal_op<T: Send + 'static>(
        &self,
        op_name: &'static str,
        f: impl FnOnce(Arc<dyn EffectJournal>) -> Result<T, ProtocolError> + Send + 'static,
    ) -> Result<T, ProtocolError> {
        let journal = Arc::clone(&self.journal);
        tokio::task::spawn_blocking(move || f(journal))
            .await
            .map_err(|err| ProtocolError::Storage {
                message: format!("effect journal {op_name} task failed: {err}"),
            })?
    }

    async fn prepare_decision(
        &self,
        inv: &ToolInvocation,
        key: String,
        args_hash: String,
        retryable_on_failure: bool,
        now_ms: i64,
    ) -> Result<PrepareDecision, ProtocolError> {
        let lease_ms = self.lease_ms;
        let session_id = inv.session_id;
        let tool_name = inv.tool.clone();
        let owner = inv.agent_id;
        self.run_journal_op("prepare", move |journal| {
            journal.prepare_or_lookup(&PrepareParams {
                idempotency_key: &key,
                session_id,
                tool: &tool_name,
                args_hash: &args_hash,
                owner,
                lease_ms,
                retryable_on_failure,
                now_ms,
            })
        })
        .await
    }

    /// Executes `tool` through the effect journal when `tool.effect_class() == SideEffecting`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Tool`] if a `SideEffecting` tool returns `None` for its
    /// idempotency key, or propagates journal/tool errors.
    pub async fn execute_guarded(
        &self,
        tool: &dyn Tool,
        inv: ToolInvocation,
        ctx: ToolExecContext,
    ) -> Result<ToolOutput, ProtocolError> {
        let Some(key) = Self::classify_and_key(tool, &inv)? else {
            return tool.execute(inv, ctx).await;
        };

        let now = self.clock.now_unix_ms();
        let args_hash = sha256_hex(canonical_json_string(&inv.arguments).as_bytes());
        let decision = self
            .prepare_decision(
                &inv,
                key,
                args_hash.clone(),
                tool.retryable_on_effect_failure(),
                now,
            )
            .await?;

        let record = match decision {
            PrepareDecision::Proceed(rec) => rec,
            PrepareDecision::ReplayCompleted(rec) => {
                return Ok(ToolOutput {
                    status: ToolStatus::Success,
                    content: rec.bounded_result.unwrap_or_default(),
                    artifact_path: rec.artifact_path,
                    progress_updates: Vec::new(),
                });
            }
            PrepareDecision::RejectReconciliationRequired { effect_id, state } => {
                return Ok(ToolOutput::error(format!(
                    "side-effect `{effect_id}` is already in `{state:?}` state; automatic replay is forbidden—reconcile external state first"
                )));
            }
            PrepareDecision::RejectNonRetryableFailure { effect_id, summary } => {
                return Ok(ToolOutput::error(format!(
                    "side-effect `{effect_id}` previously failed and is non-retryable: {summary}"
                )));
            }
            PrepareDecision::RejectOwnershipConflict { effect_id, owner } => {
                return Ok(ToolOutput::error(format!(
                    "side-effect `{effect_id}` is currently leased by another owner `{owner}`"
                )));
            }
        };

        record_audit(
            event_kind::EFFECT_PREPARED,
            Some(inv.session_id),
            Some(inv.agent_id),
            None,
            serde_json::json!({
                "effect_id": record.id,
                "tool": inv.tool,
                "args_hash": args_hash,
            }),
        );

        let dispatch_ts = self.clock.now_unix_ms();
        let dispatch_id = record.id;
        self.run_journal_op("dispatch", move |journal| {
            journal.mark_dispatched(&dispatch_id, dispatch_ts)
        })
        .await?;
        record_audit(
            event_kind::EFFECT_DISPATCHED,
            Some(inv.session_id),
            Some(inv.agent_id),
            None,
            serde_json::json!({
                "effect_id": record.id,
                "tool": inv.tool,
            }),
        );

        match tool.execute(inv.clone(), ctx).await {
            Ok(out) => self.finalize_output(&record, &inv, out).await,
            Err(ProtocolError::Cancelled) => {
                let finish_ts = self.clock.now_unix_ms();
                self.mark_unknown(&record, &inv, finish_ts).await?;
                Err(ProtocolError::Cancelled)
            }
            Err(err) => {
                let finish_ts = self.clock.now_unix_ms();
                let summary = Self::bound_and_redact(&err.to_string(), self.max_result_bytes);
                let id = record.id;
                self.run_journal_op("failure", move |journal| {
                    journal.mark_failed(&id, summary, finish_ts)
                })
                .await?;
                Err(err)
            }
        }
    }

    async fn finalize_output(
        &self,
        record: &EffectRecord,
        inv: &ToolInvocation,
        out: ToolOutput,
    ) -> Result<ToolOutput, ProtocolError> {
        let finish_ts = self.clock.now_unix_ms();
        let summary = Self::bound_and_redact(&out.content, self.max_result_bytes);
        let id = record.id;
        match out.status {
            ToolStatus::Success => {
                let artifact_path = out.artifact_path.clone();
                self.run_journal_op("completion", move |journal| {
                    journal.mark_completed(&id, summary, artifact_path, finish_ts)
                })
                .await?;
                record_audit(
                    event_kind::EFFECT_COMPLETED,
                    Some(inv.session_id),
                    Some(inv.agent_id),
                    None,
                    serde_json::json!({ "effect_id": record.id, "tool": inv.tool }),
                );
            }
            ToolStatus::Cancelled => {
                self.mark_unknown(record, inv, finish_ts).await?;
            }
            _ => {
                self.run_journal_op("failure", move |journal| {
                    journal.mark_failed(&id, summary, finish_ts)
                })
                .await?;
            }
        }
        Ok(out)
    }

    async fn mark_unknown(
        &self,
        record: &EffectRecord,
        inv: &ToolInvocation,
        finish_ts: i64,
    ) -> Result<(), ProtocolError> {
        let id = record.id;
        self.run_journal_op("unknown", move |journal| {
            journal.mark_unknown(&id, finish_ts)
        })
        .await?;
        record_audit(
            event_kind::EFFECT_UNKNOWN,
            Some(inv.session_id),
            Some(inv.agent_id),
            None,
            serde_json::json!({ "effect_id": record.id, "reason": "cancelled_after_dispatch" }),
        );
        Ok(())
    }

    fn bound_and_redact(text: &str, max_bytes: usize) -> String {
        let mut end = text.len().min(max_bytes);
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let slice = &text[..end];
        if slice.contains("Bearer ") || slice.contains("sk-") {
            "[REDACTED_SUMMARY]".into()
        } else {
            slice.to_owned()
        }
    }
}
