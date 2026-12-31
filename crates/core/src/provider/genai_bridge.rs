//! Anti-corruption bridge between `harness_core` model types and `genai`.

use std::time::Duration;

use crate::{
    CacheControl, ContentPart, ExposeSecret, FinishReason, ImagePart, JsonSpec, Message,
    ModelError, ModelId, ModelOptions, ModelRequest, ModelResponse, ModelStreamEvent, ProviderId,
    ProviderMeta, ReasoningEffort, ResponseFormat, Role, ServiceTier, TokenUsage, ToolCall,
    ToolChoice, ToolSpec, Verbosity,
};
use genai::adapter::AdapterKind;
use genai::chat::{
    Binary as SdkBinary, CacheControl as SdkCacheControl, ChatFrameSink,
    ChatMessage as SdkChatMessage, ChatOptions, ChatRequest, ChatResponse, ChatResponseFormat,
    ChatStreamEvent, ContentPart as SdkContentPart, FrameCtx, JsonSpec as SdkJsonSpec,
    MessageContent as SdkMessageContent, RawFrameRef, ReasoningEffort as SdkReasoningEffort,
    ServiceTier as SdkServiceTier, StopReason as SdkStopReason, StreamEnd as SdkStreamEnd,
    Tool as SdkTool, ToolCall as SdkToolCall, ToolChoice as SdkToolChoice,
    ToolResponse as SdkToolResponse, Usage as SdkUsage, Verbosity as SdkVerbosity,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{ModelIden, ServiceTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::ProviderProtocol;
use crate::provider::resolved_model::ResolvedModel;

const REPLAY_STATE_SCHEMA_VERSION: u32 = 1;
const REPLAY_STATE_SDK_TAG: &str = "genai-0.8";

/// Versioned envelope wrapping a serialized `genai` `ChatMessage` in
/// [`ProviderMeta::replay_state`].
///
/// Unknown envelope fields are intentionally ignored for forward compatibility.
#[derive(Serialize, Deserialize)]
struct VersionedReplayState {
    schema_version: u32,
    sdk: String,
    message: Value,
}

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
        let mut pending_tool_images: Vec<ImagePart> = Vec::new();
        for message in &request.messages {
            if message.role == Role::Tool {
                let (sdk_messages, images) = Self::tool_message_to_sdk(message)?;
                messages.extend(sdk_messages);
                pending_tool_images.extend(images);
            } else {
                if !pending_tool_images.is_empty() {
                    messages.push(Self::tool_images_user_message(&mut pending_tool_images));
                }
                messages.extend(Self::message_to_sdk(resolved, message)?);
            }
        }
        if !pending_tool_images.is_empty() {
            messages.push(Self::tool_images_user_message(&mut pending_tool_images));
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

    fn tool_message_to_sdk(
        message: &Message,
    ) -> Result<(Vec<SdkChatMessage>, Vec<ImagePart>), ModelError> {
        let mut responses = Vec::new();
        let mut images = Vec::new();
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
                    responses.push(SdkChatMessage::from(response));
                }
                ContentPart::Image(image) => {
                    images.push(image.clone());
                }
                _ => return Err(ModelError::InvalidConfiguration),
            }
        }
        if responses.is_empty() {
            return Err(ModelError::InvalidConfiguration);
        }
        Ok((responses, images))
    }

    fn tool_images_user_message(images: &mut Vec<ImagePart>) -> SdkChatMessage {
        let mut parts = Vec::with_capacity(images.len() + 1);
        parts.push(SdkContentPart::Text(
            "Images returned by the preceding tool call(s):".to_owned(),
        ));
        for image in images.drain(..) {
            parts.push(SdkContentPart::Binary(SdkBinary::from_base64(
                image.mime_type,
                image.data_base64,
                image.name,
            )));
        }
        SdkChatMessage::user(SdkMessageContent::from_parts(parts))
    }

    /// Converts domain [`ModelOptions`] into `genai` [`ChatOptions`].
    ///
    /// Streaming accumulation stays enabled so `StreamEnd` carries the
    /// accumulated content and reasoning for replay; transport-only controls
    /// such as timeouts and raw-frame logging never reach the provider.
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
        if let Some(reasoning_effort) = options.reasoning_effort {
            chat_options =
                chat_options.with_reasoning_effort(Self::reasoning_effort_to_sdk(reasoning_effort));
        }
        if let Some(verbosity) = options.verbosity {
            chat_options = chat_options.with_verbosity(Self::verbosity_to_sdk(verbosity));
        }
        if let Some(include_reasoning) = options.include_reasoning {
            chat_options = chat_options.with_include_reasoning(include_reasoning);
        }
        if let Some(include_usage) = options.include_usage {
            chat_options = chat_options.with_include_usage(include_usage);
        }
        if let Some(normalize_reasoning_content) = options.normalize_reasoning_content {
            chat_options =
                chat_options.with_normalize_reasoning_content(normalize_reasoning_content);
        }
        if let Some(seed) = options.seed {
            chat_options = chat_options.with_seed(seed);
        }
        if let Some(service_tier) = options.service_tier {
            chat_options = chat_options.with_service_tier(Self::service_tier_to_sdk(service_tier));
        }
        if let Some(tool_choice) = &options.tool_choice {
            chat_options = chat_options.with_tool_choice(Self::tool_choice_to_sdk(tool_choice));
        }
        if let Some(response_format) = &options.response_format {
            chat_options =
                chat_options.with_response_format(Self::response_format_to_sdk(response_format));
        }
        if let Some(prompt_cache_key) = &options.prompt_cache_key {
            chat_options = chat_options.with_prompt_cache_key(prompt_cache_key.clone());
        }
        if let Some(cache_control) = options.cache_control {
            chat_options =
                chat_options.with_cache_control(Self::cache_control_to_sdk(cache_control));
        }
        if let Some(seconds) = options.stream_header_timeout_secs {
            chat_options = chat_options.with_stream_header_timeout(Duration::from_secs(seconds));
        }
        if let Some(seconds) = options.stream_read_timeout_secs {
            chat_options = chat_options.with_stream_read_timeout(Duration::from_secs(seconds));
        }
        if !options.extra_headers.is_empty() {
            let headers: Vec<(String, String)> = options
                .extra_headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            chat_options = chat_options.with_extra_headers(headers);
        }
        if let Some(extra_body) = &options.extra_body {
            chat_options = chat_options.with_extra_body(extra_body.clone());
        }
        if let Some(capture_raw_body) = options.capture_raw_body {
            chat_options = chat_options.with_capture_raw_body(capture_raw_body);
        }
        if options.log_raw_frames == Some(true) {
            chat_options = chat_options.with_raw_frame_sink(TracingFrameSink);
        }
        chat_options
    }

    fn reasoning_effort_to_sdk(effort: ReasoningEffort) -> SdkReasoningEffort {
        match effort {
            ReasoningEffort::Zero => SdkReasoningEffort::Zero,
            ReasoningEffort::Low => SdkReasoningEffort::Low,
            ReasoningEffort::Medium => SdkReasoningEffort::Medium,
            ReasoningEffort::High => SdkReasoningEffort::High,
            ReasoningEffort::XHigh => SdkReasoningEffort::XHigh,
            ReasoningEffort::Max => SdkReasoningEffort::Max,
            ReasoningEffort::Minimal => SdkReasoningEffort::Minimal,
            ReasoningEffort::Budget(tokens) => SdkReasoningEffort::Budget(tokens),
        }
    }

    fn verbosity_to_sdk(verbosity: Verbosity) -> SdkVerbosity {
        match verbosity {
            Verbosity::Low => SdkVerbosity::Low,
            Verbosity::Medium => SdkVerbosity::Medium,
            Verbosity::High => SdkVerbosity::High,
        }
    }

    fn service_tier_to_sdk(tier: ServiceTier) -> SdkServiceTier {
        match tier {
            ServiceTier::Flex => SdkServiceTier::Flex,
            ServiceTier::Auto => SdkServiceTier::Auto,
            ServiceTier::Default => SdkServiceTier::Default,
        }
    }

    fn tool_choice_to_sdk(choice: &ToolChoice) -> SdkToolChoice {
        match choice {
            ToolChoice::Auto => SdkToolChoice::Auto,
            ToolChoice::None => SdkToolChoice::None,
            ToolChoice::Required => SdkToolChoice::Required,
            ToolChoice::Tool(name) => SdkToolChoice::tool(name.clone()),
        }
    }

    fn cache_control_to_sdk(cache_control: CacheControl) -> SdkCacheControl {
        match cache_control {
            CacheControl::Ephemeral => SdkCacheControl::Ephemeral,
            CacheControl::Memory => SdkCacheControl::Memory,
            CacheControl::Ephemeral5m => SdkCacheControl::Ephemeral5m,
            CacheControl::Ephemeral1h => SdkCacheControl::Ephemeral1h,
            CacheControl::Ephemeral24h => SdkCacheControl::Ephemeral24h,
        }
    }

    fn response_format_to_sdk(format: &ResponseFormat) -> ChatResponseFormat {
        match format {
            ResponseFormat::JsonMode => ChatResponseFormat::JsonMode,
            ResponseFormat::JsonSpec(JsonSpec {
                name,
                description,
                schema,
            }) => ChatResponseFormat::JsonSpec(SdkJsonSpec {
                name: name.clone(),
                description: description.clone(),
                schema: schema.clone(),
            }),
        }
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

    /// Converts a non-streaming `genai` [`ChatResponse`] into a domain
    /// [`ModelResponse`].
    ///
    /// The conversion mirrors [`Self::convert_stream_end`]: content, inline or
    /// separate reasoning, tool calls, usage details, and the finish reason are
    /// normalized identically. Safe response metadata is logged at debug level.
    pub(crate) fn convert_chat_response(
        response: ChatResponse,
        provider_id: &ProviderId,
        model_id: &ModelId,
    ) -> Result<ModelResponse, ModelError> {
        let response_headers = Self::safe_response_headers(response.response_headers.as_ref());
        tracing::debug!(
            provider_id = %provider_id,
            model_id = %model_id,
            response_id = response.response_id.as_deref(),
            headers = ?response_headers,
            captured_raw_body = response.captured_raw_body.is_some(),
            "non-streaming model response received"
        );
        if let Some(raw_body) = &response.captured_raw_body {
            tracing::trace!(
                provider_id = %provider_id,
                model_id = %model_id,
                raw_body = %raw_body,
                "captured raw model response body"
            );
        }

        let usage = Self::usage_from_sdk(&response.usage);
        let mut finish_reason = response
            .stop_reason
            .as_ref()
            .map(Self::finish_reason_from_sdk);
        let parts =
            Self::parts_from_sdk_content(&response.content, response.reasoning_content.as_deref());
        if finish_reason == Some(FinishReason::Completed)
            && parts
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall(_)))
        {
            finish_reason = Some(FinishReason::ToolCall);
        }
        let message = Self::assistant_message_from_sdk(
            response.content,
            response.reasoning_content,
            provider_id,
            model_id,
            parts,
            usage,
        )?;
        Ok(ModelResponse {
            message,
            usage,
            finish_reason,
        })
    }

    fn convert_stream_end(
        end: SdkStreamEnd,
        provider_id: &ProviderId,
        model_id: &ModelId,
        accumulator: Option<StreamPartAccumulator>,
    ) -> Result<ModelResponse, ModelError> {
        let response_headers = Self::safe_response_headers(end.captured_response_headers.as_ref());
        tracing::debug!(
            provider_id = %provider_id,
            model_id = %model_id,
            response_id = end.captured_response_id.as_deref(),
            headers = ?response_headers,
            "model stream ended"
        );

        let usage = end.captured_usage.as_ref().and_then(Self::usage_from_sdk);
        let mut finish_reason = end
            .captured_stop_reason
            .as_ref()
            .map(Self::finish_reason_from_sdk);
        let captured_content = end.captured_content.unwrap_or_default();
        let captured_reasoning = end.captured_reasoning_content;

        let end_parts =
            Self::parts_from_sdk_content(&captured_content, captured_reasoning.as_deref());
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

        let message = Self::assistant_message_from_sdk(
            captured_content,
            captured_reasoning,
            provider_id,
            model_id,
            parts,
            usage,
        )?;
        Ok(ModelResponse {
            message,
            usage,
            finish_reason,
        })
    }

    fn parts_from_sdk_content(
        content: &SdkMessageContent,
        reasoning_content: Option<&str>,
    ) -> Vec<ContentPart> {
        let mut parts = Vec::new();
        if !content.contains_reasoning_content()
            && let Some(reasoning) = reasoning_content
        {
            parts.push(ContentPart::Reasoning(reasoning.to_owned()));
        }
        for part in content.parts() {
            match part {
                SdkContentPart::Text(text) => parts.push(ContentPart::Text(text.clone())),
                SdkContentPart::ToolCall(call) => {
                    parts.push(ContentPart::ToolCall(Self::tool_call_from_sdk(call)));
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
        parts
    }

    fn assistant_message_from_sdk(
        content: SdkMessageContent,
        reasoning_content: Option<String>,
        provider_id: &ProviderId,
        model_id: &ModelId,
        parts: Vec<ContentPart>,
        usage: Option<TokenUsage>,
    ) -> Result<Message, ModelError> {
        let mut assistant_message = SdkChatMessage::assistant(content);
        if !assistant_message.content.contains_reasoning_content() {
            assistant_message = assistant_message.with_reasoning_content(reasoning_content);
        }
        let raw_message =
            serde_json::to_value(&assistant_message).map_err(|_| ModelError::Internal)?;
        let replay_state = serde_json::to_value(VersionedReplayState {
            schema_version: REPLAY_STATE_SCHEMA_VERSION,
            sdk: REPLAY_STATE_SDK_TAG.to_owned(),
            message: raw_message,
        })
        .map_err(|_| ModelError::Internal)?;
        Ok(Message {
            role: Role::Assistant,
            parts,
            provider_meta: Some(ProviderMeta {
                provider: provider_id.to_string(),
                model: Some(model_id.to_string()),
                replay_state: Some(replay_state),
            }),
            usage,
            turn_id: None,
        })
    }

    /// Returns the subset of response headers that is safe to log: request ids,
    /// rate-limit headers, and `retry-after`. Credentials such as
    /// `authorization`, cookies, and API keys are never returned.
    fn safe_response_headers(headers: Option<&genai::Headers>) -> Vec<(String, String)> {
        headers.map_or_else(Vec::new, |headers| {
            headers
                .iter()
                .filter(|(name, _)| Self::is_safe_response_header(name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect()
        })
    }

    fn is_safe_response_header(name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        matches!(
            name.as_str(),
            "retry-after"
                | "x-request-id"
                | "request-id"
                | "openai-request-id"
                | "x-ms-request-id"
                | "x-amzn-requestid"
                | "cf-ray"
        ) || name.starts_with("x-ratelimit")
            || name.starts_with("ratelimit")
    }

    fn decode_replay_state(replay_state: &Value) -> Option<SdkChatMessage> {
        if replay_state.get("schema_version").is_some() {
            let envelope =
                match serde_json::from_value::<VersionedReplayState>(replay_state.clone()) {
                    Ok(envelope) => envelope,
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            "malformed versioned replay_state; falling back to domain message parts"
                        );
                        return None;
                    }
                };
            if envelope.schema_version != REPLAY_STATE_SCHEMA_VERSION
                || envelope.sdk != REPLAY_STATE_SDK_TAG
            {
                tracing::warn!(
                    schema_version = envelope.schema_version,
                    expected_version = REPLAY_STATE_SCHEMA_VERSION,
                    sdk = %envelope.sdk,
                    expected_sdk = REPLAY_STATE_SDK_TAG,
                    "incompatible replay_state version or SDK tag; falling back to domain message parts"
                );
                return None;
            }
            return match serde_json::from_value::<SdkChatMessage>(envelope.message) {
                Ok(message) => Some(message),
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "failed to decode versioned replay_state payload; falling back to domain message parts"
                    );
                    None
                }
            };
        }

        // Legacy unversioned `SdkChatMessage` persisted prior to schema v1 envelope.
        match serde_json::from_value::<SdkChatMessage>(replay_state.clone()) {
            Ok(message) => Some(message),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "failed to decode legacy replay_state; falling back to domain message parts"
                );
                None
            }
        }
    }

    fn message_to_sdk(
        resolved: &ResolvedModel,
        message: &Message,
    ) -> Result<Vec<SdkChatMessage>, ModelError> {
        if let Some(meta) = &message.provider_meta
            && meta.provider == resolved.provider_id.as_str()
            && meta.model.as_deref() == Some(resolved.model_id.as_str())
            && let Some(replay_state) = &meta.replay_state
            && let Some(replayed) = Self::decode_replay_state(replay_state)
        {
            return Ok(vec![replayed]);
        }

        match message.role {
            Role::System => Ok(vec![SdkChatMessage::system(Self::text_content(
                &message.parts,
            )?)]),
            Role::User => {
                if message.has_images() {
                    let parts = Self::user_content_parts(&message.parts)?;
                    Ok(vec![SdkChatMessage::user(SdkMessageContent::from_parts(
                        parts,
                    ))])
                } else {
                    // Text-only user messages keep the plain string content path.
                    Ok(vec![SdkChatMessage::user(Self::text_content(
                        &message.parts,
                    )?)])
                }
            }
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
                        ContentPart::Image(_) | ContentPart::ToolResult { .. } => {
                            return Err(ModelError::InvalidConfiguration);
                        }
                    }
                }
                Ok(vec![SdkChatMessage::assistant(
                    SdkMessageContent::from_parts(parts),
                )])
            }
            Role::Tool => {
                let (mut messages, mut images) = Self::tool_message_to_sdk(message)?;
                if !images.is_empty() {
                    messages.push(Self::tool_images_user_message(&mut images));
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

    /// Converts a user message that carries at least one image into ordered
    /// `genai` content parts. Text and images keep their original relative
    /// order; every other part type is rejected because only user messages may
    /// carry images and non-text/non-image parts are invalid in that role.
    fn user_content_parts(parts: &[ContentPart]) -> Result<Vec<SdkContentPart>, ModelError> {
        let mut content = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                ContentPart::Text(text) => content.push(SdkContentPart::Text(text.clone())),
                ContentPart::Image(image) => {
                    content.push(SdkContentPart::Binary(SdkBinary::from_base64(
                        image.mime_type.clone(),
                        image.data_base64.clone(),
                        image.name.clone(),
                    )));
                }
                ContentPart::Reasoning(_)
                | ContentPart::ToolCall(_)
                | ContentPart::ToolResult { .. } => {
                    return Err(ModelError::InvalidConfiguration);
                }
            }
        }
        Ok(content)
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
        let prompt_details = usage.prompt_tokens_details.as_ref();
        let completion_details = usage.completion_tokens_details.as_ref();
        let cached_tokens = prompt_details.and_then(|details| details.cached_tokens);
        let cache_creation_tokens =
            prompt_details.and_then(|details| details.cache_creation_tokens);
        let reasoning_tokens = completion_details.and_then(|details| details.reasoning_tokens);
        if usage.prompt_tokens.is_none()
            && usage.completion_tokens.is_none()
            && usage.total_tokens.is_none()
            && cached_tokens.is_none()
            && cache_creation_tokens.is_none()
            && reasoning_tokens.is_none()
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
            cached_tokens: Self::non_negative_tokens(cached_tokens),
            cache_creation_tokens: Self::non_negative_tokens(cache_creation_tokens),
            reasoning_tokens: Self::non_negative_tokens(reasoning_tokens),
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

/// Logs raw provider frames through `tracing` when [`ModelOptions::log_raw_frames`]
/// is enabled. Frames are provider responses only; request credentials are never
/// part of a frame.
struct TracingFrameSink;

impl ChatFrameSink for TracingFrameSink {
    fn on_frame(&self, ctx: &FrameCtx, frame: RawFrameRef<'_>) {
        tracing::debug!(
            stream_id = ctx.stream_id,
            model = %ctx.model_iden,
            frame_index = frame.index,
            event = frame.event,
            elapsed_us = frame.elapsed_us,
            data = frame.data,
            "raw model stream frame"
        );
    }

    fn on_end(&self, ctx: &FrameCtx, end: &SdkStreamEnd) {
        tracing::debug!(
            stream_id = ctx.stream_id,
            model = %ctx.model_iden,
            response_id = end.captured_response_id.as_deref(),
            "raw model stream ended"
        );
    }

    fn on_error(&self, ctx: &FrameCtx, error: &genai::Error) {
        tracing::debug!(
            stream_id = ctx.stream_id,
            model = %ctx.model_iden,
            error = %error,
            "raw model stream errored"
        );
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
    use std::collections::BTreeMap;
    use std::time::Duration;

    use crate::{
        CacheControl, ContentPart, ImagePart, JsonSpec, Message, ModelError, ModelId, ModelOptions,
        ModelRef, ModelRequest, ProviderId, ProviderMeta, ReasoningEffort, ResponseFormat, Role,
        SecretString, ServiceTier, TokenUsage, ToolCall, ToolChoice, Verbosity,
    };
    use genai::chat::{
        Binary as SdkBinary, BinarySource as SdkBinarySource, CacheControl as SdkCacheControl,
        ChatMessage as SdkChatMessage, ChatResponseFormat, ChatStreamEvent,
        CompletionTokensDetails, ContentPart as SdkContentPart,
        MessageContent as SdkMessageContent, PromptTokensDetails,
        ReasoningEffort as SdkReasoningEffort, ServiceTier as SdkServiceTier, StreamAccumulation,
        StreamChunk, ToolChoice as SdkToolChoice, Usage as SdkUsage, Verbosity as SdkVerbosity,
    };
    use serde_json::json;

    use super::{
        GenaiBridge, REPLAY_STATE_SCHEMA_VERSION, REPLAY_STATE_SDK_TAG, StreamPartAccumulator,
    };

    fn test_resolved() -> crate::provider::ResolvedModel {
        crate::provider::ResolvedModel {
            provider_id: ProviderId::new("test-provider").expect("provider id"),
            model_id: ModelId::new("test-model").expect("model id"),
            protocol: crate::provider::ProviderProtocol::OpenAiResponses,
            endpoint: "http://127.0.0.1:9/v1".to_owned(),
            api_key: SecretString::from("test-api-key".to_owned()),
        }
    }

    fn test_request(messages: Vec<Message>) -> ModelRequest {
        ModelRequest {
            model: ModelRef::new(
                ProviderId::new("test-provider").expect("provider id"),
                ModelId::new("test-model").expect("model id"),
            ),
            system: None,
            messages,
            tools: Vec::new(),
            options: ModelOptions::default(),
        }
    }

    fn png_image() -> ImagePart {
        ImagePart {
            mime_type: "image/png".to_owned(),
            data_base64: "iVBORw0KGgo=".to_owned(),
            name: Some("shot.png".to_owned()),
        }
    }

    #[test]
    fn user_message_with_images_maps_to_ordered_binary_sdk_parts() {
        let webp = ImagePart {
            mime_type: "image/webp".to_owned(),
            data_base64: "UklGRg==".to_owned(),
            name: None,
        };
        let message = Message::user_with_images(
            Some("what is in these screenshots?"),
            vec![png_image(), webp],
        );
        let request = test_request(vec![message]);

        let chat_request = GenaiBridge::build_chat_request(&test_resolved(), &request)
            .expect("build chat request");
        assert_eq!(chat_request.messages.len(), 1);
        let parts = chat_request.messages[0].content.parts();
        assert_eq!(parts.len(), 3);
        assert!(matches!(
            &parts[0],
            SdkContentPart::Text(text) if text == "what is in these screenshots?"
        ));
        match &parts[1] {
            SdkContentPart::Binary(binary) => {
                assert_eq!(binary.content_type, "image/png");
                assert_eq!(binary.name.as_deref(), Some("shot.png"));
                match &binary.source {
                    SdkBinarySource::Base64(data) => assert_eq!(data.as_ref(), "iVBORw0KGgo="),
                    other @ SdkBinarySource::Url(_) => {
                        panic!("expected base64 binary source, got {other:?}")
                    }
                }
            }
            other => panic!("expected binary part, got {other:?}"),
        }
        match &parts[2] {
            SdkContentPart::Binary(binary) => {
                assert_eq!(binary.content_type, "image/webp");
                assert_eq!(binary.name, None);
                match &binary.source {
                    SdkBinarySource::Base64(data) => assert_eq!(data.as_ref(), "UklGRg=="),
                    other @ SdkBinarySource::Url(_) => {
                        panic!("expected base64 binary source, got {other:?}")
                    }
                }
            }
            other => panic!("expected binary part, got {other:?}"),
        }

        let serialized = serde_json::to_value(&chat_request).expect("serialize chat request");
        let content = &serialized["messages"][0]["content"];
        assert_eq!(content[0]["Text"], "what is in these screenshots?");
        assert_eq!(content[1]["Binary"]["content_type"], "image/png");
        assert_eq!(content[1]["Binary"]["source"]["Base64"], "iVBORw0KGgo=");
        assert_eq!(content[1]["Binary"]["name"], "shot.png");
        assert_eq!(content[2]["Binary"]["content_type"], "image/webp");
        assert_eq!(content[2]["Binary"]["source"]["Base64"], "UklGRg==");
        assert!(content[2]["Binary"].get("name").is_none());
    }

    #[test]
    fn user_message_with_only_images_maps_to_binary_parts_without_text() {
        let message = Message::user_with_images(None, vec![png_image()]);
        let request = test_request(vec![message]);

        let chat_request = GenaiBridge::build_chat_request(&test_resolved(), &request)
            .expect("build chat request");
        let parts = chat_request.messages[0].content.parts();
        assert_eq!(parts.len(), 1);
        assert!(
            matches!(&parts[0], SdkContentPart::Binary(binary) if binary.content_type == "image/png")
        );

        let serialized = serde_json::to_value(&chat_request).expect("serialize chat request");
        assert_eq!(
            serialized["messages"][0]["content"][0]["Binary"]["source"]["Base64"],
            "iVBORw0KGgo="
        );
    }

    #[test]
    fn text_only_user_message_keeps_the_string_content_path() {
        let message = Message::user("hello");
        let request = test_request(vec![message]);

        let chat_request = GenaiBridge::build_chat_request(&test_resolved(), &request)
            .expect("build chat request");
        let converted = chat_request
            .messages
            .first()
            .expect("converted user message");
        assert!(
            converted
                .content
                .parts()
                .iter()
                .all(|part| matches!(part, SdkContentPart::Text(_)))
        );
        assert_eq!(
            serde_json::to_value(converted).expect("serialize converted message"),
            serde_json::to_value(SdkChatMessage::user("hello"))
                .expect("serialize string-path message")
        );
    }

    #[test]
    fn images_outside_user_messages_are_rejected() {
        let image = png_image();
        let cases: Vec<(&str, Message)> = vec![
            (
                "user mixed with reasoning",
                Message {
                    role: Role::User,
                    parts: vec![
                        ContentPart::Text("hi".to_owned()),
                        ContentPart::Image(image.clone()),
                        ContentPart::Reasoning("hidden".to_owned()),
                    ],
                    provider_meta: None,
                    usage: None,
                    turn_id: None,
                },
            ),
            (
                "system",
                Message {
                    role: Role::System,
                    parts: vec![
                        ContentPart::Text("you are helpful".to_owned()),
                        ContentPart::Image(image.clone()),
                    ],
                    provider_meta: None,
                    usage: None,
                    turn_id: None,
                },
            ),
            (
                "assistant",
                Message::assistant(vec![
                    ContentPart::Text("look".to_owned()),
                    ContentPart::Image(image.clone()),
                ]),
            ),
            (
                "tool_without_result",
                Message {
                    role: Role::Tool,
                    parts: vec![ContentPart::Image(image)],
                    provider_meta: None,
                    usage: None,
                    turn_id: None,
                },
            ),
        ];

        for (label, message) in cases {
            let request = test_request(vec![Message::user("please look"), message]);
            let error = GenaiBridge::build_chat_request(&test_resolved(), &request)
                .expect_err("image outside user text/image content must be rejected");
            assert!(
                matches!(error, ModelError::InvalidConfiguration),
                "{label}: expected InvalidConfiguration, got {error:?}"
            );
        }
    }

    #[test]
    fn binary_parts_in_sdk_model_responses_are_ignored() {
        let content = SdkMessageContent::from_parts(vec![
            SdkContentPart::Text("caption".to_owned()),
            SdkContentPart::Binary(SdkBinary::from_base64("image/png", "AAAA", None)),
        ]);
        let parts = GenaiBridge::parts_from_sdk_content(&content, None);
        assert_eq!(parts, vec![ContentPart::Text("caption".to_owned())]);
    }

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

    #[test]
    fn usage_from_sdk_maps_detail_fields_and_preserves_provider_totals() {
        let usage = SdkUsage {
            prompt_tokens: Some(100),
            prompt_tokens_details: Some(PromptTokensDetails {
                cache_creation_tokens: Some(10),
                cache_creation_details: None,
                cached_tokens: Some(40),
                audio_tokens: Some(3),
            }),
            completion_tokens: Some(50),
            completion_tokens_details: Some(CompletionTokensDetails {
                accepted_prediction_tokens: None,
                rejected_prediction_tokens: None,
                reasoning_tokens: Some(30),
                audio_tokens: None,
            }),
            total_tokens: Some(150),
        };
        assert_eq!(
            GenaiBridge::usage_from_sdk(&usage),
            Some(TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 50,
                total_tokens: 150,
                cached_tokens: 40,
                cache_creation_tokens: 10,
                reasoning_tokens: 30,
            })
        );
    }

    #[test]
    fn usage_from_sdk_clamps_negative_details_and_handles_missing_or_detail_only_usage() {
        let usage = SdkUsage {
            prompt_tokens: Some(7),
            prompt_tokens_details: Some(PromptTokensDetails {
                cached_tokens: Some(-4),
                cache_creation_tokens: Some(-2),
                ..PromptTokensDetails::default()
            }),
            completion_tokens: Some(3),
            completion_tokens_details: Some(CompletionTokensDetails {
                reasoning_tokens: Some(-9),
                ..CompletionTokensDetails::default()
            }),
            total_tokens: None,
        };
        assert_eq!(
            GenaiBridge::usage_from_sdk(&usage),
            Some(TokenUsage {
                prompt_tokens: 7,
                completion_tokens: 3,
                total_tokens: 10,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            })
        );
        assert_eq!(GenaiBridge::usage_from_sdk(&SdkUsage::default()), None);

        let details_only = SdkUsage {
            prompt_tokens_details: Some(PromptTokensDetails {
                cached_tokens: Some(5),
                ..PromptTokensDetails::default()
            }),
            ..SdkUsage::default()
        };
        assert_eq!(
            GenaiBridge::usage_from_sdk(&details_only),
            Some(TokenUsage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                cached_tokens: 5,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            })
        );
    }

    #[test]
    fn build_options_maps_all_domain_controls() {
        let mut extra_headers = BTreeMap::new();
        extra_headers.insert("X-Test".to_owned(), "value".to_owned());
        let options = ModelOptions {
            max_tokens: Some(64),
            temperature: Some(0.25),
            top_p: Some(0.9),
            stop_sequences: Some(vec!["STOP".to_owned()]),
            reasoning_effort: Some(ReasoningEffort::Budget(2048)),
            verbosity: Some(Verbosity::High),
            include_reasoning: Some(true),
            include_usage: Some(true),
            normalize_reasoning_content: Some(true),
            seed: Some(42),
            service_tier: Some(ServiceTier::Flex),
            tool_choice: Some(ToolChoice::Tool("lookup".to_owned())),
            response_format: Some(ResponseFormat::JsonSpec(JsonSpec {
                name: "answer".to_owned(),
                description: Some("desc".to_owned()),
                schema: json!({ "type": "object" }),
            })),
            prompt_cache_key: Some("cache-key".to_owned()),
            cache_control: Some(CacheControl::Ephemeral1h),
            stream_header_timeout_secs: Some(5),
            stream_read_timeout_secs: Some(11),
            extra_headers,
            extra_body: Some(json!({ "custom": true })),
            capture_raw_body: Some(true),
            log_raw_frames: Some(true),
        };

        let sdk = GenaiBridge::build_options(&options);
        assert_eq!(sdk.max_tokens, Some(64));
        assert_eq!(sdk.temperature, Some(0.25));
        assert_eq!(sdk.top_p, Some(0.9));
        assert_eq!(sdk.stop_sequences, vec!["STOP".to_owned()]);
        assert_eq!(sdk.stream_accumulation, Some(StreamAccumulation::Full));
        assert_eq!(sdk.include_reasoning, Some(true));
        assert_eq!(sdk.include_usage, Some(true));
        assert_eq!(sdk.normalize_reasoning_content, Some(true));
        assert_eq!(sdk.seed, Some(42));
        assert_eq!(sdk.prompt_cache_key.as_deref(), Some("cache-key"));
        assert_eq!(sdk.cache_control, Some(SdkCacheControl::Ephemeral1h));
        assert_eq!(sdk.stream_header_timeout, Some(Duration::from_secs(5)));
        assert_eq!(sdk.stream_read_timeout, Some(Duration::from_secs(11)));
        assert_eq!(
            sdk.extra_headers
                .as_ref()
                .and_then(|headers| headers.get("x-test")),
            Some("value")
        );
        assert_eq!(sdk.extra_body, Some(json!({ "custom": true })));
        assert_eq!(sdk.capture_raw_body, Some(true));
        assert!(sdk.raw_frame_sink.is_some());
        assert!(matches!(
            sdk.reasoning_effort,
            Some(SdkReasoningEffort::Budget(2048))
        ));
        assert!(matches!(sdk.verbosity, Some(SdkVerbosity::High)));
        assert!(matches!(sdk.service_tier, Some(SdkServiceTier::Flex)));
        assert!(matches!(
            sdk.tool_choice,
            Some(SdkToolChoice::Tool { ref name }) if name == "lookup"
        ));
        match sdk.response_format {
            Some(ChatResponseFormat::JsonSpec(spec)) => {
                assert_eq!(spec.name, "answer");
                assert_eq!(spec.description.as_deref(), Some("desc"));
                assert_eq!(spec.schema, json!({ "type": "object" }));
            }
            other => panic!("expected JsonSpec response format, got {other:?}"),
        }
    }

    #[test]
    fn build_options_maps_json_mode_auto_tool_choice_and_keeps_defaults_unset() {
        let defaults = GenaiBridge::build_options(&ModelOptions::default());
        assert_eq!(defaults.stream_accumulation, Some(StreamAccumulation::Full));
        assert!(defaults.reasoning_effort.is_none());
        assert!(defaults.raw_frame_sink.is_none());
        assert!(defaults.extra_headers.is_none());
        assert!(defaults.extra_body.is_none());
        assert!(defaults.response_format.is_none());
        assert!(defaults.tool_choice.is_none());

        let sdk = GenaiBridge::build_options(&ModelOptions {
            tool_choice: Some(ToolChoice::Auto),
            response_format: Some(ResponseFormat::JsonMode),
            log_raw_frames: Some(false),
            ..ModelOptions::default()
        });
        assert!(matches!(sdk.tool_choice, Some(SdkToolChoice::Auto)));
        assert!(matches!(
            sdk.response_format,
            Some(ChatResponseFormat::JsonMode)
        ));
        assert!(sdk.raw_frame_sink.is_none());
    }

    #[test]
    fn safe_response_headers_keep_only_request_id_rate_limit_and_retry_headers() {
        let headers = genai::Headers::from([
            ("X-Request-Id", "req-1"),
            ("x-ratelimit-remaining-requests", "99"),
            ("Retry-After", "2"),
            ("Authorization", "Bearer secret-token"),
            ("Set-Cookie", "session=secret-cookie"),
            ("X-Api-Key", "secret-key"),
            ("content-type", "application/json"),
        ]);
        let safe: BTreeMap<String, String> = GenaiBridge::safe_response_headers(Some(&headers))
            .into_iter()
            .collect();
        let expected = BTreeMap::from([
            ("Retry-After".to_owned(), "2".to_owned()),
            ("X-Request-Id".to_owned(), "req-1".to_owned()),
            ("x-ratelimit-remaining-requests".to_owned(), "99".to_owned()),
        ]);
        assert_eq!(safe, expected);
        assert_eq!(
            GenaiBridge::safe_response_headers(None),
            Vec::<(String, String)>::new()
        );
    }

    #[test]
    fn versioned_replay_state_roundtrips_and_tolerates_unknown_envelope_fields() {
        let resolved = test_resolved();
        let sdk_content = SdkMessageContent::from_parts(vec![
            SdkContentPart::ThoughtSignature("sig-xyz-789".to_owned()),
            SdkContentPart::from_text("hello"),
        ]);
        let mut msg = GenaiBridge::assistant_message_from_sdk(
            sdk_content,
            Some("thinking".to_owned()),
            &resolved.provider_id,
            &resolved.model_id,
            vec![ContentPart::Text("hello".to_owned())],
            None,
        )
        .expect("assistant message");

        let meta = msg.provider_meta.as_mut().expect("provider meta");
        let replay = meta.replay_state.as_mut().expect("replay state");
        assert_eq!(replay["schema_version"], REPLAY_STATE_SCHEMA_VERSION);
        assert_eq!(replay["sdk"], REPLAY_STATE_SDK_TAG);
        // Unknown envelope extension field must be tolerated.
        replay
            .as_object_mut()
            .expect("object")
            .insert("future_extension".to_owned(), json!(true));

        let replayed = GenaiBridge::message_to_sdk(&resolved, &msg).expect("replay v1");
        assert_eq!(replayed.len(), 1);
        let serialized = serde_json::to_string(&replayed[0]).expect("serialize replayed");
        assert!(serialized.contains("sig-xyz-789"), "{serialized}");
    }

    #[test]
    fn legacy_unversioned_replay_state_still_replays() {
        let resolved = test_resolved();
        let legacy_sdk = SdkChatMessage::assistant(SdkMessageContent::from_parts(vec![
            SdkContentPart::ThoughtSignature("legacy-sig-42".to_owned()),
            SdkContentPart::from_text("legacy reply"),
        ]));
        let legacy_value = serde_json::to_value(&legacy_sdk).expect("legacy json");
        let msg = Message {
            role: Role::Assistant,
            parts: vec![ContentPart::Text("legacy reply".to_owned())],
            provider_meta: Some(ProviderMeta {
                provider: resolved.provider_id.as_str().to_owned(),
                model: Some(resolved.model_id.as_str().to_owned()),
                replay_state: Some(legacy_value),
            }),
            usage: None,
            turn_id: None,
        };

        let replayed = GenaiBridge::message_to_sdk(&resolved, &msg).expect("legacy replay");
        assert_eq!(replayed.len(), 1);
        let serialized = serde_json::to_string(&replayed[0]).expect("serialize");
        assert!(serialized.contains("legacy-sig-42"), "{serialized}");
    }

    #[test]
    fn incompatible_or_malformed_replay_state_falls_back_to_domain_parts_without_mutating_meta() {
        let resolved = test_resolved();
        let bad_states = vec![
            json!({ "schema_version": 99, "sdk": "genai-0.8", "message": {} }),
            json!({ "schema_version": 1, "sdk": "genai-9.0", "message": {} }),
            json!({ "schema_version": 1, "sdk": "genai-0.8" }),
            json!({ "schema_version": "bad", "sdk": "genai-0.8", "message": {} }),
            json!({ "schema_version": 1, "sdk": "genai-0.8", "message": "not-an-object" }),
            json!("corrupted-legacy-string"),
            json!({}),
        ];

        for bad_state in bad_states {
            let msg = Message {
                role: Role::Assistant,
                parts: vec![
                    ContentPart::Text("fallback text".to_owned()),
                    ContentPart::ToolCall(ToolCall {
                        call_id: "call-1".to_owned(),
                        name: "read".to_owned(),
                        arguments: json!({ "file_path": "README.md" }),
                    }),
                ],
                provider_meta: Some(ProviderMeta {
                    provider: resolved.provider_id.as_str().to_owned(),
                    model: Some(resolved.model_id.as_str().to_owned()),
                    replay_state: Some(bad_state.clone()),
                }),
                usage: None,
                turn_id: None,
            };

            let reconstructed = GenaiBridge::message_to_sdk(&resolved, &msg)
                .expect("malformed replay_state must fall back cleanly");
            assert_eq!(reconstructed.len(), 1);
            let serialized = serde_json::to_string(&reconstructed[0]).expect("serialize");
            assert!(serialized.contains("fallback text"), "{serialized}");
            assert!(serialized.contains("call-1"), "{serialized}");
            // Original replay_state on the domain message must remain untouched.
            assert_eq!(
                msg.provider_meta
                    .as_ref()
                    .and_then(|meta| meta.replay_state.as_ref()),
                Some(&bad_state)
            );
        }
    }

    #[test]
    fn build_chat_request_flushes_tool_images_after_contiguous_tool_responses() {
        let resolved = test_resolved();
        let img_call = ToolCall {
            call_id: "call-img".to_owned(),
            name: "read_image".to_owned(),
            arguments: json!({ "file_path": "uploads/shot.png" }),
        };
        let text_call = ToolCall {
            call_id: "call-txt".to_owned(),
            name: "read".to_owned(),
            arguments: json!({ "file_path": "README.md" }),
        };
        let request = ModelRequest {
            model: crate::ModelRef::new(resolved.provider_id.clone(), resolved.model_id.clone()),
            system: None,
            messages: vec![
                Message::user("inspect both"),
                Message::assistant(vec![
                    ContentPart::ToolCall(img_call.clone()),
                    ContentPart::ToolCall(text_call.clone()),
                ]),
                Message::tool_result_with_images(
                    &img_call,
                    "Loaded image uploads/shot.png",
                    false,
                    vec![png_image()],
                ),
                Message::tool_result(&text_call, "hello", false),
            ],
            tools: Vec::new(),
            options: ModelOptions::default(),
        };

        let chat = GenaiBridge::build_chat_request(&resolved, &request)
            .expect("tool images should convert cleanly");
        // Expected order: User, Assistant, Tool(call-img), Tool(call-txt), User(image)
        assert_eq!(chat.messages.len(), 5);
        assert_eq!(chat.messages[2].role, genai::chat::ChatRole::Tool);
        assert_eq!(chat.messages[3].role, genai::chat::ChatRole::Tool);
        assert_eq!(chat.messages[4].role, genai::chat::ChatRole::User);
        assert_eq!(chat.messages[4].content.binaries().len(), 1);
    }
}
