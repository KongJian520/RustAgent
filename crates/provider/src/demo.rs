//! Zero-API-key streaming demo provider for offline testing and interactive evaluation.

use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SlotName};
use harness_protocol::{
    ChatRequest, FinishReason, MessageRole, ModelDelta, ModelEventStream, ModelProvider,
    ProtocolError, TokenUsage, capability,
};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

/// Canonical plugin identifier for the zero-key streaming demo provider.
pub const DEMO_PLUGIN_ID: &str = "provider.demo";

const fn default_chunk_delay_ms() -> u64 {
    20
}

/// Configuration table deserialized for `provider.demo`.
#[derive(Debug, Clone, Deserialize)]
pub struct DemoModelConfig {
    /// Optional capability slot name.
    #[serde(default)]
    pub slot: Option<String>,
    /// Delay between streamed tokens in milliseconds.
    #[serde(default = "default_chunk_delay_ms")]
    pub chunk_delay_ms: u64,
}

impl Default for DemoModelConfig {
    fn default() -> Self {
        Self {
            slot: None,
            chunk_delay_ms: default_chunk_delay_ms(),
        }
    }
}

/// Deterministic streaming [`ModelProvider`] emitting realistic reasoning + answer tokens.
#[derive(Debug, Clone)]
pub struct DemoModelProvider {
    chunk_delay: Duration,
}

impl DemoModelProvider {
    /// Creates a demo provider streaming chunks separated by `chunk_delay`.
    #[must_use]
    pub const fn new(chunk_delay: Duration) -> Self {
        Self { chunk_delay }
    }
}

impl ModelProvider for DemoModelProvider {
    fn id(&self) -> &'static str {
        DEMO_PLUGIN_ID
    }

    fn default_model(&self) -> &'static str {
        "harness-demo-reasoner"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>> {
        let delay = self.chunk_delay;
        Box::pin(async move {
            let last_user = request
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .map_or("(empty)", |m| m.content.as_str())
                .to_owned();
            let user_turns = request
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count();

            let reasoning_chunks = [
                format!("分析第 {user_turns} 轮输入：「{last_user}」\n"),
                "检查当前微内核上下文装配与会话历史连贯性……\n".to_owned(),
                "准备生成流式回复（可通过 Web 控制台 Kernel Inspector 随时热切换为 provider.openai）。".to_owned(),
            ];

            let reply = format!(
                "收到你的消息（第 {user_turns} 轮对话）：「{last_user}」。\n\n\
                 当前正在通过 `provider.demo` 插件进行端到端流式对话验证：\n\
                 - 事件已写入 JSONL Session Tree 并同步索引到 SQLite\n\
                 - 你可以继续追问测试多轮上下文记忆\n\
                 - 或在右侧 **Kernel Inspector** 中把 `provider.demo` 热切换为 `provider.openai` 接入 DeepSeek / OpenAI 真实模型"
            );

            let (tx, rx) = mpsc::channel::<Result<ModelDelta, ProtocolError>>(32);
            tokio::spawn(async move {
                for chunk in reasoning_chunks {
                    if !delay.is_zero() {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => {
                                let _ = tx.send(Ok(ModelDelta::Finish { reason: FinishReason::Cancelled })).await;
                                return;
                            }
                            () = tokio::time::sleep(delay) => {}
                        }
                    }
                    if tx
                        .send(Ok(ModelDelta::ReasoningText { text: chunk }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }

                // Stream reply in small UTF-8 safe slices for smooth live SSE feedback.
                let chars: Vec<char> = reply.chars().collect();
                for slice in chars.chunks(6) {
                    if !delay.is_zero() {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => {
                                let _ = tx.send(Ok(ModelDelta::Finish { reason: FinishReason::Cancelled })).await;
                                return;
                            }
                            () = tokio::time::sleep(delay) => {}
                        }
                    }
                    let text: String = slice.iter().collect();
                    if tx.send(Ok(ModelDelta::ContentText { text })).await.is_err() {
                        return;
                    }
                }

                let prompt_tokens = u64::try_from(last_user.len() / 2 + 32).unwrap_or(64);
                let completion_tokens = u64::try_from(chars.len() / 2 + 24).unwrap_or(64);
                let _ = tx
                    .send(Ok(ModelDelta::Usage(TokenUsage {
                        prompt_tokens,
                        cached_prompt_tokens: prompt_tokens / 2,
                        completion_tokens,
                        reasoning_tokens: 24,
                    })))
                    .await;
                let _ = tx
                    .send(Ok(ModelDelta::Finish {
                        reason: FinishReason::Stop,
                    }))
                    .await;
            });

            let stream: ModelEventStream = Box::pin(ReceiverStream::new(rx));
            Ok(stream)
        })
    }
}

/// Kernel plugin mounting [`DemoModelProvider`] under [`capability::MODEL_PROVIDER`].
#[derive(Debug, Default)]
pub struct DemoModelPlugin;

impl DemoModelPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(DEMO_PLUGIN_ID)
    }

    fn parse_optional_slot(raw: Option<&str>) -> Result<Option<SlotName>, KernelError> {
        match raw {
            None | Some("" | "default") => Ok(None),
            Some(custom) => Ok(Some(SlotName::try_new(custom)?)),
        }
    }
}

impl Plugin for DemoModelPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let cfg: DemoModelConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        let slot = Self::parse_optional_slot(cfg.slot.as_deref())?;
        let cap = match slot {
            Some(name) => capability::named(capability::MODEL_PROVIDER, name),
            None => capability::key(capability::MODEL_PROVIDER),
        };
        Ok(PluginManifest::new(id).provides(cap))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: DemoModelConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id,
                        source,
                    })?;
            let slot = Self::parse_optional_slot(cfg.slot.as_deref())?;
            tracing::info!(chunk_delay_ms = cfg.chunk_delay_ms, slot = ?slot, "mounted provider.demo");
            let provider = Arc::new(DemoModelProvider::new(Duration::from_millis(
                cfg.chunk_delay_ms,
            )));
            match slot {
                Some(name) => scope.provide_named::<dyn ModelProvider>(name, provider)?,
                None => scope.provide::<dyn ModelProvider>(provider)?,
            }
            Ok(())
        })
    }
}
