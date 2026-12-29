//! [`ConversationCompactor`] backed by a shared [`ChatModel`].

use std::sync::Arc;

use async_trait::async_trait;

use super::{ConversationCompactor, build_compaction_request};
use crate::{AgentError, ChatModel, Message, ModelRef};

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
        let response = self.model.complete(request).await?;
        let text = response.message.text();
        extract_compaction_summary(&text).ok_or_else(|| {
            AgentError::InvalidStream(
                "compaction model response contained no summary text".to_owned(),
            )
        })
    }
}

/// Extracts the summary from compaction model output.
///
/// Structured output (`{"summary": "..."}`) is preferred. Models or providers
/// that ignore the requested JSON schema may answer with plain text; that text
/// is accepted trimmed so compaction still works without structured-output
/// support. A JSON object without a usable non-empty `summary` string yields
/// `None` instead of leaking the raw JSON wrapper into the summary.
fn extract_compaction_summary(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Models occasionally wrap JSON in a Markdown fence despite instructions.
    let candidate = strip_code_fence(trimmed).unwrap_or(trimmed).trim();
    if candidate.is_empty() {
        return None;
    }
    if let Ok(serde_json::Value::Object(object)) =
        serde_json::from_str::<serde_json::Value>(candidate)
    {
        return object
            .get("summary")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
            .map(str::to_owned);
    }
    Some(candidate.to_owned())
}

/// Strips one surrounding Markdown code fence, if present.
fn strip_code_fence(text: &str) -> Option<&str> {
    let body = text.strip_prefix("```")?;
    let (_, body) = body.split_once('\n')?;
    Some(body.trim_end().strip_suffix("```")?.trim())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use futures::stream;
    use serde_json::json;

    use crate::compaction::{COMPACTION_SUMMARY_SCHEMA_NAME, COMPACTION_SYSTEM_PROMPT};
    use crate::{
        ContentPart, FinishReason, ModelError, ModelId, ModelRequest, ModelResponse, ModelStream,
        ModelStreamEvent, ProviderId, ResponseFormat, Role, TokenUsage,
    };

    use super::*;

    struct StreamScriptModel {
        result: Mutex<Option<Result<Vec<ModelStreamEvent>, ModelError>>>,
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait]
    impl ChatModel for StreamScriptModel {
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

    /// Implements only the native `complete` path; `stream` fails so tests prove
    /// compaction does not depend on streaming.
    struct CompleteScriptModel {
        result: Mutex<Option<Result<ModelResponse, ModelError>>>,
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait]
    impl ChatModel for CompleteScriptModel {
        async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
            Err(ModelError::UnsupportedCapability)
        }

        async fn complete(&self, request: ModelRequest) -> Result<ModelResponse, ModelError> {
            self.requests.lock().expect("lock").push(request);
            self.result
                .lock()
                .expect("lock")
                .take()
                .expect("scripted result")
        }
    }

    fn model_ref() -> ModelRef {
        ModelRef::new(
            ProviderId::new("openai").expect("provider"),
            ModelId::new("gpt-test").expect("model"),
        )
    }

    fn text_response(text: &str) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                parts: vec![ContentPart::Text(text.to_owned())],
                provider_meta: None,
                usage: None,
                turn_id: None,
            },
            usage: Some(TokenUsage::default()),
            finish_reason: Some(FinishReason::Completed),
        }
    }

    fn end_event(text: &str) -> ModelStreamEvent {
        ModelStreamEvent::End(text_response(text))
    }

    fn complete_model(text: &str) -> Arc<CompleteScriptModel> {
        Arc::new(CompleteScriptModel {
            result: Mutex::new(Some(Ok(text_response(text)))),
            requests: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn extraction_prefers_structured_summary_and_handles_fences_and_plain_text() {
        assert_eq!(
            extract_compaction_summary(r#"{"summary": "  merged summary \n"}"#).as_deref(),
            Some("merged summary")
        );
        assert_eq!(
            extract_compaction_summary("```json\n{\"summary\": \"fenced summary\"}\n```\n")
                .as_deref(),
            Some("fenced summary")
        );
        assert_eq!(
            extract_compaction_summary("  plain summary \n").as_deref(),
            Some("plain summary")
        );
        assert_eq!(extract_compaction_summary("   "), None);
        assert_eq!(extract_compaction_summary(""), None);
        assert_eq!(extract_compaction_summary(r#"{"summary": "   "}"#), None);
        assert_eq!(extract_compaction_summary(r#"{"other": "value"}"#), None);
    }

    #[tokio::test]
    async fn model_compactor_reads_structured_summary_via_native_complete() {
        let model = complete_model(r#"{"summary": "  merged summary \n"}"#);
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

        let Some(ResponseFormat::JsonSpec(spec)) = &request.options.response_format else {
            panic!("expected a JSON schema response format");
        };
        assert_eq!(spec.name, COMPACTION_SUMMARY_SCHEMA_NAME);
        assert!(spec.description.is_some());
        assert_eq!(spec.schema["type"], json!("object"));
        assert_eq!(spec.schema["required"], json!(["summary"]));
        assert_eq!(
            spec.schema["properties"]["summary"]["type"],
            json!("string")
        );
        assert_eq!(spec.schema["additionalProperties"], json!(false));
    }

    #[tokio::test]
    async fn model_compactor_accepts_fenced_json_and_plain_text_from_complete() {
        for (response_text, expected) in [
            (
                "```json\n{\"summary\": \"fenced summary\"}\n```\n",
                "fenced summary",
            ),
            ("  plain summary \n", "plain summary"),
        ] {
            let model = complete_model(response_text);
            let compactor = ModelCompactor::new(model);
            let summary = compactor
                .compact(model_ref(), None, &[Message::user("hello")], None)
                .await
                .expect("summary");
            assert_eq!(summary, expected);
        }
    }

    #[tokio::test]
    async fn model_compactor_uses_default_complete_for_stream_only_models() {
        // Scripted only with `stream`: `ChatModel::complete` drains the stream
        // and compaction falls back to the trimmed plain-text response.
        let model = Arc::new(StreamScriptModel {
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
        assert!(matches!(
            &request.options.response_format,
            Some(ResponseFormat::JsonSpec(spec)) if spec.name == COMPACTION_SUMMARY_SCHEMA_NAME
        ));
        assert_eq!(request.messages.len(), 2);
        assert!(request.messages[0].text().contains("previous summary"));
        assert!(request.messages[1].text().contains("hello"));
    }

    #[tokio::test]
    async fn model_compactor_errors_on_missing_end_or_unusable_summary() {
        for events in [
            Vec::new(),
            vec![ModelStreamEvent::TextDelta("draft".to_owned())],
        ] {
            let model = Arc::new(StreamScriptModel {
                result: Mutex::new(Some(Ok(events))),
                requests: Mutex::new(Vec::new()),
            });
            let compactor = ModelCompactor::new(model);
            let result = compactor
                .compact(model_ref(), None, &[Message::user("hello")], None)
                .await;
            assert!(
                matches!(result, Err(AgentError::Model(ModelError::Internal))),
                "expected missing End to map to Internal, got {result:?}"
            );
        }

        for text in ["   ", "", r#"{"summary": "  "}"#, r#"{"other": "x"}"#] {
            let model = complete_model(text);
            let compactor = ModelCompactor::new(model);
            let result = compactor
                .compact(model_ref(), None, &[Message::user("hello")], None)
                .await;
            assert!(
                matches!(result, Err(AgentError::InvalidStream(_))),
                "expected invalid stream error for {text:?}, got {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn model_compactor_propagates_complete_errors() {
        let model = Arc::new(CompleteScriptModel {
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
