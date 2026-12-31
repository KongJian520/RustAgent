//! Interactive tool approval broker bridging `ReActExecutor`, `EventHub`,
//! `ToolPermissionStore`, and `ToolAuditStore`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::sessions::EventHub;
use crate::{AgentError, SessionId, TurnId};

use super::{
    NewToolAuditEntry, ToolAuditDecision, ToolAuditStore, ToolPermissionAction, ToolPermissionRule,
    ToolPermissionStore, ToolPolicyError, classify_tool_source, suggest_command_prefix,
};

/// User decision submitted for a pending tool approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Allow only this single tool call.
    AllowOnce,
    /// Allow matching calls for the remainder of this session.
    AllowSession {
        /// Optional command prefix scope for `exec` calls; omitted allows the whole tool.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        command_prefix: Option<String>,
        /// Optional tool wildcard scope (e.g. `mcp__zword__*` to allow an entire MCP server).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tool_pattern: Option<String>,
    },
    /// Persist an allow rule globally across all sessions.
    AllowGlobal {
        /// Optional command prefix scope for `exec` calls; omitted allows the whole tool.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        command_prefix: Option<String>,
        /// Optional tool wildcard scope (e.g. `mcp__zword__*` to allow an entire MCP server).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tool_pattern: Option<String>,
    },
    /// Deny this tool call, optionally explaining why to the model.
    Deny {
        /// Optional explanation forwarded to the model as a tool error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
    },
}

/// Public snapshot of an in-flight tool call waiting for user approval.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct PendingApproval {
    /// Unique approval identifier used to submit a decision.
    pub approval_id: String,
    /// Session that owns the waiting turn.
    pub session_id: String,
    /// Turn that issued the tool call.
    pub turn_id: String,
    /// Model tool call identifier.
    pub call_id: String,
    /// Model-facing tool name.
    pub tool_name: String,
    /// Origin of the tool (`builtin` or `mcp:<server>`).
    pub tool_source: String,
    /// Arguments passed by the model.
    #[ts(type = "unknown")]
    pub arguments: Value,
    /// Suggested command prefix when `tool_name == "exec"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_command_prefix: Option<String>,
    /// RFC 3339 UTC timestamp when approval was requested.
    pub created_at: String,
}

/// Request passed to [`ToolAuthorizer::authorize`] before invoking a tool.
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    /// Session identifier.
    pub session_id: SessionId,
    /// Turn identifier.
    pub turn_id: TurnId,
    /// Model tool call identifier.
    pub call_id: String,
    /// Model-facing tool name.
    pub tool_name: String,
    /// Raw JSON arguments supplied by the model.
    pub arguments: Value,
}

/// Result returned by [`ToolAuthorizer::authorize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationOutcome {
    /// Tool call is authorized to execute.
    Allowed {
        /// Decision classification for audit logging.
        decision: ToolAuditDecision,
        /// Matched rule label, if any.
        matched_rule: Option<String>,
    },
    /// Tool call was denied and must not execute.
    Denied {
        /// Decision classification for audit logging.
        decision: ToolAuditDecision,
        /// Matched rule label, if any.
        matched_rule: Option<String>,
        /// Human-readable error message returned to the model.
        message: String,
    },
}

/// Authorization and audit hook invoked by [`crate::ReActExecutor`] around each tool call.
#[async_trait]
pub trait ToolAuthorizer: Send + Sync {
    /// Authorizes one tool call, potentially pausing until the user responds
    /// or `cancel` fires.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::Cancelled`] if `cancel` triggers while awaiting approval.
    async fn authorize(
        &self,
        request: ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<AuthorizationOutcome, AgentError>;

    /// Persists one structured tool execution audit entry.
    async fn record_audit(&self, entry: NewToolAuditEntry);
}

struct PendingEntry {
    info: PendingApproval,
    tx: oneshot::Sender<ApprovalDecision>,
}

/// Coordinates policy evaluation, interactive HITL approvals, per-session
/// allowlists, SSE broadcasts, and audit log recording.
pub struct ApprovalBroker {
    policy_store: Arc<ToolPermissionStore>,
    audit_store: Option<Arc<dyn ToolAuditStore>>,
    hub: EventHub,
    next_id: AtomicU64,
    pending: Mutex<BTreeMap<String, PendingEntry>>,
    session_rules: Mutex<BTreeMap<SessionId, Vec<ToolPermissionRule>>>,
}

impl ApprovalBroker {
    /// Creates an approval broker backed by `policy_store` and `hub`.
    #[must_use]
    pub fn new(
        policy_store: Arc<ToolPermissionStore>,
        audit_store: Option<Arc<dyn ToolAuditStore>>,
        hub: EventHub,
    ) -> Self {
        Self {
            policy_store,
            audit_store,
            hub,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(BTreeMap::new()),
            session_rules: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns all currently pending approval requests for `session_id`.
    #[must_use]
    pub fn list_pending(&self, session_id: &SessionId) -> Vec<PendingApproval> {
        let guard = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .values()
            .filter(|entry| entry.info.session_id == session_id.as_str())
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Resolves a pending approval request and wakes the waiting tool call.
    ///
    /// # Errors
    ///
    /// Returns [`ToolPolicyError::ApprovalNotFound`] when no matching pending
    /// approval exists for `session_id`, or [`ToolPolicyError::Store`] if
    /// persisting a global rule fails.
    pub fn resolve(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<PendingApproval, ToolPolicyError> {
        let entry = {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let belongs = guard
                .get(approval_id)
                .is_some_and(|item| item.info.session_id == session_id.as_str());
            if !belongs {
                return Err(ToolPolicyError::ApprovalNotFound(approval_id.to_owned()));
            }
            guard
                .remove(approval_id)
                .ok_or_else(|| ToolPolicyError::ApprovalNotFound(approval_id.to_owned()))?
        };

        // Apply session or global rule before waking the waiting turn so
        // subsequent tool calls in the same step immediately see the new rule.
        match &decision {
            ApprovalDecision::AllowSession {
                command_prefix,
                tool_pattern,
            } => {
                let target_tool =
                    resolve_allowed_tool_target(&entry.info, tool_pattern.as_deref())?;
                let rule = ToolPermissionRule {
                    tool: target_tool,
                    command_prefix: command_prefix.clone(),
                    action: ToolPermissionAction::Allow,
                }
                .normalize()?;
                let mut rules = self
                    .session_rules
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                rules.entry(session_id.clone()).or_default().push(rule);
            }
            ApprovalDecision::AllowGlobal {
                command_prefix,
                tool_pattern,
            } => {
                let target_tool =
                    resolve_allowed_tool_target(&entry.info, tool_pattern.as_deref())?;
                let rule = ToolPermissionRule {
                    tool: target_tool,
                    command_prefix: command_prefix.clone(),
                    action: ToolPermissionAction::Allow,
                };
                self.policy_store.upsert_rule(rule)?;
            }
            ApprovalDecision::AllowOnce | ApprovalDecision::Deny { .. } => {}
        }

        let info = entry.info.clone();
        self.hub.publish_approval_resolved(
            session_id,
            approval_id.to_owned(),
            decision_label(&decision),
        );
        let _ = entry.tx.send(decision);
        Ok(info)
    }

    /// Removes session-scoped rules and cancels any pending approvals for `session_id`.
    pub fn clear_session(&self, session_id: &SessionId) {
        {
            let mut rules = self
                .session_rules
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            rules.remove(session_id);
        }
        let removed: Vec<String> = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let ids: Vec<String> = pending
                .iter()
                .filter(|(_, entry)| entry.info.session_id == session_id.as_str())
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                pending.remove(id);
            }
            ids
        };
        for id in removed {
            self.hub
                .publish_approval_resolved(session_id, id, "cancelled");
        }
    }

    fn allocate_id(&self) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let ms = Timestamp::now().as_millisecond();
        format!("apr-{ms}-{seq}")
    }

    fn session_rules_for(&self, session_id: &SessionId) -> Vec<ToolPermissionRule> {
        let guard = self
            .session_rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(session_id).cloned().unwrap_or_default()
    }
}

#[async_trait]
impl ToolAuthorizer for ApprovalBroker {
    async fn authorize(
        &self,
        request: ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<AuthorizationOutcome, AgentError> {
        let policy = match self.policy_store.snapshot() {
            Ok(policy) => policy,
            Err(error) => {
                tracing::error!(error = %error, "failed to load tool permission policy; defaulting to ask");
                super::ToolPermissionPolicy::default()
            }
        };
        let session_rules = self.session_rules_for(&request.session_id);
        let (action, matched_rule) =
            policy.evaluate(&request.tool_name, &request.arguments, &session_rules);

        match action {
            ToolPermissionAction::Allow => {
                return Ok(AuthorizationOutcome::Allowed {
                    decision: ToolAuditDecision::AutoAllowed,
                    matched_rule: Some(matched_rule),
                });
            }
            ToolPermissionAction::Deny => {
                return Ok(AuthorizationOutcome::Denied {
                    decision: ToolAuditDecision::PolicyDenied,
                    matched_rule: Some(matched_rule.clone()),
                    message: format!(
                        "tool `{}` is denied by permission policy ({matched_rule})",
                        request.tool_name
                    ),
                });
            }
            ToolPermissionAction::Ask => {}
        }

        let approval_id = self.allocate_id();
        let suggested_command_prefix = if request.tool_name == "exec" {
            request
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .and_then(suggest_command_prefix)
        } else {
            None
        };
        let info = PendingApproval {
            approval_id: approval_id.clone(),
            session_id: request.session_id.as_str().to_owned(),
            turn_id: request.turn_id.as_str().to_owned(),
            call_id: request.call_id.clone(),
            tool_name: request.tool_name.clone(),
            tool_source: classify_tool_source(&request.tool_name),
            arguments: request.arguments.clone(),
            suggested_command_prefix,
            created_at: Timestamp::now().to_string(),
        };

        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.insert(
                approval_id.clone(),
                PendingEntry {
                    info: info.clone(),
                    tx,
                },
            );
        }
        self.hub.publish_approval_requested(info);

        let decision = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                let mut guard = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let removed = guard.remove(&approval_id).is_some();
                drop(guard);
                if removed {
                    self.hub.publish_approval_resolved(
                        &request.session_id,
                        approval_id,
                        "cancelled",
                    );
                }
                return Err(AgentError::Cancelled);
            }
            res = rx => match res {
                Ok(decision) => decision,
                Err(_) => return Err(AgentError::Cancelled),
            }
        };

        Ok(decision_to_outcome(&request.tool_name, decision))
    }

    async fn record_audit(&self, entry: NewToolAuditEntry) {
        let Some(store) = &self.audit_store else {
            return;
        };
        if let Err(error) = store.append_audit(entry).await {
            tracing::error!(error = %error, "failed to persist tool audit entry");
        }
    }
}

fn decision_to_outcome(tool_name: &str, decision: ApprovalDecision) -> AuthorizationOutcome {
    match decision {
        ApprovalDecision::AllowOnce => AuthorizationOutcome::Allowed {
            decision: ToolAuditDecision::AllowOnce,
            matched_rule: Some("user:allow_once".to_owned()),
        },
        ApprovalDecision::AllowSession {
            command_prefix,
            tool_pattern,
        } => {
            let target = tool_pattern.as_deref().unwrap_or(tool_name);
            AuthorizationOutcome::Allowed {
                decision: ToolAuditDecision::AllowSession,
                matched_rule: Some(match command_prefix {
                    Some(prefix) => format!("session:{target}({prefix})"),
                    None => format!("session:{target}"),
                }),
            }
        }
        ApprovalDecision::AllowGlobal {
            command_prefix,
            tool_pattern,
        } => {
            let target = tool_pattern.as_deref().unwrap_or(tool_name);
            AuthorizationOutcome::Allowed {
                decision: ToolAuditDecision::AllowGlobal,
                matched_rule: Some(match command_prefix {
                    Some(prefix) => format!("global:{target}({prefix})"),
                    None => format!("global:{target}"),
                }),
            }
        }
        ApprovalDecision::Deny { reason } => {
            let trimmed = reason
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty());
            let message = match trimmed {
                Some(text) => format!("user denied tool `{tool_name}`: {text}"),
                None => format!("user denied tool `{tool_name}`"),
            };
            AuthorizationOutcome::Denied {
                decision: ToolAuditDecision::UserDenied,
                matched_rule: Some("user:deny".to_owned()),
                message,
            }
        }
    }
}

/// Validates an optional `tool_pattern` override on an approval decision.
///
/// Only the exact pending tool name or its own MCP server wildcard
/// (`mcp__<server>__*`) is accepted, preventing privilege escalation to `*`.
fn resolve_allowed_tool_target(
    info: &PendingApproval,
    tool_pattern: Option<&str>,
) -> Result<String, ToolPolicyError> {
    let Some(raw) = tool_pattern
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(info.tool_name.clone());
    };
    if raw == info.tool_name {
        return Ok(raw.to_owned());
    }
    if let Some(server_id) = info.tool_source.strip_prefix("mcp:") {
        let server_wildcard = format!("mcp__{server_id}__*");
        if raw == server_wildcard {
            return Ok(server_wildcard);
        }
    }
    Err(ToolPolicyError::InvalidRule(format!(
        "tool_pattern `{raw}` is not permitted for approval of `{}`",
        info.tool_name
    )))
}

const fn decision_label(decision: &ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::AllowOnce => "allow_once",
        ApprovalDecision::AllowSession { .. } => "allow_session",
        ApprovalDecision::AllowGlobal { .. } => "allow_global",
        ApprovalDecision::Deny { .. } => "denied",
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{
        ApprovalBroker, ApprovalDecision, ApprovalRequest, AuthorizationOutcome, ToolAuthorizer,
    };
    use crate::sessions::EventHub;
    use crate::tool_policy::{ToolAuditDecision, ToolPermissionStore};
    use crate::{SessionId, TurnId};

    #[tokio::test]
    async fn approval_broker_pauses_until_resolved_and_remembers_session_rule() {
        let store = Arc::new(ToolPermissionStore::default());
        let hub = EventHub::new(16);
        let broker = Arc::new(ApprovalBroker::new(store, None, hub));
        let session_id = SessionId::new("s-approve").expect("session id");
        let turn_id = TurnId::new("t-1").expect("turn id");

        let broker_task = Arc::clone(&broker);
        let sid = session_id.clone();
        let tid = turn_id.clone();
        let handle = tokio::spawn(async move {
            broker_task
                .authorize(
                    ApprovalRequest {
                        session_id: sid,
                        turn_id: tid,
                        call_id: "c1".to_owned(),
                        tool_name: "write".to_owned(),
                        arguments: json!({"path": "a.txt"}),
                    },
                    CancellationToken::new(),
                )
                .await
        });

        // Wait until the pending approval is registered.
        let pending = loop {
            let list = broker.list_pending(&session_id);
            if let Some(first) = list.into_iter().next() {
                break first;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(pending.tool_name, "write");

        broker
            .resolve(
                &session_id,
                &pending.approval_id,
                ApprovalDecision::AllowSession {
                    command_prefix: None,
                    tool_pattern: None,
                },
            )
            .expect("resolve");

        let outcome = handle.await.expect("join").expect("authorized");
        assert_eq!(
            outcome,
            AuthorizationOutcome::Allowed {
                decision: ToolAuditDecision::AllowSession,
                matched_rule: Some("session:write".to_owned()),
            }
        );

        // Second write in the same session is now auto-allowed without pausing.
        let second = broker
            .authorize(
                ApprovalRequest {
                    session_id,
                    turn_id,
                    call_id: "c2".to_owned(),
                    tool_name: "write".to_owned(),
                    arguments: json!({"path": "b.txt"}),
                },
                CancellationToken::new(),
            )
            .await
            .expect("second authorized");
        assert_eq!(
            second,
            AuthorizationOutcome::Allowed {
                decision: ToolAuditDecision::AutoAllowed,
                matched_rule: Some("session:write".to_owned()),
            }
        );
    }

    #[tokio::test]
    async fn approval_broker_unblocks_on_cancellation() {
        let store = Arc::new(ToolPermissionStore::default());
        let hub = EventHub::new(16);
        let broker = Arc::new(ApprovalBroker::new(store, None, hub));
        let session_id = SessionId::new("s-cancel").expect("session id");
        let turn_id = TurnId::new("t-1").expect("turn id");
        let cancel = CancellationToken::new();

        let broker_task = Arc::clone(&broker);
        let sid = session_id.clone();
        let cancel_clone = cancel.clone();
        let handle = tokio::spawn(async move {
            broker_task
                .authorize(
                    ApprovalRequest {
                        session_id: sid,
                        turn_id,
                        call_id: "c1".to_owned(),
                        tool_name: "edit".to_owned(),
                        arguments: json!({}),
                    },
                    cancel_clone,
                )
                .await
        });

        while broker.list_pending(&session_id).is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();

        let err = handle.await.expect("join").expect_err("must cancel");
        assert!(matches!(err, crate::AgentError::Cancelled));
        assert_eq!(broker.list_pending(&session_id).len(), 0);
    }

    #[test]
    fn resolve_allowed_tool_target_permits_mcp_server_wildcard_only() {
        let info = super::PendingApproval {
            approval_id: "apr-1".to_owned(),
            session_id: "s-1".to_owned(),
            turn_id: "t-1".to_owned(),
            call_id: "c-1".to_owned(),
            tool_name: "mcp__zword__find_string".to_owned(),
            tool_source: "mcp:zword".to_owned(),
            arguments: json!({}),
            suggested_command_prefix: None,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        assert_eq!(
            super::resolve_allowed_tool_target(&info, Some("mcp__zword__*")).expect("allowed"),
            "mcp__zword__*"
        );
        assert!(super::resolve_allowed_tool_target(&info, Some("*")).is_err());
        assert!(super::resolve_allowed_tool_target(&info, Some("mcp__other__*")).is_err());
    }
}
