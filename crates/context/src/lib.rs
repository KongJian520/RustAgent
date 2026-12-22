//! Cache-friendly context assembly, token budgeting, and pluggable compaction plugin.

use std::sync::Arc;

use harness_kernel::{
    BoxFuture, InterceptOutcome, KernelError, Plugin, PluginId, PluginManifest, Scope,
};
use harness_protocol::{
    BeforeAssembleHook, ChatMessage, ChatRequest, CompactionRequest, ContextAssembleRequest,
    ContextAssembler, ContextBudget, ContextSection, EventEnvelope, EventId, HarnessEvent,
    MessageRole, OnCompactionHook, ProtocolError, SessionId, ToolSpec, capability, now_unix_ms,
};
use serde::Deserialize;

/// Canonical plugin identifier for the default context assembler.
pub const PLUGIN_ID: &str = "context.default";

const fn default_max_context_tokens() -> u64 {
    64_000
}

const fn default_compaction_threshold_ratio() -> f64 {
    0.8
}

const fn default_keep_recent_messages() -> usize {
    8
}

fn default_system_prompt() -> String {
    "You are an AI assistant running inside ai-harness-rs, a modular plugin-based agent harness. \
     Respond concisely, accurately, and in the user's language."
        .into()
}

/// Configuration table deserialized for `context.default`.
#[derive(Debug, Clone, Deserialize)]
pub struct ContextConfig {
    /// Maximum context token window before compaction triggers.
    #[serde(default = "default_max_context_tokens")]
    pub max_context_tokens: u64,
    /// Trigger compaction when estimated tokens exceed `max_context_tokens * ratio`.
    #[serde(default = "default_compaction_threshold_ratio")]
    pub compaction_threshold_ratio: f64,
    /// Number of most recent history messages kept verbatim during fallback compaction.
    #[serde(default = "default_keep_recent_messages")]
    pub keep_recent_messages: usize,
    /// Default system prompt used when callers do not supply a `StaticSystem` section.
    #[serde(default = "default_system_prompt")]
    pub default_system_prompt: String,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            max_context_tokens: default_max_context_tokens(),
            compaction_threshold_ratio: default_compaction_threshold_ratio(),
            keep_recent_messages: default_keep_recent_messages(),
            default_system_prompt: default_system_prompt(),
        }
    }
}

/// Default implementation of [`ContextAssembler`] with cache-stable section ordering and
/// `BeforeAssembleHook` / `OnCompactionHook` integration.
#[derive(Debug)]
pub struct DefaultContextAssembler {
    config: ContextConfig,
    scope: Scope,
}

impl DefaultContextAssembler {
    /// Creates an assembler bound to `scope` and `config`.
    #[must_use]
    pub fn new(scope: Scope, config: ContextConfig) -> Self {
        Self { config, scope }
    }

    fn compaction_trigger_tokens(&self) -> u64 {
        let ratio = self.config.compaction_threshold_ratio.clamp(0.1, 0.98);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "token threshold ratio is clamped to [0.1, 0.98] on a positive u64"
        )]
        let threshold = (self.config.max_context_tokens as f64 * ratio) as u64;
        threshold.max(1)
    }

    fn build_system_message(&self, mut sections: Vec<ContextSection>) -> ChatMessage {
        // Order sections by (kind, label) to keep the prompt-cache prefix stable.
        sections.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.label.cmp(&b.label)));

        let mut system_blocks = Vec::new();
        for section in sections {
            if !section.content.trim().is_empty() {
                system_blocks.push(section.content);
            }
        }
        if system_blocks.is_empty() {
            system_blocks.push(self.config.default_system_prompt.clone());
        }
        ChatMessage::system(system_blocks.join("\n\n"))
    }

    async fn compact_history_if_needed(
        &self,
        session_id: SessionId,
        system_message: &ChatMessage,
        history: &mut Vec<ChatMessage>,
        tool_tokens: u64,
        mut estimated: u64,
    ) -> Result<u64, ProtocolError> {
        let trigger = self.compaction_trigger_tokens();
        // Observation masking first: replace old tool outputs that already have a
        // full artifact on disk with a tiny pointer. No extra model call, and the
        // last `keep_recent_messages` tool outputs stay intact.
        if estimated > trigger {
            mask_old_tool_outputs(history, self.config.keep_recent_messages);
            estimated = estimate_total_tokens(system_message, history, tool_tokens);
        }
        let mut split_at = history
            .len()
            .saturating_sub(self.config.keep_recent_messages);
        while split_at > 0 && history[split_at].role == MessageRole::Tool {
            split_at -= 1;
        }
        if estimated <= trigger || split_at == 0 || split_at >= history.len() {
            return Ok(estimated);
        }

        let tokens_before = estimated;
        let budget = ContextBudget {
            estimated_tokens: estimated,
            max_tokens: self.config.max_context_tokens,
            message_count: history.len() + 1,
        };
        let older: Vec<ChatMessage> = history.drain(..split_at).collect();
        let req = CompactionRequest {
            session_id,
            messages: older,
            budget,
        };

        let (mut summary_msg, folded_count, checkpoint_event_id) = match self
            .scope
            .interceptors()
            .run::<OnCompactionHook>(req)
            .await?
        {
            InterceptOutcome::ShortCircuit(outcome) => (
                outcome.summary_message,
                outcome.folded_count,
                outcome.checkpoint_event_id,
            ),
            InterceptOutcome::Continue(req) => {
                let folded = req.messages.len();
                let summary = fallback_summarize(&req.messages);
                (summary, folded, None)
            }
        };
        // Never insert a second `system` message in the middle of history: several
        // OpenAI-compatible gateways reject non-leading system roles. The compacted
        // summary is a synthetic user message (the dynamic system section stays at 0).
        if summary_msg.role == MessageRole::System {
            summary_msg.role = MessageRole::User;
        }
        history.insert(0, summary_msg);
        estimated = estimate_total_tokens(system_message, history, tool_tokens);

        self.scope.bus().publish(EventEnvelope {
            event_id: EventId::new(),
            parent_id: None,
            seq: 0,
            timestamp_ms: now_unix_ms(),
            session_id: Some(session_id),
            agent_id: None,
            scope_id: self.scope.id(),
            payload: HarnessEvent::ContextCompacted {
                folded_records: folded_count,
                checkpoint_event_id,
            },
        });
        audit_compaction(self, session_id, folded_count, tokens_before, history.len());
        Ok(estimated)
    }
}

impl ContextAssembler for DefaultContextAssembler {
    fn assemble(
        &self,
        session_id: SessionId,
        sections: Vec<ContextSection>,
        history: Vec<ChatMessage>,
        tools: Vec<ToolSpec>,
    ) -> BoxFuture<'_, Result<(ChatRequest, ContextBudget), ProtocolError>> {
        Box::pin(async move {
            let assembled = match self
                .scope
                .interceptors()
                .run::<BeforeAssembleHook>(ContextAssembleRequest {
                    session_id,
                    sections,
                    history,
                    tools,
                })
                .await?
            {
                InterceptOutcome::Continue(req) | InterceptOutcome::ShortCircuit(req) => req,
            };
            let mut history = assembled.history;
            let tools = assembled.tools;

            let system_message = self.build_system_message(assembled.sections);
            let tool_tokens = estimate_tools_tokens(&tools);
            let estimated = estimate_total_tokens(&system_message, &history, tool_tokens);
            let estimated = self
                .compact_history_if_needed(
                    session_id,
                    &system_message,
                    &mut history,
                    tool_tokens,
                    estimated,
                )
                .await?;

            let mut messages = Vec::with_capacity(history.len() + 1);
            messages.push(system_message);
            messages.extend(history);

            let budget = ContextBudget {
                estimated_tokens: estimated,
                max_tokens: self.config.max_context_tokens,
                message_count: messages.len(),
            };

            let request = ChatRequest {
                model: None,
                messages,
                tools,
                tool_choice: None,
                max_tokens: None,
                temperature: None,
            };

            Ok((request, budget))
        })
    }
}

fn estimate_total_tokens(
    system_message: &ChatMessage,
    history: &[ChatMessage],
    tool_tokens: u64,
) -> u64 {
    estimate_message_tokens(system_message)
        + history.iter().map(estimate_message_tokens).sum::<u64>()
        + tool_tokens
}

fn audit_compaction(
    assembler: &DefaultContextAssembler,
    session_id: SessionId,
    folded_count: usize,
    tokens_before: u64,
    messages_after: usize,
) {
    harness_protocol::audit::record_audit(
        "context.compacted",
        Some(session_id),
        None,
        Some(assembler.scope.id()),
        serde_json::json!({
            "folded_records": folded_count,
            "tokens_before": tokens_before,
            "messages_after": messages_after,
        }),
    );
}

fn count_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    // cl100k_base is used as a platform-independent estimator for prompt size.
    // Real billing/budget decisions use the provider's reported `usage` instead.
    let bpe = tiktoken_rs::cl100k_base_singleton();
    u64::try_from(bpe.encode_with_special_tokens(text).len()).unwrap_or(u64::MAX)
}

fn estimate_tools_tokens(tools: &[ToolSpec]) -> u64 {
    let json = serde_json::to_string(tools).unwrap_or_default();
    count_tokens(&json).saturating_add(8)
}

fn tool_artifact_path(content: &str) -> Option<&str> {
    let marker = "full output saved to ";
    let start = content.rfind(marker)? + marker.len();
    let rest = &content[start..];
    Some(rest.split_once(']').map_or(rest, |(path, _)| path).trim())
}

fn mask_old_tool_outputs(history: &mut [ChatMessage], keep_recent: usize) {
    let mut seen = 0usize;
    for message in history.iter_mut().rev() {
        if message.role != MessageRole::Tool {
            continue;
        }
        if seen < keep_recent {
            seen += 1;
            continue;
        }
        if let Some(path) = tool_artifact_path(&message.content) {
            message.content =
                format!("[old tool output omitted to save context; full output saved to {path}]");
        }
    }
}

fn estimate_message_tokens(msg: &ChatMessage) -> u64 {
    let mut total = count_tokens(&msg.content).saturating_add(8);
    if let Some(reasoning) = &msg.reasoning {
        total = total.saturating_add(count_tokens(reasoning));
    }
    for call in &msg.tool_calls {
        total = total
            .saturating_add(count_tokens(&call.name))
            .saturating_add(count_tokens(&call.arguments.to_string()));
    }
    total
}

fn fallback_summarize(messages: &[ChatMessage]) -> ChatMessage {
    let mut lines = Vec::with_capacity(messages.len() + 1);
    lines.push(format!(
        "[Compacted summary of {} earlier messages]",
        messages.len()
    ));
    for msg in messages {
        let preview: String = msg.content.chars().take(120).collect();
        lines.push(format!("- {:?}: {preview}", msg.role));
    }
    ChatMessage::user(lines.join("\n"))
}

/// Kernel plugin mounting [`DefaultContextAssembler`] under [`capability::CONTEXT_ASSEMBLER`].
#[derive(Debug, Default)]
pub struct ContextPlugin;

impl ContextPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for ContextPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: ContextConfig = toml::Value::Table(config.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: id.clone(),
                source,
            })?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::CONTEXT_ASSEMBLER)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: ContextConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id,
                        source,
                    })?;
            tracing::info!(
                max_context_tokens = cfg.max_context_tokens,
                keep_recent = cfg.keep_recent_messages,
                "mounted context.default"
            );
            let assembler = Arc::new(DefaultContextAssembler::new(scope.clone(), cfg));
            scope.provide::<dyn ContextAssembler>(assembler)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use harness_kernel::{Priority, fn_interceptor};
    use harness_protocol::ContextSectionKind;

    use super::*;

    #[tokio::test]
    async fn orders_sections_for_cache_stability_and_compacts_when_over_budget() {
        let scope = Scope::root("test");
        let cfg = ContextConfig {
            max_context_tokens: 120,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 2,
            default_system_prompt: "base".into(),
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);

        let sections = vec![
            ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: "state".into(),
                content: "DYNAMIC".into(),
            },
            ContextSection {
                kind: ContextSectionKind::StaticSystem,
                label: "sys".into(),
                content: "STATIC".into(),
            },
        ];

        let history: Vec<ChatMessage> = (0..6)
            .map(|i| ChatMessage::user(format!("turn {i}: {}", "x".repeat(80))))
            .collect();

        let (req, budget) = assembler
            .assemble(SessionId::new(), sections, history, Vec::new())
            .await
            .expect("assemble");

        assert!(
            req.messages[0].content.starts_with("STATIC"),
            "StaticSystem must precede DynamicState for prompt-cache stability"
        );
        // 1 system prompt + 1 compacted summary + 2 kept recent messages = 4
        assert_eq!(req.messages.len(), 4);
        assert!(req.messages[1].content.contains("Compacted summary of 4"));
        assert_eq!(budget.message_count, 4);
    }

    #[tokio::test]
    async fn before_assemble_hook_injects_workspace_rules_between_static_and_dynamic() {
        let root = Scope::root("test-hook");
        let context_scope = root.fork("context").expect("child scope");
        let plugin_scope = root.fork("skills").expect("plugin scope");

        plugin_scope
            .intercept_global::<BeforeAssembleHook>(
                Priority::NORMAL,
                Arc::new(fn_interceptor::<BeforeAssembleHook, _>(|mut req| {
                    Box::pin(async move {
                        req.sections.push(ContextSection {
                            kind: ContextSectionKind::WorkspaceRules,
                            label: "skills.catalog".into(),
                            content: "SKILLS_CATALOG".into(),
                        });
                        Ok(InterceptOutcome::Continue(req))
                    })
                })),
            )
            .expect("register hook");

        let assembler = DefaultContextAssembler::new(context_scope, ContextConfig::default());
        let sections = vec![
            ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: "agent.role".into(),
                content: "DYNAMIC_ROLE".into(),
            },
            ContextSection {
                kind: ContextSectionKind::StaticSystem,
                label: "runner.system".into(),
                content: "STATIC_SYSTEM".into(),
            },
        ];

        let (req, budget) = assembler
            .assemble(SessionId::new(), sections, Vec::new(), Vec::new())
            .await
            .expect("assemble");

        assert_eq!(
            req.messages[0].content,
            "STATIC_SYSTEM\n\nSKILLS_CATALOG\n\nDYNAMIC_ROLE"
        );
        assert!(budget.estimated_tokens > 0);
    }

    #[tokio::test]
    async fn masks_old_artifact_tool_outputs_before_llm_free_summary() {
        let scope = Scope::root("test-mask");
        let cfg = ContextConfig {
            max_context_tokens: 500,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 1,
            default_system_prompt: "base".into(),
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);
        let mut history = Vec::new();
        for i in 0..4 {
            history.push(ChatMessage::tool_result(
                harness_protocol::ToolCallId::new(format!("call-{i}")),
                format!(
                    "{} [output truncated: 1000 bytes total; full output saved to /tmp/artifacts/out-{i}.log]",
                    "x".repeat(400)
                ),
            ));
        }
        let last = history[3].content.clone();
        let (req, _budget) = assembler
            .assemble(SessionId::new(), Vec::new(), history, Vec::new())
            .await
            .expect("assemble");
        assert_eq!(
            req.messages.len(),
            5,
            "system + 4 messages; masking must not drop rounds"
        );
        assert!(req.messages[1].content.contains("old tool output omitted"));
        assert!(req.messages[1].content.contains("/tmp/artifacts/out-0.log"));
        assert_eq!(
            req.messages[4].content, last,
            "most recent tool output stays intact"
        );
        assert!(
            !req.messages
                .iter()
                .any(|m| m.content.contains("Compacted summary")),
            "masking alone should bring context below threshold"
        );
    }

    #[tokio::test]
    async fn compaction_never_splits_assistant_tool_calls_and_uses_user_summary() {
        let scope = Scope::root("test-pairs");
        let cfg = ContextConfig {
            max_context_tokens: 100,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 2,
            default_system_prompt: "base".into(),
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);
        let mut history = Vec::new();
        for i in 0..4 {
            let id = harness_protocol::ToolCallId::new(format!("t{i}"));
            history.push(ChatMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                reasoning: None,
                tool_calls: vec![harness_protocol::ToolCallRequest {
                    id: id.clone(),
                    name: "fs_read".into(),
                    arguments: serde_json::json!({"path": "a"}),
                }],
                tool_call_id: None,
            });
            history.push(ChatMessage::tool_result(id, "x".repeat(200)));
        }
        let (req, _budget) = assembler
            .assemble(SessionId::new(), Vec::new(), history, Vec::new())
            .await
            .expect("assemble");
        assert_eq!(req.messages[0].role, MessageRole::System);
        assert_eq!(req.messages[1].role, MessageRole::User);
        assert_eq!(req.messages[2].role, MessageRole::Assistant);
        assert_eq!(req.messages[3].role, MessageRole::Tool);
        assert!(req.messages[1].content.contains("Compacted summary"));
        assert!(
            !req.messages
                .iter()
                .skip(1)
                .any(|m| m.role == MessageRole::System)
        );
    }
}
