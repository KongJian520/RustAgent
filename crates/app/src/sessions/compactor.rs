//! Model-backed conversation summarization used by automatic and manual compaction.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt as _;
use harness_core::compaction::build_compaction_request;
use harness_core::{AgentError, ChatModel, Message, ModelRef, ModelStreamEvent};

/// Summarizes conversation messages into a standalone summary for compaction.
#[async_trait]
pub trait ConversationCompactor: Send + Sync {
    /// Produces a summary of `messages`, merging `previous_summary` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError`] when the summarization model call fails or yields
    /// no usable summary text.
    async fn compact(
        &self,
        model: ModelRef,
        previous_summary: Option<&str>,
        messages: &[Message],
        max_output_tokens: Option<u32>,
    ) -> Result<String, AgentError>;
}

/// [`ConversationCompactor`] backed by a shared [`ChatModel`].
pub struct ModelCompactor {
    model: Arc<dyn ChatModel>,
}

impl ModelCompactor {
    /// Creates a compactor that calls `model` for summarization.
    #[must_use]
    pub fn new(model: Arc<dyn ChatModel>) -> Self {
        Self { model }
    }
}

#[async_trait]
impl ConversationCompactor for ModelCompactor {
    async fn compact(
        &self,
        model: ModelRef,
        previous_summary: Option<&str>,
        messages: &[Message],
        max_output_tokens: Option<u32>,
    ) -> Result<String, AgentError> {
        let request =
            build_compaction_request(model, previous_summary, messages, max_output_tokens);
        let mut stream = self.model.stream(request).await?;
        let mut summary: Option<String> = None;
        while let Some(event) = stream.next().await {
            if let ModelStreamEvent::End(response) = event? {
                let text = response.message.text();
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    summary = Some(trimmed.to_owned());
                }
            }
        }
        summary.ok_or_else(|| {
            AgentError::InvalidStream(
                "compaction model stream ended without summary text".to_owned(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures::stream;
    use harness_core::compaction::COMPACTION_SYSTEM_PROMPT;
    use harness_core::{
        ContentPart, FinishReason, ModelError, ModelId, ModelRequest, ModelResponse, ModelStream,
        ModelStreamEvent, ProviderId, Role, TokenUsage,
    };

    use super::*;

    struct ScriptedModel {
        result: Mutex<Option<Result<Vec<ModelStreamEvent>, ModelError>>>,
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait]
    impl ChatModel for ScriptedModel {
        async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
            self.requests.lock().expect("lock").push(request);
            let result = self
                .result
                .lock()
                .expect("lock")
                .take()
                .expect("scripted result");
            let events = result?;
            Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
        }
    }

    fn model_ref() -> ModelRef {
        ModelRef::new(
            ProviderId::new("openai").expect("provider"),
            ModelId::new("gpt-test").expect("model"),
        )
    }

    fn end_event(text: &str) -> ModelStreamEvent {
        ModelStreamEvent::End(ModelResponse {
            message: Message {
                role: Role::Assistant,
                parts: vec![ContentPart::Text(text.to_owned())],
                provider_meta: None,
                usage: None,
            },
            usage: Some(TokenUsage::default()),
            finish_reason: Some(FinishReason::Completed),
        })
    }

    #[tokio::test]
    async fn model_compactor_builds_request_and_returns_trimmed_summary() {
        let model = Arc::new(ScriptedModel {
            result: Mutex::new(Some(Ok(vec![
                ModelStreamEvent::TextDelta("draft".to_owned()),
                end_event("  merged summary \n"),
            ]))),
            requests: Mutex::new(Vec::new()),
        });
        let compactor = ModelCompactor::new(model.clone());

        let summary = compactor
            .compact(
                model_ref(),
                Some("previous summary"),
                &[Message::user("hello")],
                Some(128),
            )
            .await
            .expect("summary");
        assert_eq!(summary, "merged summary");

        let requests = model.requests.lock().expect("lock");
        let request = requests.first().expect("captured request");
        assert_eq!(request.system.as_deref(), Some(COMPACTION_SYSTEM_PROMPT));
        assert_eq!(request.options.max_tokens, Some(128));
        assert_eq!(request.messages.len(), 2);
        assert!(request.messages[0].text().contains("previous summary"));
        assert!(request.messages[1].text().contains("hello"));
    }

    #[tokio::test]
    async fn model_compactor_errors_on_missing_end_or_empty_text() {
        for events in [Vec::new(), vec![end_event("   ")], vec![end_event("")]] {
            let model = Arc::new(ScriptedModel {
                result: Mutex::new(Some(Ok(events))),
                requests: Mutex::new(Vec::new()),
            });
            let compactor = ModelCompactor::new(model);
            let result = compactor
                .compact(model_ref(), None, &[Message::user("hello")], None)
                .await;
            assert!(
                matches!(result, Err(AgentError::InvalidStream(_))),
                "expected invalid stream error, got {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn model_compactor_propagates_model_stream_errors() {
        let model = Arc::new(ScriptedModel {
            result: Mutex::new(Some(Err(ModelError::Upstream))),
            requests: Mutex::new(Vec::new()),
        });
        let compactor = ModelCompactor::new(model);
        let result = compactor
            .compact(model_ref(), None, &[Message::user("hello")], None)
            .await;
        assert!(matches!(
            result,
            Err(AgentError::Model(ModelError::Upstream))
        ));
    }
}
