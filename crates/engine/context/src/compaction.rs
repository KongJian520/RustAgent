//! Token budgeting, out-of-band tool artifact masking, and structured/emergency compaction.

use harness_kernel::ScopeId;
use harness_protocol::{
    ChatMessage, MessageOrigin, MessageRole, SessionId, TokenCountSource, ToolSpec, event_kind,
};

pub(crate) struct CompactionMetrics {
    pub(crate) estimated_tokens: u64,
    pub(crate) compacted: bool,
    pub(crate) dropped_messages: usize,
    pub(crate) summary_bytes: usize,
    pub(crate) duration_ms: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct CompactionAuditMetrics {
    pub(crate) folded_count: usize,
    pub(crate) tokens_before: u64,
    pub(crate) messages_after: usize,
    pub(crate) count_source: TokenCountSource,
    pub(crate) summary_bytes: usize,
    pub(crate) duration_ms: u64,
}

/// Token estimation and budget scaling helpers backed by `cl100k_base`.
pub(crate) struct TokenBudget;

impl TokenBudget {
    pub(crate) fn count_tokens(text: &str) -> u64 {
        if text.is_empty() {
            return 0;
        }
        // cl100k_base is used as a platform-independent fallback estimator when provider usage is absent.
        let bpe = tiktoken_rs::cl100k_base_singleton();
        u64::try_from(bpe.encode_with_special_tokens(text).len()).unwrap_or(u64::MAX)
    }

    pub(crate) fn estimate_tools_tokens(tools: &[ToolSpec]) -> u64 {
        let json = serde_json::to_string(tools).unwrap_or_default();
        Self::count_tokens(&json).saturating_add(8)
    }

    pub(crate) fn estimate_message_tokens(msg: &ChatMessage) -> u64 {
        let mut total = Self::count_tokens(&msg.content).saturating_add(8);
        if let Some(reasoning) = &msg.reasoning {
            total = total.saturating_add(Self::count_tokens(reasoning));
        }
        for call in &msg.tool_calls {
            total = total
                .saturating_add(Self::count_tokens(&call.name))
                .saturating_add(Self::count_tokens(&call.arguments.to_string()));
        }
        total
    }

    pub(crate) fn estimate_total_tokens(
        system_message: &ChatMessage,
        history: &[ChatMessage],
        tool_tokens: u64,
    ) -> u64 {
        Self::estimate_message_tokens(system_message)
            + history
                .iter()
                .map(Self::estimate_message_tokens)
                .sum::<u64>()
            + tool_tokens
    }

    pub(crate) fn scale_tokens_by_ratio(max_tokens: u64, ratio: f64) -> u64 {
        let formatted = format!("{ratio:.4}");
        let basis_points: u128 = formatted
            .split_once('.')
            .and_then(|(whole, frac)| format!("{whole}{frac}").parse().ok())
            .unwrap_or(10_000);
        let scaled = u128::from(max_tokens).saturating_mul(basis_points) / 10_000;
        u64::try_from(scaled).unwrap_or(u64::MAX)
    }
}

/// Stateless history compaction, safe split calculation, artifact masking, and audit helpers.
pub(crate) struct HistoryCompactor;

impl HistoryCompactor {
    /// Computes a safe compaction split index that never severs an `Assistant(tool_calls)` message
    /// from its subsequent `Tool` result messages.
    pub(crate) fn compute_safe_split_index(history: &[ChatMessage], keep_recent: usize) -> usize {
        let mut split_at = history.len().saturating_sub(keep_recent);
        while split_at > 0 && history[split_at].role == MessageRole::Tool {
            split_at -= 1;
        }
        if split_at > 0
            && history[split_at - 1].role == MessageRole::Assistant
            && !history[split_at - 1].tool_calls.is_empty()
        {
            split_at -= 1;
        }
        split_at
    }

    pub(crate) fn mask_old_tool_outputs(
        history: &mut [ChatMessage],
        keep_recent: usize,
        max_unspilled_bytes: usize,
    ) -> usize {
        let mut seen = 0usize;
        let mut modified = 0usize;
        let cap = max_unspilled_bytes.max(256);

        for message in history.iter_mut().rev() {
            if message.role != MessageRole::Tool {
                continue;
            }
            if seen < keep_recent {
                seen += 1;
                continue;
            }
            // Prefer structured out-of-band `artifact_path` over text marker parsing.
            if let Some(path) = &message.artifact_path {
                let replacement = format!(
                    "[old tool output omitted to save context; full output saved to {}]",
                    path.display()
                );
                if message.content != replacement {
                    message.content = replacement;
                    modified += 1;
                }
            } else if let Some(path) = Self::legacy_tool_artifact_path(&message.content) {
                let replacement = format!(
                    "[old tool output omitted to save context; full output saved to {path}]"
                );
                if message.content != replacement {
                    message.content = replacement;
                    modified += 1;
                }
            } else if message.content.len() > cap {
                let mut end = cap;
                while end > 0 && !message.content.is_char_boundary(end) {
                    end -= 1;
                }
                message.content.truncate(end);
                message
                    .content
                    .push_str("\n...[old tool output truncated to save context]");
                modified += 1;
            }
        }
        modified
    }

    /// Builds a structured state-oriented compaction summary preserving user requests,
    /// tool actions, artifact paths, and recent assistant conclusions.
    pub(crate) fn structured_state_summary(messages: &[ChatMessage]) -> ChatMessage {
        let mut user_items = Vec::new();
        let mut tool_actions = Vec::new();
        let mut artifacts = Vec::new();
        let mut assistant_notes = Vec::new();

        for msg in messages {
            if let Some(path) = &msg.artifact_path {
                artifacts.push(path.display().to_string());
            }
            match msg.role {
                MessageRole::User if msg.origin == MessageOrigin::User => {
                    let snippet: String = msg.content.chars().take(160).collect();
                    if !snippet.trim().is_empty() {
                        user_items.push(snippet);
                    }
                }
                MessageRole::Assistant => {
                    if !msg.tool_calls.is_empty() {
                        let names: Vec<&str> =
                            msg.tool_calls.iter().map(|c| c.name.as_str()).collect();
                        tool_actions.push(names.join(", "));
                    }
                    if !msg.content.trim().is_empty() {
                        let snippet: String = msg.content.chars().take(160).collect();
                        assistant_notes.push(snippet);
                    }
                }
                MessageRole::Tool => {
                    if msg.artifact_path.is_none()
                        && let Some(legacy) = Self::legacy_tool_artifact_path(&msg.content)
                    {
                        artifacts.push(legacy.to_owned());
                    }
                }
                _ => {}
            }
        }

        let mut lines = Vec::new();
        lines.push(format!(
            "[Compacted summary of {} earlier messages]",
            messages.len()
        ));
        if !user_items.is_empty() {
            lines.push("Goals & User Requests:".into());
            for item in user_items.iter().take(4) {
                lines.push(format!("- {item}"));
            }
        }
        if !tool_actions.is_empty() {
            lines.push(format!("Tools Invoked: {}", tool_actions.join(" -> ")));
        }
        if !artifacts.is_empty() {
            artifacts.sort();
            artifacts.dedup();
            lines.push(format!("Referenced Artifacts: {}", artifacts.join(", ")));
        }
        if !assistant_notes.is_empty() {
            lines.push("Recent Decisions / Findings:".into());
            for note in assistant_notes.iter().rev().take(3).rev() {
                lines.push(format!("- {note}"));
            }
        }

        ChatMessage::compaction_summary(lines.join("\n"))
    }

    pub(crate) fn audit_compaction(
        scope_id: ScopeId,
        session_id: SessionId,
        metrics: CompactionAuditMetrics,
    ) {
        harness_protocol::audit::record_audit(
            event_kind::CONTEXT_COMPACTED,
            Some(session_id),
            None,
            Some(scope_id),
            serde_json::json!({
                "folded_records": metrics.folded_count,
                "tokens_before": metrics.tokens_before,
                "messages_after": metrics.messages_after,
                "count_source": metrics.count_source,
                "summary_bytes": metrics.summary_bytes,
                "duration_ms": metrics.duration_ms,
            }),
        );
    }

    fn legacy_tool_artifact_path(content: &str) -> Option<&str> {
        let marker = "full output saved to ";
        let start = content.rfind(marker)? + marker.len();
        let rest = &content[start..];
        Some(rest.split_once(']').map_or(rest, |(path, _)| path).trim())
    }
}

/// Emergency in-place compaction invoked after provider `ContextLimit` / `PayloadTooLarge` errors.
///
/// Preserves `Assistant(tool_calls)` + `Tool` group pairing, masks/truncates large tool outputs,
/// and folds older turns into a single `MessageOrigin::CompactionSummary` message at `history[0]`.
/// Returns the number of folded messages.
pub fn emergency_compact(
    history: &mut Vec<ChatMessage>,
    keep_recent: usize,
    max_tool_bytes: usize,
) -> usize {
    let cap = max_tool_bytes.max(256);
    for msg in history.iter_mut() {
        if msg.role == MessageRole::Tool {
            if let Some(path) = &msg.artifact_path {
                msg.content = format!(
                    "[emergency compaction: tool output omitted; full output saved to {}]",
                    path.display()
                );
            } else if msg.content.len() > cap {
                let mut end = cap;
                while end > 0 && !msg.content.is_char_boundary(end) {
                    end -= 1;
                }
                msg.content.truncate(end);
                msg.content
                    .push_str("\n...[truncated during emergency compaction]");
            }
        }
    }

    let split_at = HistoryCompactor::compute_safe_split_index(history, keep_recent.max(1));
    if split_at == 0 || split_at >= history.len() {
        return 0;
    }
    let older: Vec<ChatMessage> = history.drain(..split_at).collect();
    let folded = older.len();
    let summary = HistoryCompactor::structured_state_summary(&older);
    history.insert(0, summary);
    folded
}
