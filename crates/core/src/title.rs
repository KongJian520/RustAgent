//! Structured, model-generated session titles.
//!
//! Title generation is a small non-streaming model call that requests a JSON
//! object `{ "title": string }` through [`ResponseFormat::JsonSpec`]. It is
//! intentionally decoupled from session storage: the runtime decides when a
//! title is eligible and persists the accepted result as a durable
//! [`SessionEvent::SessionUpdated`](crate::SessionEvent::SessionUpdated).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use thiserror::Error;

use crate::model::{
    ChatModel, JsonSpec, Message, ModelError, ModelOptions, ModelRef, ModelRequest, ResponseFormat,
};

/// Name of the JSON schema requested for structured title responses.
pub const SESSION_TITLE_SCHEMA_NAME: &str = "session_title";

/// Maximum number of characters retained in a generated title.
pub const MAX_TITLE_CHARS: usize = 80;

const MAX_SOURCE_CHARS: usize = 4_000;
const MAX_OUTPUT_TOKENS: u32 = 96;
const LEGACY_TITLE_CHARS: usize = 40;

const TITLE_SYSTEM_PROMPT: &str = concat!(
    "You generate a short title for a conversation between a user and an AI assistant. ",
    "Return a JSON object with a single \"title\" field. ",
    "Write the title in the same language as the user's message. ",
    "Use 2-6 words (or at most about 20 CJK characters), without quotes, markdown, ",
    "or a trailing period. Describe the user's actual topic; do not invent details. ",
    "Do not start the title with \"Title:\"."
);

/// Errors produced by session-title generation.
#[derive(Debug, Error)]
pub enum TitleError {
    /// The underlying model call failed.
    #[error(transparent)]
    Model(#[from] ModelError),
    /// The model response contained no usable title text.
    #[error("title response did not contain a usable title")]
    UnusableResponse,
}

/// Generates a concise conversation title for the first exchange of a session.
#[async_trait]
pub trait TitleGenerator: Send + Sync {
    /// Produces a short title from the first user message and assistant reply.
    ///
    /// # Errors
    ///
    /// Returns [`TitleError`] when the model call fails or the response does
    /// not contain a usable title.
    async fn generate(
        &self,
        model: ModelRef,
        user_message: &str,
        assistant_reply: &str,
    ) -> Result<String, TitleError>;
}

/// [`TitleGenerator`] backed by a shared [`ChatModel`] using non-streaming
/// structured output.
pub struct ModelTitleGenerator {
    model: Arc<dyn ChatModel>,
}

impl ModelTitleGenerator {
    /// Creates a title generator that calls `model` for each eligible session.
    #[must_use]
    pub fn new(model: Arc<dyn ChatModel>) -> Self {
        Self { model }
    }
}

#[async_trait]
impl TitleGenerator for ModelTitleGenerator {
    async fn generate(
        &self,
        model: ModelRef,
        user_message: &str,
        assistant_reply: &str,
    ) -> Result<String, TitleError> {
        let request = build_title_request(model, user_message, assistant_reply);
        let response = self.model.complete(request).await?;
        extract_title(&response.message.text()).ok_or(TitleError::UnusableResponse)
    }
}

/// Builds the non-streaming structured-output request used for title generation.
///
/// The user request and assistant reply are truncated to keep the title call
/// small and prevent it from competing with the main conversation's context.
#[must_use]
pub fn build_title_request(
    model: ModelRef,
    user_message: &str,
    assistant_reply: &str,
) -> ModelRequest {
    let user = source_excerpt(user_message);
    let assistant = source_excerpt(assistant_reply);
    let prompt = format!("User request:\n{user}\n\nAssistant reply:\n{assistant}");
    ModelRequest {
        model,
        system: Some(TITLE_SYSTEM_PROMPT.to_owned()),
        messages: vec![Message::user(prompt)],
        tools: Vec::new(),
        options: ModelOptions {
            max_tokens: Some(MAX_OUTPUT_TOKENS),
            response_format: Some(ResponseFormat::JsonSpec(JsonSpec {
                name: SESSION_TITLE_SCHEMA_NAME.to_owned(),
                description: Some(
                    "A concise title describing the conversation's topic.".to_owned(),
                ),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "description": "Short conversation title without surrounding quotes."
                        }
                    },
                    "required": ["title"],
                    "additionalProperties": false
                }),
            })),
            ..ModelOptions::default()
        },
    }
}

/// Extracts a title from a structured JSON response, a fenced JSON block, or
/// a plain single-line fallback.
///
/// Returns `None` for empty responses and for JSON-shaped text that does not
/// contain a usable `title` field.
#[must_use]
pub fn extract_title(response: &str) -> Option<String> {
    let trimmed = response.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unfenced = strip_code_fence(trimmed).unwrap_or(trimmed);
    if let Some(title) = json_title(unfenced) {
        return Some(title);
    }
    if matches!(unfenced.trim_start().chars().next(), Some('{' | '[')) {
        return None;
    }
    let first_line = unfenced
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    normalize_title(first_line)
}

/// Returns whether `current` is absent or still equals the legacy title that
/// the web client derives from the first user message.
///
/// Any other value is treated as a user-chosen title and must be preserved.
#[must_use]
pub fn title_is_auto_generated(current: Option<&str>, user_message: &str) -> bool {
    match current {
        None | Some("") => true,
        Some(title) => derived_session_title(user_message).as_deref() == Some(title),
    }
}

/// Mirrors the web client's legacy first-line title derivation.
#[must_use]
pub fn derived_session_title(user_message: &str) -> Option<String> {
    let trimmed = user_message.trim();
    if trimmed.is_empty() {
        return None;
    }
    let first_line = trimmed.lines().next()?.trim();
    if first_line.is_empty() {
        return None;
    }
    let mut chars = first_line.chars();
    let prefix: String = chars.by_ref().take(LEGACY_TITLE_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{prefix}…"))
    } else {
        Some(prefix)
    }
}

fn source_excerpt(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "(empty)".to_owned();
    }
    truncate_chars(trimmed, MAX_SOURCE_CHARS)
}

fn strip_code_fence(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if !trimmed.starts_with("```") {
        return None;
    }
    let body_start = trimmed.find('\n').map_or(trimmed.len(), |index| index + 1);
    let body = &trimmed[body_start..];
    let end = body.rfind("```")?;
    Some(body[..end].trim())
}

fn json_title(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && let Some(title) = title_from_value(&value)
    {
        return Some(title);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let value: Value = serde_json::from_str(&trimmed[start..=end]).ok()?;
    title_from_value(&value)
}

fn title_from_value(value: &Value) -> Option<String> {
    value
        .get("title")
        .and_then(Value::as_str)
        .and_then(normalize_title)
}

fn normalize_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('\u{feff}').trim();
    let without_prefix = ["Title:", "title:", "标题：", "标题:"]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
        .unwrap_or(trimmed);
    let without_quotes = without_prefix
        .trim_matches(|character| matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'));
    let collapsed = without_quotes
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_chars(&collapsed, MAX_TITLE_CHARS))
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut truncated: String = value.chars().take(max_chars - 1).collect();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;

    use futures::stream;

    use super::{
        MAX_TITLE_CHARS, ModelTitleGenerator, SESSION_TITLE_SCHEMA_NAME, TitleError,
        TitleGenerator as _, build_title_request, derived_session_title, extract_title,
        title_is_auto_generated,
    };
    use crate::model::{
        ChatModel, ContentPart, FinishReason, Message, ModelError, ModelId, ModelRef, ModelRequest,
        ModelResponse, ModelStream, ModelStreamEvent, ProviderId, ResponseFormat, Role, TokenUsage,
    };

    struct CompleteScriptModel {
        result: Mutex<Option<Result<ModelResponse, ModelError>>>,
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait::async_trait]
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

    struct StreamScriptModel {
        result: Mutex<Option<Result<Vec<ModelStreamEvent>, ModelError>>>,
    }

    #[async_trait::async_trait]
    impl ChatModel for StreamScriptModel {
        async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
            let result = self
                .result
                .lock()
                .expect("lock")
                .take()
                .expect("scripted result")?;
            Ok(Box::pin(stream::iter(result.into_iter().map(Ok))))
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

    fn complete_model(text: &str) -> Arc<CompleteScriptModel> {
        Arc::new(CompleteScriptModel {
            result: Mutex::new(Some(Ok(text_response(text)))),
            requests: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn title_request_uses_json_schema_and_bounds_exchange_excerpts() {
        let long_user = "u".repeat(5_000);
        let request = build_title_request(model_ref(), &long_user, "assistant reply");

        assert_eq!(request.model, model_ref());
        assert_eq!(request.tools.len(), 0);
        assert_eq!(request.messages.len(), 1);
        assert!(
            request.messages[0]
                .text()
                .contains("Assistant reply:\nassistant reply")
        );
        assert!(request.messages[0].text().chars().count() < 8_200);
        assert!(request.system.is_some());
        assert_eq!(request.options.max_tokens, Some(96));
        let Some(ResponseFormat::JsonSpec(spec)) = &request.options.response_format else {
            panic!("expected structured title output");
        };
        assert_eq!(spec.name, SESSION_TITLE_SCHEMA_NAME);
        assert_eq!(spec.schema["type"], "object");
        assert_eq!(spec.schema["required"], serde_json::json!(["title"]));
        assert_eq!(
            spec.schema["additionalProperties"],
            serde_json::json!(false)
        );
        assert_eq!(spec.schema["properties"]["title"]["type"], "string");
    }

    #[test]
    fn title_extraction_accepts_json_fences_and_plain_text() {
        assert_eq!(
            extract_title(r#"{"title": "  Fix SSE reconnect bug  "}"#).as_deref(),
            Some("Fix SSE reconnect bug")
        );
        assert_eq!(
            extract_title("```json\n{\"title\": \"Fenced title\"}\n```").as_deref(),
            Some("Fenced title")
        );
        assert_eq!(
            extract_title("Title: Debug compaction\nExtra explanation").as_deref(),
            Some("Debug compaction")
        );
        assert_eq!(
            extract_title("“Quoted title”").as_deref(),
            Some("Quoted title")
        );
        assert_eq!(extract_title("   \n\t "), None);
        assert_eq!(extract_title(r#"{"other": "value"}"#), None);
        assert_eq!(extract_title(r#"{"title": "   "}"#), None);
        assert_eq!(extract_title("[not, a, title]"), None);
    }

    #[test]
    fn title_extraction_caps_length_and_infers_legacy_auto_titles() {
        let long = "x".repeat(MAX_TITLE_CHARS + 10);
        let title = extract_title(&long).expect("title");
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        assert!(title.ends_with('…'));

        let derived = derived_session_title("First line\nsecond line").expect("derived");
        assert_eq!(derived, "First line");
        assert!(title_is_auto_generated(None, "First line"));
        assert!(title_is_auto_generated(Some(""), "First line"));
        assert!(title_is_auto_generated(
            Some("First line"),
            "First line\nsecond"
        ));
        assert!(!title_is_auto_generated(Some("Manual title"), "First line"));

        let long_first_line = format!("{} tail", "a".repeat(45));
        let derived = derived_session_title(&long_first_line).expect("derived");
        assert_eq!(derived.chars().count(), 41);
        assert!(derived.ends_with('…'));
        assert!(title_is_auto_generated(Some(&derived), &long_first_line));
    }

    #[tokio::test]
    async fn model_title_generator_uses_complete_and_returns_stripped_title() {
        let model = complete_model(r#"{"title": "  Structured title  "}"#);
        let generator = ModelTitleGenerator::new(model.clone());

        let title = generator
            .generate(model_ref(), "Hello there", "Hi!")
            .await
            .expect("title");
        assert_eq!(title, "Structured title");

        let requests = model.requests.lock().expect("lock");
        let request = requests.first().expect("captured request");
        assert_eq!(request.model, model_ref());
        let Some(ResponseFormat::JsonSpec(spec)) = &request.options.response_format else {
            panic!("expected structured title output");
        };
        assert_eq!(spec.name, SESSION_TITLE_SCHEMA_NAME);
        assert!(request.messages[0].text().contains("Hello there"));
        assert!(request.messages[0].text().contains("Hi!"));
    }

    #[tokio::test]
    async fn model_title_generator_uses_default_complete_for_stream_only_models() {
        let model = Arc::new(StreamScriptModel {
            result: Mutex::new(Some(Ok(vec![
                ModelStreamEvent::TextDelta("{\"title\":".to_owned()),
                ModelStreamEvent::End(text_response(r#"{"title": "Streamed title"}"#)),
            ]))),
        });
        let generator = ModelTitleGenerator::new(model);

        let title = generator
            .generate(model_ref(), "Hello there", "Hi!")
            .await
            .expect("title");
        assert_eq!(title, "Streamed title");
    }

    #[tokio::test]
    async fn model_title_generator_reports_unusable_and_model_errors() {
        let unusable = ModelTitleGenerator::new(complete_model("   "));
        let error = unusable
            .generate(model_ref(), "Hello", "Hi")
            .await
            .expect_err("empty response must fail");
        assert!(matches!(error, TitleError::UnusableResponse));

        let failing = Arc::new(CompleteScriptModel {
            result: Mutex::new(Some(Err(ModelError::Upstream))),
            requests: Mutex::new(Vec::new()),
        });
        let error = ModelTitleGenerator::new(failing)
            .generate(model_ref(), "Hello", "Hi")
            .await
            .expect_err("model error must propagate");
        assert!(matches!(error, TitleError::Model(ModelError::Upstream)));
    }
}
