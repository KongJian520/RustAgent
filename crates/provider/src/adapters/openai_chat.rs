//! `OpenAI` Chat Completions protocol adapter.

use async_trait::async_trait;
use futures::StreamExt as _;
use genai::adapter::AdapterKind;
use genai::chat::{
    ChatMessage as SdkChatMessage, ChatOptions, ChatRequest, ChatStreamEvent,
    ContentPart as SdkContentPart, MessageContent as SdkMessageContent,
    StopReason as SdkStopReason, StreamEnd as SdkStreamEnd, Tool as SdkTool,
    ToolCall as SdkToolCall, ToolResponse as SdkToolResponse, Usage as SdkUsage,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{Client, ModelIden, ServiceTarget};
use harness_core::{
    ContentPart, ExposeSecret, FinishReason, Message, ModelError, ModelRequest, ModelResponse,
    ModelStream, ModelStreamEvent, ProviderMeta, Role, TokenUsage, ToolCall, ToolSpec,
};

use crate::error::ProviderInitError;
use crate::resolved_model::ResolvedModel;
use crate::router::ProtocolAdapter;

/// Adapter for `OpenAI` Chat Completions-compatible endpoints.
pub struct OpenAiChatAdapter {
    client: Client,
}

impl OpenAiChatAdapter {
    /// Builds an adapter and its underlying transport client.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderInitError`] when the transport client cannot be built.
    pub fn new() -> Result<Self, ProviderInitError> {
        let client = Client::builder()
            .build()
            .map_err(|error| ProviderInitError::Build(error.to_string()))?;
        Ok(Self { client })
    }

    fn build_chat_request(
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
            chat_request = chat_request.with_tools(request.tools.iter().map(tool_spec_to_sdk));
        }
        Ok(chat_request)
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
            Role::System => Ok(vec![SdkChatMessage::system(text_content(&message.parts)?)]),
            Role::User => Ok(vec![SdkChatMessage::user(text_content(&message.parts)?)]),
            Role::Assistant => {
                let mut parts = Vec::with_capacity(message.parts.len());
                for part in &message.parts {
                    match part {
                        ContentPart::Text(text) => parts.push(SdkContentPart::Text(text.clone())),
                        ContentPart::Reasoning(text) => {
                            parts.push(SdkContentPart::ReasoningContent(text.clone()));
                        }
                        ContentPart::ToolCall(call) => {
                            parts.push(SdkContentPart::ToolCall(tool_call_to_sdk(call)));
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
}

#[async_trait]
impl ProtocolAdapter for OpenAiChatAdapter {
    async fn stream(
        &self,
        resolved: &ResolvedModel,
        request: ModelRequest,
    ) -> Result<ModelStream, ModelError> {
        let chat_request = Self::build_chat_request(resolved, &request)?;
        let options = build_options(&request.options);
        let provider_id = resolved.provider_id.clone();
        let model_id = resolved.model_id.clone();
        let target = ServiceTarget {
            endpoint: Endpoint::from_owned(resolved.endpoint.clone()),
            auth: AuthData::from_single(resolved.api_key.expose_secret().to_owned()),
            model: ModelIden::new(AdapterKind::OpenAI, resolved.model_id.as_str()),
        };
        let stream_response = self
            .client
            .exec_chat_stream(target, chat_request, Some(&options))
            .await
            .map_err(|error| map_sdk_error(&error))?;

        let mapped = stream_response.stream.map(move |event| match event {
            Ok(ChatStreamEvent::Start) => Ok(ModelStreamEvent::Start),
            Ok(ChatStreamEvent::Chunk(chunk)) => Ok(ModelStreamEvent::TextDelta(chunk.content)),
            Ok(ChatStreamEvent::ReasoningChunk(chunk)) => {
                Ok(ModelStreamEvent::ReasoningDelta(chunk.content))
            }
            Ok(ChatStreamEvent::ThoughtSignatureChunk(chunk)) => {
                Ok(ModelStreamEvent::ProviderStateDelta(chunk.content))
            }
            Ok(ChatStreamEvent::ToolCallChunk(chunk)) => Ok(ModelStreamEvent::ToolCallDelta(
                tool_call_from_sdk(&chunk.tool_call),
            )),
            Ok(ChatStreamEvent::Heartbeat) => Ok(ModelStreamEvent::Heartbeat),
            Ok(ChatStreamEvent::End(end)) => {
                stream_end_to_response(end, &provider_id, &model_id).map(ModelStreamEvent::End)
            }
            Err(error) => Err(map_sdk_error(&error)),
        });
        Ok(Box::pin(mapped))
    }
}

fn map_sdk_error(error: &genai::Error) -> ModelError {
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
        genai::Error::ClientBuildFail { .. } | genai::Error::Internal(_) => ModelError::Internal,
        genai::Error::WebModelCall { webc_error, .. }
        | genai::Error::WebAdapterCall { webc_error, .. } => map_webc_error(webc_error),
        genai::Error::WebStream { error, .. } => {
            if let Some(nested) = error.downcast_ref::<genai::Error>() {
                map_sdk_error(nested)
            } else if let Some(webc_error) = error.downcast_ref::<genai::webc::Error>() {
                map_webc_error(webc_error)
            } else {
                ModelError::Transport
            }
        }
        _ => ModelError::Upstream,
    }
}

fn map_webc_error(error: &genai::webc::Error) -> ModelError {
    match error {
        genai::webc::Error::Reqwest(error) if error.is_timeout() => ModelError::Timeout,
        genai::webc::Error::Reqwest(_) => ModelError::Transport,
        _ => ModelError::Upstream,
    }
}

fn build_options(options: &harness_core::ModelOptions) -> ChatOptions {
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

fn stream_end_to_response(
    end: SdkStreamEnd,
    provider_id: &harness_core::ProviderId,
    model_id: &harness_core::ModelId,
) -> Result<ModelResponse, ModelError> {
    let usage = end
        .captured_usage
        .as_ref()
        .map_or_else(TokenUsage::default, usage_from_sdk);
    let finish_reason = end
        .captured_stop_reason
        .as_ref()
        .map(finish_reason_from_sdk);
    let captured_content = end.captured_content.unwrap_or_default();
    let captured_reasoning = end.captured_reasoning_content;

    let mut parts = Vec::new();
    for part in captured_content.parts() {
        match part {
            SdkContentPart::Text(text) => parts.push(ContentPart::Text(text.clone())),
            SdkContentPart::ToolCall(call) => {
                parts.push(ContentPart::ToolCall(tool_call_from_sdk(call)));
            }
            SdkContentPart::ReasoningContent(text) => {
                parts.push(ContentPart::Reasoning(text.clone()));
            }
            SdkContentPart::Binary(_)
            | SdkContentPart::ToolResponse(_)
            | SdkContentPart::ThoughtSignature(_)
            | SdkContentPart::Custom(_) => {}
        }
    }
    if !captured_content.contains_reasoning_content()
        && let Some(reasoning) = &captured_reasoning
    {
        parts.push(ContentPart::Reasoning(reasoning.clone()));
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
        },
        usage,
        finish_reason,
    })
}

fn usage_from_sdk(usage: &SdkUsage) -> TokenUsage {
    let prompt_tokens = non_negative_tokens(usage.prompt_tokens);
    let completion_tokens = non_negative_tokens(usage.completion_tokens);
    let total_tokens = usage.total_tokens.map_or_else(
        || prompt_tokens.saturating_add(completion_tokens),
        |value| non_negative_tokens(Some(value)),
    );
    TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
    }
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
