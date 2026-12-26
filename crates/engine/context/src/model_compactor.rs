//! Optional model-backed `OnCompactionHook` summarizer plugin.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use harness_kernel::{
    define_settings, BoxFuture, InterceptOutcome, InterceptResult, Interceptor, KernelError,
    Plugin, PluginId, PluginManifest, Priority, Scope, SettingsScope, SettingsSection,
    SettingsSectionSchema,
};
use harness_protocol::{
    capability, ChatMessage, ChatRequest, CompactionOutcome, CompactionRequest, MessageRole,
    ModelDelta, ModelProvider, OnCompactionHook, ProtocolError,
};

/// Canonical plugin identifier for the model-backed compaction summarizer.
pub const MODEL_COMPACTOR_PLUGIN_ID: &str = "context.model_compactor";

const fn default_max_input_chars() -> usize {
    60_000
}

const fn default_max_output_tokens() -> u32 {
    1_200
}

const fn default_timeout_ms() -> u64 {
    30_000
}

define_settings! {
    /// Configuration for the model-backed compaction summarizer (`context.model_compactor`).
    pub struct ModelCompactorConfig {
        plugin = MODEL_COMPACTOR_PLUGIN_ID,
        scope = SettingsScope::Workspace,
        deny_unknown_fields,
        fields {
            /// Maximum transcript characters sent to the summarization model.
            pub max_input_chars: usize = default_max_input_chars(),
            /// Maximum output tokens requested for the compaction summary.
            pub max_output_tokens: u32 = default_max_output_tokens(),
            /// Timeout in milliseconds for the compaction model request.
            pub timeout_ms: u64 = default_timeout_ms(),
        }
    }
}

/// Kernel plugin registering a global [`OnCompactionHook`] backed by the active model provider.
#[derive(Debug, Default)]
pub struct ModelCompactorPlugin;

impl ModelCompactorPlugin {
    /// Returns the canonical [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(MODEL_COMPACTOR_PLUGIN_ID)
    }
}

struct ModelCompactorInterceptor {
    provider: Arc<dyn ModelProvider>,
    config: ModelCompactorConfig,
    cancel: tokio_util::sync::CancellationToken,
}

fn parse_config(config: &toml::Table) -> Result<ModelCompactorConfig, KernelError> {
    toml::Value::Table(config.clone())
        .try_into()
        .map_err(|source| KernelError::InvalidPluginConfig {
            plugin_id: ModelCompactorPlugin::plugin_id(),
            source,
        })
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut clipped: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        clipped.push_str("…[truncated]");
    }
    clipped
}

fn transcript(messages: &[ChatMessage], max_input_chars: usize) -> String {
    let budget_per_message = (max_input_chars / messages.len().max(1)).clamp(256, 4_000);
    let mut out = String::new();
    for message in messages {
        let role = match message.role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
            _ => "other",
        };
        out.push_str("\n[");
        out.push_str(role);
        out.push_str("]\n");
        if !message.content.trim().is_empty() {
            out.push_str(&clip(&message.content, budget_per_message));
            out.push('\n');
        }
        for call in &message.tool_calls {
            out.push_str("TOOL_CALL ");
            out.push_str(&call.name);
            out.push(' ');
            out.push_str(&clip(&call.arguments.to_string(), budget_per_message / 2));
            out.push('\n');
        }
    }
    out
}

impl Interceptor<OnCompactionHook> for ModelCompactorInterceptor {
    fn intercept(
        &self,
        request: CompactionRequest,
    ) -> BoxFuture<'_, InterceptResult<OnCompactionHook>> {
        Box::pin(async move {
            let prompt = ChatRequest {
                model: None,
                messages: vec![
                    ChatMessage::system(
                        "Compress the earlier conversation into a concise state summary for a \
                         continuing agent. Preserve the objective and acceptance criteria, verified \
                         facts with evidence references, decisions, files/artifacts, completed and \
                         remaining work, failed attempts and why, open questions, and concrete next \
                         steps. Do not invent facts or narrate the summarization process. Use short \
                         labeled sections and return plain text.",
                    ),
                    ChatMessage::user(transcript(&request.messages, self.config.max_input_chars)),
                ],
                tools: Vec::new(),
                tool_choice: None,
                max_tokens: Some(self.config.max_output_tokens),
                temperature: Some(0.1),
            };
            let timeout = Duration::from_millis(self.config.timeout_ms.max(1_000));
            let call_cancel = self.cancel.child_token();
            let provider = Arc::clone(&self.provider);
            let run_cancel = call_cancel.clone();
            let timed = tokio::time::timeout(timeout, async move {
                let mut stream = provider.stream_chat(prompt, run_cancel).await?;
                let mut summary = String::new();
                while let Some(item) = stream.next().await {
                    match item? {
                        ModelDelta::ContentText { text } => summary.push_str(&text),
                        ModelDelta::Finish { .. } => break,
                        _ => {}
                    }
                }
                Ok::<String, ProtocolError>(summary)
            })
            .await;
            let summary = match timed {
                Ok(Ok(summary)) => summary,
                Ok(Err(ProtocolError::Cancelled)) => return Err(ProtocolError::Cancelled),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "model compaction failed; using fallback");
                    return Ok(InterceptOutcome::Continue(request));
                }
                Err(_) => {
                    call_cancel.cancel();
                    tracing::warn!(
                        timeout_ms = self.config.timeout_ms,
                        "model compaction timed out; using fallback"
                    );
                    return Ok(InterceptOutcome::Continue(request));
                }
            };
            let summary = summary.trim();
            if summary.is_empty() {
                tracing::warn!("model compaction returned an empty summary; using fallback");
                return Ok(InterceptOutcome::Continue(request));
            }
            Ok(InterceptOutcome::ShortCircuit(CompactionOutcome {
                summary_message: ChatMessage::user(summary),
                folded_count: request.messages.len(),
                checkpoint_event_id: None,
            }))
        })
    }
}

impl Plugin for ModelCompactorPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let _ = parse_config(config)?;
        Ok(PluginManifest::new(Self::plugin_id())
            .requires(capability::key(capability::MODEL_PROVIDER)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let config = parse_config(config)?;
            let provider = scope.resolve::<dyn ModelProvider>().ok_or_else(|| {
                KernelError::mount_failed(
                    Self::plugin_id(),
                    std::io::Error::other("model provider capability is required"),
                )
            })?;
            let interceptor = Arc::new(ModelCompactorInterceptor {
                provider,
                config,
                cancel: scope.cancel_token(),
            });
            scope
                .intercept_global::<OnCompactionHook>(Priority::NORMAL, interceptor)
                .map(|_| ())
                .map_err(|err| KernelError::mount_failed(Self::plugin_id(), err))
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(ModelCompactorConfig::schema())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harness_protocol::{ContextBudget, FinishReason, ModelEventStream, SessionId};

    struct MockModelProvider {
        summary: String,
    }

    impl ModelProvider for MockModelProvider {
        fn id(&self) -> &'static str {
            "mock"
        }

        fn default_model(&self) -> &'static str {
            "mock-model"
        }

        fn stream_chat(
            &self,
            _request: ChatRequest,
            _cancel: tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>> {
            let text = self.summary.clone();
            Box::pin(async move {
                let stream = futures_util::stream::iter([
                    Ok(ModelDelta::ContentText { text }),
                    Ok(ModelDelta::Finish {
                        reason: FinishReason::Stop,
                    }),
                ]);
                Ok(Box::pin(stream) as ModelEventStream)
            })
        }
    }

    #[tokio::test]
    async fn model_compactor_short_circuits_compaction_with_state_summary() {
        let provider = MockModelProvider {
            summary: "Objective\n- keep the requested change".to_owned(),
        };
        let interceptor = ModelCompactorInterceptor {
            provider: Arc::new(provider),
            config: ModelCompactorConfig::default(),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        let request = CompactionRequest {
            session_id: SessionId::new(),
            messages: vec![ChatMessage::user("older conversation content")],
            budget: ContextBudget::default(),
        };
        let outcome = Interceptor::<OnCompactionHook>::intercept(&interceptor, request)
            .await
            .expect("interceptor");
        match outcome {
            InterceptOutcome::ShortCircuit(outcome) => {
                assert_eq!(outcome.folded_count, 1);
                assert!(outcome.summary_message.content.contains("requested change"));
            }
            InterceptOutcome::Continue(_) => panic!("expected model summary short-circuit"),
        }
    }
}
