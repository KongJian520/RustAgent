//! Built-in audit trail: every operation the harness performs emits a structured record.
//!
//! Auditing is a core harness concern rather than an optional plugin: the binary installs a
//! process-wide [`AuditSink`] unconditionally, and every layer records actions through
//! [`record_audit`]. Records are intentionally simple append-only JSON objects for now; there
//! is no hash chain/signature because only the harness (not the model) can write the trail.

use std::sync::{Arc, OnceLock};

use harness_kernel::ScopeId;
use serde::{Deserialize, Serialize};

use crate::event::{EventEnvelope, now_unix_ms};
use crate::id::{AgentId, SessionId};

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
    /// Returns a human-readable error if the record could not be persisted.
    fn write(&self, record: &AuditRecord) -> Result<(), String>;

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

/// Records one structured audit action. A no-op when the binary did not install a sink
/// (e.g. unit tests of isolated crates).
pub fn record_audit(
    kind: &str,
    session_id: Option<SessionId>,
    agent_id: Option<AgentId>,
    scope_id: Option<ScopeId>,
    data: serde_json::Value,
) {
    let Some(sink) = AUDIT_SINK.get() else {
        return;
    };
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
}
