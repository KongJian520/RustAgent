//! Built-in audit trail: every operation the harness performs emits a structured record.
//!
//! Auditing is a core harness concern rather than an optional plugin: the binary installs a
//! process-wide [`AuditSink`] unconditionally, and every layer records actions through
//! [`record_audit`]. Sensitive credential keys and inline bearer/API tokens are redacted
//! automatically before records reach the sink.

use std::sync::{Arc, OnceLock};

use harness_kernel::ScopeId;
use serde::{Deserialize, Serialize};

use crate::event::{EventEnvelope, now_unix_ms};
use crate::id::{
    AgentId, ControlMessageId, EffectId, GoalId, JobId, PlanItemId, SessionId, ToolCallId, TurnId,
};

/// Stable dotted event and audit action names shared across harness subsystems.
pub mod event_kind {
    /// Goal progress observation recorded.
    pub const GOAL_PROGRESS: &str = "goal.progress";
    /// Bounded continuation policy decision recorded.
    pub const GOAL_CONTINUATION: &str = "goal.continuation";
    /// Goal accepted as completed.
    pub const GOAL_COMPLETED: &str = "goal.completed";
    /// Proposed goal completion rejected by verifier or policy.
    pub const GOAL_REJECTED: &str = "goal.rejected";
    /// Plan items or dependencies updated.
    pub const PLAN_CHANGED: &str = "plan.changed";
    /// Plan item claimed by an owner with a lease.
    pub const PLAN_CLAIMED: &str = "plan.claimed";
    /// Plan item cancelled and recorded in history.
    pub const PLAN_CANCELLED: &str = "plan.cancelled";
    /// Control message injected at a safe boundary.
    pub const CONTROL_INJECTED: &str = "control.injected";
    /// Explicit background job started.
    pub const JOB_STARTED: &str = "job.started";
    /// Explicit background job reached a terminal state.
    pub const JOB_FINISHED: &str = "job.finished";
    /// Explicit background job completed normally.
    pub const JOB_COMPLETED: &str = "job.completed";
    /// Explicit background job failed.
    pub const JOB_FAILED: &str = "job.failed";
    /// Explicit background job was cancelled.
    pub const JOB_CANCELLED: &str = "job.cancelled";
    /// Workbench script execution finished.
    pub const WORKBENCH_EXECUTED: &str = "workbench.executed";
    /// Post-tool feedback plugin command finished.
    pub const FEEDBACK_EXECUTED: &str = "feedback.executed";
    /// Side-effect entry durably prepared prior to dispatch.
    pub const EFFECT_PREPARED: &str = "effect.prepared";
    /// Side-effect dispatched to tool execution.
    pub const EFFECT_DISPATCHED: &str = "effect.dispatched";
    /// Side-effect completed with bounded outcome.
    pub const EFFECT_COMPLETED: &str = "effect.completed";
    /// Side-effect outcome became unknown after disconnect or cancellation.
    pub const EFFECT_UNKNOWN: &str = "effect.unknown";
    /// Context history compacted.
    pub const CONTEXT_COMPACTED: &str = "context.compacted";
    /// Context recovered from a context-limit or payload-too-large error.
    pub const CONTEXT_RECOVERED: &str = "context.recovered";
}

/// Minimal correlation identifiers linking audit and observability events across subsystems.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrelationIds {
    /// Associated session identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Associated turn identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Associated tool call identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<ToolCallId>,
    /// Associated goal identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<GoalId>,
    /// Associated plan item identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_item_id: Option<PlanItemId>,
    /// Associated background job identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<JobId>,
    /// Associated control message identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_message_id: Option<ControlMessageId>,
    /// Associated side-effect journal entry identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<EffectId>,
}

impl CorrelationIds {
    /// Returns `true` when no correlation identifier is populated.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.session_id.is_none()
            && self.turn_id.is_none()
            && self.tool_call_id.is_none()
            && self.goal_id.is_none()
            && self.plan_item_id.is_none()
            && self.job_id.is_none()
            && self.control_message_id.is_none()
            && self.effect_id.is_none()
    }
}

const REDACTED: &str = "[REDACTED]";
const SENSITIVE_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "authorization",
    "password",
    "passwd",
    "secret",
    "access_token",
    "refresh_token",
    "private_key",
];

/// One structured audit record emitted by the harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Wall-clock time when the record was produced (Unix epoch milliseconds).
    pub timestamp_ms: i64,
    /// Dotted action name, e.g. `harness.tool_call_started`, `model.call.finished`.
    pub kind: String,
    /// Session that caused the action, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Agent that caused the action, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Kernel scope that caused the action, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<ScopeId>,
    /// Structured action detail.
    pub data: serde_json::Value,
}

/// Errors returned when emitting or persisting structured audit records.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// The background audit writer thread or sink is no longer available.
    #[error("audit writer thread is gone")]
    SinkUnavailable,
    /// Underlying I/O error while writing audit records.
    #[error("audit I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Backend-specific audit write failure.
    #[error("audit write failed: {0}")]
    WriteFailed(String),
}

/// Destination for built-in audit records.
///
/// The sink is installed once at process start by the harness composition root; audit is not a
/// plugin capability and cannot be disabled by a profile.
pub trait AuditSink: Send + Sync + 'static {
    /// Appends one record. Errors are returned to the caller but audit writes are best-effort
    /// and never abort the audited operation.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError`] if the record could not be persisted.
    fn write(&self, record: &AuditRecord) -> Result<(), AuditError>;

    /// Flushes buffered records. Called at harness shutdown after the driver returns.
    fn flush(&self) {}
}

static AUDIT_SINK: OnceLock<Arc<dyn AuditSink>> = OnceLock::new();

/// Installs the process-wide audit sink.
///
/// Returns `false` if a sink was already installed (the first installation wins).
pub fn install_audit_sink(sink: Arc<dyn AuditSink>) -> bool {
    AUDIT_SINK.set(sink).is_ok()
}

/// Flushes the installed audit sink, if any (no-op when no sink was installed).
pub fn flush_audit_sink() {
    if let Some(sink) = AUDIT_SINK.get() {
        sink.flush();
    }
}

/// Returns whether the harness audit sink has been installed.
#[must_use]
pub fn audit_sink_installed() -> bool {
    AUDIT_SINK.get().is_some()
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SENSITIVE_KEYS.iter().any(|needle| lower.contains(needle))
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

fn redact_prefixed_tokens(input: &str, prefix: &str, min_token_len: usize) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    let bytes = input.as_bytes();
    while cursor < input.len() {
        let lower_slice = input[cursor..].to_ascii_lowercase();
        let Some(rel) = lower_slice.find(prefix) else {
            out.push_str(&input[cursor..]);
            break;
        };
        let match_start = cursor + rel;
        let token_start = match_start + prefix.len();
        let mut token_end = token_start;
        while token_end < bytes.len() && is_token_byte(bytes[token_end]) {
            token_end += 1;
        }
        if token_end - token_start >= min_token_len {
            out.push_str(&input[cursor..token_start]);
            out.push_str(REDACTED);
            cursor = token_end;
        } else {
            out.push_str(&input[cursor..token_start]);
            cursor = token_start;
        }
    }
    out
}

fn redact_string(text: &str) -> String {
    let pass1 = redact_prefixed_tokens(text, "bearer ", 8);
    redact_prefixed_tokens(&pass1, "sk-", 12)
}

/// Recursively redacts sensitive credential fields and inline bearer/API tokens from `value`.
pub fn redact_audit_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => {
            let redacted = redact_string(text);
            if redacted != *text {
                *text = redacted;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_audit_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if is_sensitive_key(key) {
                    *entry = serde_json::Value::String(REDACTED.to_owned());
                } else {
                    redact_audit_value(entry);
                }
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

/// Records one structured audit action. A no-op when the binary did not install a sink
/// (e.g. unit tests of isolated crates).
pub fn record_audit(
    kind: &str,
    session_id: Option<SessionId>,
    agent_id: Option<AgentId>,
    scope_id: Option<ScopeId>,
    mut data: serde_json::Value,
) {
    let Some(sink) = AUDIT_SINK.get() else {
        return;
    };
    redact_audit_value(&mut data);
    let record = AuditRecord {
        timestamp_ms: now_unix_ms(),
        kind: kind.to_owned(),
        session_id,
        agent_id,
        scope_id,
        data,
    };
    // Audit writes are best-effort and must never abort the audited operation. The harness
    // sink itself is responsible for surfacing persistent I/O failures.
    let _ = sink.write(&record);
}

/// Records a durable [`EventEnvelope`] (turn/message/tool events) into the built-in trail.
pub fn record_audit_envelope(envelope: &EventEnvelope) {
    let payload = serde_json::to_value(&envelope.payload).unwrap_or(serde_json::Value::Null);
    let tag = payload
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("event");
    let data = serde_json::to_value(envelope).unwrap_or(serde_json::Value::Null);
    record_audit(
        &format!("harness.{tag}"),
        envelope.session_id,
        envelope.agent_id,
        Some(envelope.scope_id),
        data,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_record_serializes_optional_correlation_fields() {
        let record = AuditRecord {
            timestamp_ms: 7,
            kind: "tool.call_started".into(),
            session_id: None,
            agent_id: None,
            scope_id: None,
            data: serde_json::json!({"tool": "exec_command"}),
        };
        let value = serde_json::to_value(&record).expect("serialize");
        assert_eq!(value["kind"], "tool.call_started");
        assert!(value.get("session_id").is_none());
    }

    #[test]
    fn redact_audit_value_scrubs_sensitive_keys_and_inline_tokens() {
        let mut payload = serde_json::json!({
            "tool": "exec_command",
            "api_key": "raw-secret-key",
            "nested": {
                "Authorization": "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
                "cmd": "curl -H 'Authorization: Bearer abcdef1234567890' https://api.example",
                "note": "key sk-1234567890abcdef1234 leaked",
                "safe": "flag{demo-123}"
            }
        });
        redact_audit_value(&mut payload);
        assert_eq!(payload["tool"], "exec_command");
        assert_eq!(payload["api_key"], REDACTED);
        assert_eq!(payload["nested"]["Authorization"], REDACTED);
        assert_eq!(
            payload["nested"]["cmd"],
            "curl -H 'Authorization: Bearer [REDACTED]' https://api.example"
        );
        assert_eq!(payload["nested"]["note"], "key sk-[REDACTED] leaked");
        assert_eq!(payload["nested"]["safe"], "flag{demo-123}");
    }
}
