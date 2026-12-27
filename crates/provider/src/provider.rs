//! Provider domain model.

use std::fmt;

use harness_core::{CredentialId, ModelId, ProviderId};
use serde::{Deserialize, Serialize};

/// Protocol spoken by a provider endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderProtocol {
    /// `OpenAI` Chat Completions-compatible protocol.
    #[serde(rename = "openai_chat")]
    OpenAiChat,
    /// `OpenAI` Responses protocol.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    /// Anthropic Messages protocol.
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
    /// Gemini generateContent protocol.
    #[serde(rename = "gemini_generate_content")]
    GeminiGenerateContent,
}

impl ProviderProtocol {
    /// Returns the canonical protocol identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GeminiGenerateContent => "gemini_generate_content",
        }
    }
}

impl fmt::Display for ProviderProtocol {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Input modality supported by a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    /// Text input.
    Text,
    /// Image input.
    Image,
}

/// A model configured under a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDescriptor {
    /// Model identifier within the provider.
    pub id: ModelId,
    /// Display name.
    pub name: String,
    /// Whether the model may be selected for new requests.
    pub enabled: bool,
    /// Context window in tokens, when known.
    pub context_window: Option<u64>,
    /// Maximum output tokens, when known.
    pub max_output_tokens: Option<u64>,
    /// Supported input modalities, when known.
    pub input_modalities: Option<Vec<Modality>>,
}

/// A configured provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    /// Stable provider identifier.
    pub id: ProviderId,
    /// Display name.
    pub name: String,
    /// Protocol spoken by the endpoint.
    pub protocol: ProviderProtocol,
    /// Base URL of the provider endpoint.
    pub base_url: String,
    /// Optional credential binding.
    pub credential_id: Option<CredentialId>,
    /// Optional default model for UI selection.
    pub default_model: Option<ModelId>,
    /// Models configured for this provider.
    pub models: Vec<ModelDescriptor>,
}
