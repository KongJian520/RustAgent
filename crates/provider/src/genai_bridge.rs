//! Anti-corruption bridge between `harness_core` model types and `genai`.

use genai::adapter::AdapterKind;
use genai::chat::{
    ChatMessage as SdkChatMessage, ChatOptions, ChatRequest, ChatStreamEvent,
    ContentPart as SdkContentPart, MessageContent as SdkMessageContent,
    StopReason as SdkStopReason, StreamEnd as SdkStreamEnd, Tool as SdkTool,
    ToolCall as SdkToolCall, ToolResponse as SdkToolResponse, Usage as SdkUsage,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{ModelIden, ServiceTarget};
use harness_core::{
    ContentPart, ExposeSecret, FinishReason, Message, ModelError, ModelId, ModelOptions,
    ModelRequest, ModelResponse, ModelStreamEvent, ProviderId, ProviderMeta, Role, TokenUsage,
    ToolCall, ToolSpec,
};

use crate::provider::ProviderProtocol;
use crate::resolved_model::ResolvedModel;

/// Anti-corruption bridge namespace converting between `harness_core` and `genai`.
pub(crate) struct GenaiBridge;

impl GenaiBridge {
    /// Maps a configured provider protocol to the corresponding `genai` adapter kind.
    ///
    /// Only `OpenAI` Responses is currently enabled; other protocols are rejected
    /// explicitly instead of being silently routed to a different wire format.
    pub(crate) fn protocol_to_adapter_kind(
        protocol: ProviderProtocol,
    ) -> Result<AdapterKind, ModelError> {
        match protocol {
            ProviderProtocol::OpenAiResponses => Ok(AdapterKind::OpenAIResp),
            other => Err(ModelError::UnsupportedProtocol {
                protocol: other.as_str().to_owned(),
            }),
        }
    }

    /// Normalizes a provider base URL to always end with `/` so `genai` adapters
    /// join relative paths (e.g. `responses`, `models`) without dropping a slash.
    pub(crate) fn normalize_endpoint(base_url: &str) -> String {
        if base_url.ends_with('/') {
            base_url.to_owned()
        } else {
            format!("{base_url}/")
        }
    }

    /// Builds a `genai` [`ServiceTarget`] from a resolved model snapshot.
    pub(crate) fn build_service_target(
        resolved: &ResolvedModel,
    ) -> Result<ServiceTarget, ModelError> {
        let adapter_kind = Self::protocol_to_adapter_kind(resolved.protocol)?;
        Ok(ServiceTarget {
            endpoint: Endpoint::from_owned(Self::normalize_endpoint(&resolved.endpoint)),
            auth: AuthData::from_single(resolved.api_key.expose_secret().to_owned()),
            model: ModelIden::new(adapter_kind, resolved.model_id.as_str()),
        })
    }

    /// Converts a domain [`ModelRequest`] into a `genai` [`ChatRequest`].
    pub(crate) fn build_chat_request(
        resolved: &ResolvedModel,
        request: &ModelRequest,
    ) -> Result<ChatRequest, ModelError> {
        let mut messages = Vec::new();
        for message in &request.messages {
            messages.extend(Self::message_to_sdk(resolved, message)?);
        }
        let mut chat_request = ChatRequest::new(messages);
        if let Some(system) = &request.system {
            chat_request = chat_request.with_system(system.clone());
        }
        if !request.tools.is_empty() {
            chat_request =
                chat_request.with_tools(request.tools.iter().map(Self::tool_spec_to_sdk));
        }
        Ok(chat_request)
    }

    /// Converts domain [`ModelOptions`] into `genai` [`ChatOptions`].
    pub(crate) fn build_options(options: &ModelOptions) -> ChatOptions {
        let mut chat_options = ChatOptions::default().with_stream_accumulation(true);
        if let Some(max_tokens) = options.max_tokens {
            chat_options = chat_options.with_max_tokens(max_tokens);
        }
        if let Some(temperature) = options.temperature {
            chat_options = chat_options.with_temperature(temperature);
        }
        if let Some(top_p) = options.top_p {
            chat_options = chat_options.with_top_p(top_p);
        }
        if let Some(stop_sequences) = &options.stop_sequences {
            chat_options = chat_options.with_stop_sequences(stop_sequences.clone());
        }
        chat_options
    }

    /// Converts one `genai` streaming event into a domain [`ModelStreamEvent`].
    pub(crate) fn convert_stream_event(
        event: ChatStreamEvent,
        provider_id: &ProviderId,
        model_id: &ModelId,
        accumulator: Option<StreamPartAccumulator>,
    ) -> Result<ModelStreamEvent, ModelError> {
        match event {
            ChatStreamEvent::Start => Ok(ModelStreamEvent::Start),
            ChatStreamEvent::Chunk(chunk) => Ok(ModelStreamEvent::TextDelta(chunk.content)),
            ChatStreamEvent::ReasoningChunk(chunk) => {
                Ok(ModelStreamEvent::ReasoningDelta(chunk.content))
            }
            ChatStreamEvent::ThoughtSignatureChunk(chunk) => {
                Ok(ModelStreamEvent::ProviderStateDelta(chunk.content))
            }
            ChatStreamEvent::ToolCallChunk(chunk) => Ok(ModelStreamEvent::ToolCallDelta(
                Self::tool_call_from_sdk(&chunk.tool_call),
            )),
            ChatStreamEvent::Heartbeat => Ok(ModelStreamEvent::Heartbeat),
            ChatStreamEvent::End(end) => {
                Self::convert_stream_end(end, provider_id, model_id, accumulator)
                    .map(ModelStreamEvent::End)
            }
        }
    }

    /// Maps a `genai::Error` to a domain [`ModelError`].
    pub(crate) fn convert_error(error: &genai::Error) -> ModelError {
        if let Some(status) = error.status() {
            return match status.as_u16() {
                401 | 403 => ModelError::AuthenticationFailed,
                408 => ModelError::Timeout,
                429 => ModelError::RateLimited,
                _ => ModelError::Upstream,
            };
        }
        match error {
            genai::Error::RequiresApiKey { .. }
            | genai::Error::NoAuthResolver { .. }
            | genai::Error::NoAuthData { .. } => ModelError::CredentialUnavailable,
            genai::Error::Resolver { .. } | genai::Error::ModelMapperFailed { .. } => {
                ModelError::InvalidConfiguration
            }
            genai::Error::MessageRoleNotSupported { .. }
            | genai::Error::MessageContentTypeNotSupported { .. }
            | genai::Error::AdapterNotSupported { .. } => ModelError::UnsupportedCapability,
            genai::Error::ClientBuildFail { .. } | genai::Error::Internal(_) => {
                ModelError::Internal
            }
            genai::Error::WebModelCall { webc_error, .. }
            | genai::Error::WebAdapterCall { webc_error, .. } => Self::map_webc_error(webc_error),
            genai::Error::WebStream { error, .. } => {
                if let Some(nested) = error.downcast_ref::<genai::Error>() {
                    Self::convert_error(nested)
                } else if let Some(webc_error) = error.downcast_ref::<genai::webc::Error>() {
                    Self::map_webc_error(webc_error)
                } else {
                    ModelError::Transport
                }
            }
            _ => ModelError::Upstream,
        }
    }

    fn convert_stream_end(
        end: SdkStreamEnd,
        provider_id: &ProviderId,
        model_id: &ModelId,
        accumulator: Option<StreamPartAccumulator>,
    ) -> Result<ModelResponse, ModelError> {
        let usage = end.captured_usage.as_ref().and_then(Self::usage_from_sdk);
        let mut finish_reason = end
            .captured_stop_reason
            .as_ref()
            .map(Self::finish_reason_from_sdk);
        let captured_content = end.captured_content.unwrap_or_default();
        let captured_reasoning = end.captured_reasoning_content;

        let mut end_parts = Vec::new();
        if !captured_content.contains_reasoning_content()
            && let Some(reasoning) = &captured_reasoning
        {
            end_parts.push(ContentPart::Reasoning(reasoning.clone()));
        }
        for part in captured_content.parts() {
            match part {
                SdkContentPart::Text(text) => end_parts.push(ContentPart::Text(text.clone())),
                SdkContentPart::ToolCall(call) => {
                    end_parts.push(ContentPart::ToolCall(Self::tool_call_from_sdk(call)));
                }
                SdkContentPart::ReasoningContent(text) => {
                    end_parts.push(ContentPart::Reasoning(text.clone()));
                }
                SdkContentPart::Binary(_)
                | SdkContentPart::ToolResponse(_)
                | SdkContentPart::ThoughtSignature(_)
                | SdkContentPart::Custom(_) => {}
            }
        }
        let parts = match accumulator {
            Some(acc) => acc.finalize(end_parts),
            None => end_parts,
        };
        if finish_reason == Some(FinishReason::Completed)
            && parts
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall(_)))
        {
            finish_reason = Some(FinishReason::ToolCall);
        }

        let mut assistant_message = SdkChatMessage::assistant(captured_content);
        if !assistant_message.content.contains_reasoning_content() {
            assistant_message = assistant_message.with_reasoning_content(captured_reasoning);
        }
        let replay_state =
            serde_json::to_value(&assistant_message).map_err(|_| ModelError::Internal)?;

        Ok(ModelResponse {
            message: Message {
                role: Role::Assistant,
                parts,
                provider_meta: Some(ProviderMeta {
                    provider: provider_id.to_string(),
                    model: Some(model_id.to_string()),
                    replay_state: Some(replay_state),
                }),
                usage,
            },
            usage,
            finish_reason,
        })
    }

    fn message_to_sdk(
        resolved: &ResolvedModel,
        message: &Message,
    ) -> Result<Vec<SdkChatMessage>, ModelError> {
        if let Some(meta) = &message.provider_meta
            && meta.provider == resolved.provider_id.as_str()
            && meta.model.as_deref() == Some(resolved.model_id.as_str())
            && let Some(replay_state) = &meta.replay_state
        {
            let replayed = serde_json::from_value::<SdkChatMessage>(replay_state.clone())
                .map_err(|_| ModelError::InvalidConfiguration)?;
            return Ok(vec![replayed]);
        }

        match message.role {
            Role::System => Ok(vec![SdkChatMessage::system(Self::text_content(
                &message.parts,
            )?)]),
            Role::User => Ok(vec![SdkChatMessage::user(Self::text_content(
                &message.parts,
            )?)]),
            Role::Assistant => {
                let mut parts = Vec::with_capacity(message.parts.len());
                for part in &message.parts {
                    match part {
                        ContentPart::Text(text) => parts.push(SdkContentPart::Text(text.clone())),
                        ContentPart::Reasoning(text) => {
                            parts.push(SdkContentPart::ReasoningContent(text.clone()));
                        }
                        ContentPart::ToolCall(call) => {
                            parts.push(SdkContentPart::ToolCall(Self::tool_call_to_sdk(call)));
                        }
                        ContentPart::ToolResult { .. } => {
                            return Err(ModelError::InvalidConfiguration);
                        }
                    }
                }
                Ok(vec![SdkChatMessage::assistant(
                    SdkMessageContent::from_parts(parts),
                )])
            }
            Role::Tool => {
                let mut messages = Vec::with_capacity(message.parts.len());
                for part in &message.parts {
                    match part {
                        ContentPart::ToolResult {
                            call_id,
                            name,
                            content,
                            ..
                        } => {
                            let response = SdkToolResponse::new(call_id.clone(), content.clone())
                                .with_fn_name(name.clone());
                            messages.push(SdkChatMessage::from(response));
                        }
                        _ => return Err(ModelError::InvalidConfiguration),
                    }
                }
                if messages.is_empty() {
                    return Err(ModelError::InvalidConfiguration);
                }
                Ok(messages)
            }
        }
    }

    fn map_webc_error(error: &genai::webc::Error) -> ModelError {
        match error {
            genai::webc::Error::Reqwest(error) if error.is_timeout() => ModelError::Timeout,
            genai::webc::Error::Reqwest(_) => ModelError::Transport,
            _ => ModelError::Upstream,
        }
    }

    fn text_content(parts: &[ContentPart]) -> Result<String, ModelError> {
        let mut text = String::new();
        for part in parts {
            match part {
                ContentPart::Text(value) => text.push_str(value),
                _ => return Err(ModelError::InvalidConfiguration),
            }
        }
        Ok(text)
    }

    fn tool_spec_to_sdk(spec: &ToolSpec) -> SdkTool {
        SdkTool::new(spec.name.clone())
            .with_description(spec.description.clone())
            .with_schema(spec.schema.clone())
    }

    fn tool_call_to_sdk(call: &ToolCall) -> SdkToolCall {
        SdkToolCall {
            call_id: call.call_id.clone(),
            fn_name: call.name.clone(),
            fn_arguments: call.arguments.clone(),
            thought_signatures: None,
        }
    }

    fn tool_call_from_sdk(call: &SdkToolCall) -> ToolCall {
        ToolCall {
            call_id: call.call_id.clone(),
            name: call.fn_name.clone(),
            arguments: call.fn_arguments.clone(),
        }
    }

    fn usage_from_sdk(usage: &SdkUsage) -> Option<TokenUsage> {
        if usage.prompt_tokens.is_none()
            && usage.completion_tokens.is_none()
            && usage.total_tokens.is_none()
        {
            return None;
        }
        let prompt_tokens = Self::non_negative_tokens(usage.prompt_tokens);
        let completion_tokens = Self::non_negative_tokens(usage.completion_tokens);
        let total_tokens = usage.total_tokens.map_or_else(
            || prompt_tokens.saturating_add(completion_tokens),
            |value| Self::non_negative_tokens(Some(value)),
        );
        Some(TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
        })
    }

    fn non_negative_tokens(value: Option<i32>) -> u64 {
        u64::try_from(value.unwrap_or(0).max(0)).unwrap_or_default()
    }

    fn finish_reason_from_sdk(reason: &SdkStopReason) -> FinishReason {
        match reason {
            SdkStopReason::Completed(_) => FinishReason::Completed,
            SdkStopReason::MaxTokens(_) => FinishReason::MaxTokens,
            SdkStopReason::ToolCall(_) => FinishReason::ToolCall,
            SdkStopReason::ContentFilter(_) => FinishReason::ContentFilter,
            SdkStopReason::StopSequence(_) => FinishReason::StopSequence,
            SdkStopReason::Other(raw) => FinishReason::Other(raw.clone()),
        }
    }
}

/// Tracks content parts in their actual wire arrival order across a single
/// model stream so interleaved `Reasoning` / `Text` / `ToolCall` blocks are
/// preserved verbatim in the final [`ModelResponse`].
#[derive(Default)]
pub(crate) struct StreamPartAccumulator {
    parts: Vec<ContentPart>,
}

impl StreamPartAccumulator {
    /// Records one incoming `genai` stream event in chronological order.
    pub(crate) fn record_event(&mut self, event: &ChatStreamEvent) {
        match event {
            ChatStreamEvent::Chunk(chunk) if !chunk.content.is_empty() => {
                if let Some(ContentPart::Text(existing)) = self.parts.last_mut() {
                    existing.push_str(&chunk.content);
                } else {
                    self.parts.push(ContentPart::Text(chunk.content.clone()));
                }
            }
            ChatStreamEvent::ReasoningChunk(chunk) if !chunk.content.is_empty() => {
                if let Some(ContentPart::Reasoning(existing)) = self.parts.last_mut() {
                    existing.push_str(&chunk.content);
                } else {
                    self.parts
                        .push(ContentPart::Reasoning(chunk.content.clone()));
                }
            }
            ChatStreamEvent::ToolCallChunk(chunk) => {
                let call = GenaiBridge::tool_call_from_sdk(&chunk.tool_call);
                if let Some(ContentPart::ToolCall(existing)) = self.parts.iter_mut().rev().find(
                    |part| matches!(part, ContentPart::ToolCall(c) if c.call_id == call.call_id),
                ) {
                    *existing = call;
                } else {
                    self.parts.push(ContentPart::ToolCall(call));
                }
            }
            _ => {}
        }
    }

    /// Merges the chronologically observed stream parts with fallback parts
    /// extracted from `StreamEnd`.
    pub(crate) fn finalize(mut self, end_parts: Vec<ContentPart>) -> Vec<ContentPart> {
        if self.parts.is_empty() {
            return end_parts;
        }
        let has_reasoning = self
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::Reasoning(_)));
        let has_text = self
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::Text(_)));

        for part in end_parts {
            match part {
                ContentPart::ToolCall(final_call) => {
                    if let Some(ContentPart::ToolCall(existing)) = self
                        .parts
                        .iter_mut()
                        .find(|p| matches!(p, ContentPart::ToolCall(c) if c.call_id == final_call.call_id))
                    {
                        *existing = final_call;
                    } else {
                        self.parts.push(ContentPart::ToolCall(final_call));
                    }
                }
                ContentPart::Reasoning(text) if !has_reasoning => {
                    self.parts.push(ContentPart::Reasoning(text));
                }
                ContentPart::Text(text) if !has_text => {
                    self.parts.push(ContentPart::Text(text));
                }
                _ => {}
            }
        }
        self.parts
    }
}

#[cfg(test)]
mod tests {
    use genai::chat::{ChatStreamEvent, StreamChunk};
    use harness_core::{ContentPart, ToolCall};
    use serde_json::json;

    use super::{GenaiBridge, StreamPartAccumulator};

    #[test]
    fn normalize_endpoint_appends_trailing_slash() {
        assert_eq!(
            GenaiBridge::normalize_endpoint("http://10.126.126.2:7863/v1"),
            "http://10.126.126.2:7863/v1/"
        );
        assert_eq!(
            GenaiBridge::normalize_endpoint("http://10.126.126.2:7863/v1/"),
            "http://10.126.126.2:7863/v1/"
        );
    }

    #[test]
    fn accumulator_preserves_interleaved_stream_order() {
        let mut acc = StreamPartAccumulator::default();
        acc.record_event(&ChatStreamEvent::ReasoningChunk(StreamChunk {
            content: "step 1 ".to_owned(),
        }));
        acc.record_event(&ChatStreamEvent::ReasoningChunk(StreamChunk {
            content: "done".to_owned(),
        }));
        acc.record_event(&ChatStreamEvent::Chunk(StreamChunk {
            content: "hello ".to_owned(),
        }));
        acc.record_event(&ChatStreamEvent::Chunk(StreamChunk {
            content: "world".to_owned(),
        }));
        acc.record_event(&ChatStreamEvent::ReasoningChunk(StreamChunk {
            content: "double check".to_owned(),
        }));
        acc.record_event(&ChatStreamEvent::Chunk(StreamChunk {
            content: "!".to_owned(),
        }));

        let parts = acc.finalize(vec![
            ContentPart::Reasoning("flattened".to_owned()),
            ContentPart::Text("flattened".to_owned()),
        ]);
        assert_eq!(
            parts,
            vec![
                ContentPart::Reasoning("step 1 done".to_owned()),
                ContentPart::Text("hello world".to_owned()),
                ContentPart::Reasoning("double check".to_owned()),
                ContentPart::Text("!".to_owned()),
            ]
        );
    }

    #[test]
    fn accumulator_falls_back_when_no_chunks_observed_and_reconciles_tool_calls() {
        let fallback = StreamPartAccumulator::default()
            .finalize(vec![ContentPart::Text("non-streamed".to_owned())]);
        assert_eq!(fallback, vec![ContentPart::Text("non-streamed".to_owned())]);

        let mut acc = StreamPartAccumulator::default();
        acc.record_event(&ChatStreamEvent::Chunk(StreamChunk {
            content: "checking ".to_owned(),
        }));
        let call = ToolCall {
            call_id: "call-1".to_owned(),
            name: "current_time".to_owned(),
            arguments: json!({}),
        };
        let merged = acc.finalize(vec![
            ContentPart::Text("checking ".to_owned()),
            ContentPart::ToolCall(call.clone()),
        ]);
        assert_eq!(
            merged,
            vec![
                ContentPart::Text("checking ".to_owned()),
                ContentPart::ToolCall(call),
            ]
        );
    }
}
