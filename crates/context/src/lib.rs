//! Cache-friendly context assembly, real-usage token budgeting, structured compaction,
//! out-of-band artifact masking, and emergency recovery (`WP3`).

mod compaction;
mod model_compactor;

use std::sync::Arc;
use std::time::Instant;

use harness_kernel::{
    BoxFuture, InterceptOutcome, KernelError, Plugin, PluginId, PluginManifest, Scope,
};
use harness_protocol::{
    BeforeAssembleHook, ChatMessage, ChatRequest, CompactionRequest, ContextAssembleRequest,
    ContextAssembler, ContextBudget, ContextSection, EventEnvelope, EventId, HarnessEvent,
    MessageOrigin, MessageRole, OnCompactionHook, ProtocolError, SessionId, TokenCountSource,
    TokenUsage, ToolSpec, capability, now_unix_ms,
};
use serde::Deserialize;

pub use compaction::emergency_compact;
use compaction::{CompactionAuditMetrics, CompactionMetrics, HistoryCompactor, TokenBudget};
pub use model_compactor::{MODEL_COMPACTOR_PLUGIN_ID, ModelCompactorPlugin};

/// Canonical plugin identifier for the default context assembler.
pub const PLUGIN_ID: &str = "context.default";

const fn default_max_context_tokens() -> u64 {
    64_000
}

const fn default_compaction_threshold_ratio() -> f64 {
    0.8
}

const fn default_hard_compaction_threshold_ratio() -> f64 {
    0.95
}

const fn default_keep_recent_messages() -> usize {
    8
}

const fn default_max_unspilled_tool_bytes() -> usize {
    4_096
}

fn default_system_prompt() -> String {
    "You are an AI assistant running inside ai-harness-rs, a modular plugin-based agent harness. \
     Respond concisely, accurately, and in the user's language."
        .into()
}

/// Configuration table deserialized for `context.default`.
#[derive(Debug, Clone, Deserialize)]
pub struct ContextConfig {
    /// Configured maximum context token budget.
    #[serde(default = "default_max_context_tokens")]
    pub max_context_tokens: u64,
    /// Optional model-reported context window; effective max is `min(max_context_tokens, model_context_window)`.
    #[serde(default)]
    pub model_context_window: Option<u64>,
    /// Soft compaction threshold ratio (`effective_max * ratio`).
    #[serde(default = "default_compaction_threshold_ratio")]
    pub compaction_threshold_ratio: f64,
    /// Hard compaction threshold ratio triggering aggressive truncation (`effective_max * ratio`).
    #[serde(default = "default_hard_compaction_threshold_ratio")]
    pub hard_compaction_threshold_ratio: f64,
    /// Number of most recent history messages kept verbatim during fallback compaction.
    #[serde(default = "default_keep_recent_messages")]
    pub keep_recent_messages: usize,
    /// Maximum byte length retained for older tool outputs that lack an artifact path.
    #[serde(default = "default_max_unspilled_tool_bytes")]
    pub max_unspilled_tool_bytes: usize,
    /// Default system prompt used when callers do not supply a `StaticSystem` section.
    #[serde(default = "default_system_prompt")]
    pub default_system_prompt: String,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            max_context_tokens: default_max_context_tokens(),
            model_context_window: None,
            compaction_threshold_ratio: default_compaction_threshold_ratio(),
            hard_compaction_threshold_ratio: default_hard_compaction_threshold_ratio(),
            keep_recent_messages: default_keep_recent_messages(),
            max_unspilled_tool_bytes: default_max_unspilled_tool_bytes(),
            default_system_prompt: default_system_prompt(),
        }
    }
}

/// Default implementation of [`ContextAssembler`] with cache-stable section ordering,
/// provider-usage budgeting, out-of-band artifact masking, and structured compaction.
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

    /// Computes the effective maximum context window: `min(configured, model_window)`.
    #[must_use]
    pub fn effective_max_tokens(&self) -> u64 {
        let configured = self.config.max_context_tokens.max(1);
        self.config
            .model_context_window
            .map_or(configured, |window| configured.min(window.max(1)))
    }

    fn compaction_trigger_tokens(&self) -> u64 {
        let ratio = self.config.compaction_threshold_ratio.clamp(0.1, 0.98);
        TokenBudget::scale_tokens_by_ratio(self.effective_max_tokens(), ratio).max(1)
    }

    fn hard_trigger_tokens(&self) -> u64 {
        let ratio = self.config.hard_compaction_threshold_ratio.clamp(0.5, 0.99);
        TokenBudget::scale_tokens_by_ratio(self.effective_max_tokens(), ratio)
            .max(self.compaction_trigger_tokens())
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
        measured_tokens: u64,
        count_source: TokenCountSource,
    ) -> Result<CompactionMetrics, ProtocolError> {
        let trigger = self.compaction_trigger_tokens();
        let started = Instant::now();
        let mut estimated = measured_tokens;

        // Pass 1: out-of-band artifact masking + old unspilled tool truncation (zero model calls).
        let (estimated_after_mask, compacted) =
            self.mask_before_summary(system_message, history, tool_tokens, estimated, trigger);
        estimated = estimated_after_mask;

        let split_at =
            HistoryCompactor::compute_safe_split_index(history, self.config.keep_recent_messages);
        if estimated <= trigger || split_at == 0 || split_at >= history.len() {
            return Ok(self.finish_without_summary(
                system_message,
                history,
                tool_tokens,
                estimated,
                compacted,
                started,
            ));
        }

        let tokens_before = estimated;
        let max_tokens = self.effective_max_tokens();
        let budget = ContextBudget {
            estimated_tokens: estimated,
            max_tokens,
            message_count: history.len() + 1,
            compacted: false,
            count_source,
            dropped_messages: 0,
            summary_bytes: 0,
            compaction_duration_ms: 0,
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
                let summary = HistoryCompactor::structured_state_summary(&req.messages);
                (summary, folded, None)
            }
        };

        // Never insert a second `system` message in history; always stamp `CompactionSummary`.
        if summary_msg.role == MessageRole::System {
            summary_msg.role = MessageRole::User;
        }
        summary_msg.origin = MessageOrigin::CompactionSummary;
        let summary_bytes = summary_msg.content.len();
        history.insert(0, summary_msg);
        estimated = TokenBudget::estimate_total_tokens(system_message, history, tool_tokens);

        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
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
        HistoryCompactor::audit_compaction(
            self.scope.id(),
            session_id,
            CompactionAuditMetrics {
                folded_count,
                tokens_before,
                messages_after: history.len(),
                count_source,
                summary_bytes,
                duration_ms,
            },
        );

        Ok(CompactionMetrics {
            estimated_tokens: estimated,
            compacted: true,
            dropped_messages: folded_count,
            summary_bytes,
            duration_ms,
        })
    }

    fn mask_before_summary(
        &self,
        system_message: &ChatMessage,
        history: &mut [ChatMessage],
        tool_tokens: u64,
        estimated: u64,
        trigger: u64,
    ) -> (u64, bool) {
        if estimated <= trigger {
            return (estimated, false);
        }
        let masked = HistoryCompactor::mask_old_tool_outputs(
            history,
            self.config.keep_recent_messages,
            self.config.max_unspilled_tool_bytes,
        );
        if masked > 0 {
            return (
                TokenBudget::estimate_total_tokens(system_message, history, tool_tokens),
                true,
            );
        }
        (estimated, false)
    }

    fn finish_without_summary(
        &self,
        system_message: &ChatMessage,
        history: &mut Vec<ChatMessage>,
        tool_tokens: u64,
        estimated: u64,
        compacted: bool,
        started: Instant,
    ) -> CompactionMetrics {
        let hard_trigger = self.hard_trigger_tokens();
        if estimated > hard_trigger {
            let dropped = emergency_compact(
                history,
                self.config.keep_recent_messages.min(2),
                self.config.max_unspilled_tool_bytes.min(1_024),
            );
            let final_est =
                TokenBudget::estimate_total_tokens(system_message, history, tool_tokens);
            return CompactionMetrics {
                estimated_tokens: final_est,
                compacted: compacted || dropped > 0,
                dropped_messages: dropped,
                summary_bytes: history.first().map_or(0, |m| m.content.len()),
                duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            };
        }
        CompactionMetrics {
            estimated_tokens: estimated,
            compacted,
            dropped_messages: 0,
            summary_bytes: 0,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }

    async fn assemble_internal(
        &self,
        session_id: SessionId,
        sections: Vec<ContextSection>,
        history: Vec<ChatMessage>,
        tools: Vec<ToolSpec>,
        last_usage: Option<TokenUsage>,
    ) -> Result<(ChatRequest, ContextBudget), ProtocolError> {
        let assembled = match self
            .scope
            .interceptors()
            .run::<BeforeAssembleHook>(ContextAssembleRequest {
                session_id,
                sections,
                history,
                tools,
                last_usage,
            })
            .await?
        {
            InterceptOutcome::Continue(req) | InterceptOutcome::ShortCircuit(req) => req,
        };
        let mut history = assembled.history;
        let tools = assembled.tools;

        let system_message = self.build_system_message(assembled.sections);
        let tool_tokens = TokenBudget::estimate_tools_tokens(&tools);
        let local_estimated =
            TokenBudget::estimate_total_tokens(&system_message, &history, tool_tokens);
        let (measured, count_source) = match assembled.last_usage.filter(|u| u.prompt_tokens > 0) {
            Some(usage) => (
                usage.prompt_tokens.max(local_estimated),
                TokenCountSource::ProviderUsage,
            ),
            None => (local_estimated, TokenCountSource::Estimated),
        };

        let metrics = self
            .compact_history_if_needed(
                session_id,
                &system_message,
                &mut history,
                tool_tokens,
                measured,
                count_source,
            )
            .await?;

        let mut messages = Vec::with_capacity(history.len() + 1);
        messages.push(system_message);
        messages.extend(history);

        let budget = ContextBudget {
            estimated_tokens: metrics.estimated_tokens,
            max_tokens: self.effective_max_tokens(),
            message_count: messages.len(),
            compacted: metrics.compacted,
            count_source,
            dropped_messages: metrics.dropped_messages,
            summary_bytes: metrics.summary_bytes,
            compaction_duration_ms: metrics.duration_ms,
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
            self.assemble_internal(session_id, sections, history, tools, None)
                .await
        })
    }

    fn assemble_with_usage(
        &self,
        session_id: SessionId,
        sections: Vec<ContextSection>,
        history: Vec<ChatMessage>,
        tools: Vec<ToolSpec>,
        last_usage: Option<TokenUsage>,
    ) -> BoxFuture<'_, Result<(ChatRequest, ContextBudget), ProtocolError>> {
        Box::pin(async move {
            self.assemble_internal(session_id, sections, history, tools, last_usage)
                .await
        })
    }

    fn emergency_compact(
        &self,
        history: &mut Vec<ChatMessage>,
        keep_recent: usize,
        max_tool_bytes: usize,
    ) -> usize {
        emergency_compact(history, keep_recent, max_tool_bytes)
    }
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
    use std::path::PathBuf;

    use harness_kernel::{Priority, fn_interceptor};
    use harness_protocol::{CompactionOutcome, ContextSectionKind, ToolCallId};

    use super::*;

    #[tokio::test]
    async fn orders_sections_for_cache_stability_and_compacts_when_over_budget() {
        let scope = Scope::root("test");
        let cfg = ContextConfig {
            max_context_tokens: 120,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 2,
            default_system_prompt: "base".into(),
            ..ContextConfig::default()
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
        assert_eq!(req.messages.len(), 4);
        assert_eq!(req.messages[1].role, MessageRole::User);
        assert_eq!(req.messages[1].origin, MessageOrigin::CompactionSummary);
        assert!(req.messages[1].content.contains("Compacted summary of 4"));
        assert_eq!(budget.message_count, 4);
        assert!(budget.compacted);
        assert_eq!(budget.dropped_messages, 4);
    }

    #[tokio::test]
    async fn on_compaction_hook_summary_is_always_stamped_compaction_summary() {
        let scope = Scope::root("test-compact-hook");
        scope
            .intercept::<OnCompactionHook>(
                Priority::NORMAL,
                Arc::new(fn_interceptor::<OnCompactionHook, _>(|req| {
                    Box::pin(async move {
                        Ok(InterceptOutcome::ShortCircuit(CompactionOutcome {
                            summary_message: ChatMessage::system("custom summary"),
                            folded_count: req.messages.len(),
                            checkpoint_event_id: None,
                        }))
                    })
                })),
            )
            .expect("register compaction hook");

        let cfg = ContextConfig {
            max_context_tokens: 120,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 1,
            default_system_prompt: "base".into(),
            ..ContextConfig::default()
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);
        let history: Vec<ChatMessage> = (0..4)
            .map(|i| ChatMessage::user(format!("turn {i}: {}", "x".repeat(90))))
            .collect();

        let (req, _budget) = assembler
            .assemble(SessionId::new(), Vec::new(), history, Vec::new())
            .await
            .expect("assemble");

        assert_eq!(req.messages[1].role, MessageRole::User);
        assert_eq!(req.messages[1].origin, MessageOrigin::CompactionSummary);
        assert_eq!(req.messages[1].content, "custom summary");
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
    async fn dynamic_state_mutation_preserves_static_and_workspace_rules_prefix() {
        let scope = Scope::root("test-prefix");
        let assembler = DefaultContextAssembler::new(scope, ContextConfig::default());

        let build = |dynamic: &str| {
            vec![
                ContextSection {
                    kind: ContextSectionKind::DynamicState,
                    label: "progress".into(),
                    content: dynamic.into(),
                },
                ContextSection {
                    kind: ContextSectionKind::WorkspaceRules,
                    label: "skills.catalog".into(),
                    content: "WORKSPACE_RULES_BLOCK".into(),
                },
                ContextSection {
                    kind: ContextSectionKind::StaticSystem,
                    label: "runner.system".into(),
                    content: "STATIC_SYSTEM_BLOCK".into(),
                },
            ]
        };

        let (req_a, _) = assembler
            .assemble(
                SessionId::new(),
                build("PROGRESS_V1"),
                Vec::new(),
                Vec::new(),
            )
            .await
            .expect("assemble a");
        let (req_b, _) = assembler
            .assemble(
                SessionId::new(),
                build("PROGRESS_V2"),
                Vec::new(),
                Vec::new(),
            )
            .await
            .expect("assemble b");

        let expected_prefix = "STATIC_SYSTEM_BLOCK\n\nWORKSPACE_RULES_BLOCK\n\n";
        assert!(req_a.messages[0].content.starts_with(expected_prefix));
        assert!(req_b.messages[0].content.starts_with(expected_prefix));
        assert_eq!(
            &req_a.messages[0].content.as_bytes()[..expected_prefix.len()],
            &req_b.messages[0].content.as_bytes()[..expected_prefix.len()]
        );
    }

    #[tokio::test]
    async fn masks_out_of_band_artifact_tool_outputs_without_text_marker() {
        let scope = Scope::root("test-mask-oob");
        let cfg = ContextConfig {
            max_context_tokens: 250,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 1,
            default_system_prompt: "base".into(),
            ..ContextConfig::default()
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);
        let mut history = Vec::new();
        for i in 0..4 {
            history.push(ChatMessage::tool_result_with_artifact(
                ToolCallId::new(format!("call-{i}")),
                "x".repeat(400),
                Some(PathBuf::from(format!("/tmp/artifacts/out-{i}.log"))),
            ));
        }
        let last = history[3].content.clone();
        let (req, budget) = assembler
            .assemble(SessionId::new(), Vec::new(), history, Vec::new())
            .await
            .expect("assemble");
        assert!(budget.compacted);
        assert_eq!(req.messages.len(), 5);
        assert!(req.messages[1].content.contains("old tool output omitted"));
        assert!(req.messages[1].content.contains("/tmp/artifacts/out-0.log"));
        assert_eq!(req.messages[4].content, last);
    }

    #[tokio::test]
    async fn provider_usage_triggers_compaction_using_real_budget() {
        let scope = Scope::root("test-provider-usage");
        let cfg = ContextConfig {
            max_context_tokens: 100_000,
            model_context_window: Some(1_000),
            compaction_threshold_ratio: 0.8,
            keep_recent_messages: 1,
            default_system_prompt: "base".into(),
            ..ContextConfig::default()
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);
        let history = vec![
            ChatMessage::user("step 1"),
            ChatMessage::assistant("ok 1"),
            ChatMessage::user("step 2"),
        ];
        let usage = TokenUsage {
            prompt_tokens: 900,
            completion_tokens: 50,
            cached_prompt_tokens: 0,
            reasoning_tokens: 0,
        };
        let (req, budget) = assembler
            .assemble_with_usage(
                SessionId::new(),
                Vec::new(),
                history,
                Vec::new(),
                Some(usage),
            )
            .await
            .expect("assemble");
        assert_eq!(budget.max_tokens, 1_000);
        assert_eq!(budget.count_source, TokenCountSource::ProviderUsage);
        assert!(budget.compacted);
        assert_eq!(req.messages[1].origin, MessageOrigin::CompactionSummary);
    }

    #[tokio::test]
    async fn compaction_never_splits_assistant_tool_calls_and_uses_user_summary() {
        let scope = Scope::root("test-pairs");
        let cfg = ContextConfig {
            max_context_tokens: 100,
            compaction_threshold_ratio: 0.5,
            keep_recent_messages: 2,
            default_system_prompt: "base".into(),
            ..ContextConfig::default()
        };
        let assembler = DefaultContextAssembler::new(scope, cfg);
        let mut history = Vec::new();
        for i in 0..4 {
            let id = ToolCallId::new(format!("t{i}"));
            history.push(ChatMessage {
                role: MessageRole::Assistant,
                origin: MessageOrigin::User,
                content: String::new(),
                images: Vec::new(),
                reasoning: None,
                tool_calls: vec![harness_protocol::ToolCallRequest {
                    id: id.clone(),
                    name: "fs_read".into(),
                    arguments: serde_json::json!({"path": "a"}),
                }],
                tool_call_id: None,
                artifact_path: None,
            });
            history.push(ChatMessage::tool_result(id, "x".repeat(200)));
        }
        let (req, _budget) = assembler
            .assemble(SessionId::new(), Vec::new(), history, Vec::new())
            .await
            .expect("assemble");
        assert_eq!(req.messages[0].role, MessageRole::System);
        assert_eq!(req.messages[1].role, MessageRole::User);
        assert_eq!(req.messages[1].origin, MessageOrigin::CompactionSummary);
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
