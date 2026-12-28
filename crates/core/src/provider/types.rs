//! Provider domain model.

use std::fmt;
use std::str::FromStr;

use crate::{CredentialId, ModelId, ProviderId};
use serde::{Deserialize, Serialize};

use crate::provider::error::ProviderError;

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

impl FromStr for ProviderProtocol {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "openai_chat" => Ok(Self::OpenAiChat),
            "openai_responses" => Ok(Self::OpenAiResponses),
            "anthropic_messages" => Ok(Self::AnthropicMessages),
            "gemini_generate_content" => Ok(Self::GeminiGenerateContent),
            other => Err(format!("unsupported protocol `{other}`")),
        }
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

impl Modality {
    /// Returns the canonical snake-case modality name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
        }
    }
}

impl FromStr for Modality {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "text" => Ok(Self::Text),
            "image" => Ok(Self::Image),
            other => Err(format!("unsupported input modality `{other}`")),
        }
    }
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

impl Provider {
    /// Normalizes user-facing provider fields before validation or persistence.
    #[must_use]
    pub(crate) fn normalize(mut self) -> Self {
        self.name = self.name.trim().to_owned();
        for model in &mut self.models {
            model.name = model.name.trim().to_owned();
        }
        self
    }

    /// Validates provider fields, endpoint URL, model uniqueness, and default model.
    pub(crate) fn validate(&self) -> Result<(), ProviderError> {
        if self.name.trim().is_empty() {
            return Err(ProviderError::InvalidConfiguration(
                "`name` must not be empty".to_owned(),
            ));
        }
        let url = url::Url::parse(&self.base_url).map_err(|error| {
            ProviderError::InvalidConfiguration(format!("`base_url` is invalid: {error}"))
        })?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(ProviderError::InvalidConfiguration(
                "`base_url` must use http or https and include a host".to_owned(),
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ProviderError::InvalidConfiguration(
                "`base_url` must not contain embedded credentials".to_owned(),
            ));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(ProviderError::InvalidConfiguration(
                "`base_url` must not contain a query string or fragment".to_owned(),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for model in &self.models {
            if !seen.insert(model.id.clone()) {
                return Err(ProviderError::InvalidConfiguration(format!(
                    "duplicate model id `{}`",
                    model.id
                )));
            }
            if model.name.trim().is_empty() {
                return Err(ProviderError::InvalidConfiguration(format!(
                    "model `{}` name must not be empty",
                    model.id
                )));
            }
        }
        if let Some(default_model) = &self.default_model {
            let Some(model) = self.models.iter().find(|model| &model.id == default_model) else {
                return Err(ProviderError::InvalidConfiguration(format!(
                    "default model `{default_model}` is not configured"
                )));
            };
            if !model.enabled {
                return Err(ProviderError::InvalidConfiguration(format!(
                    "default model `{default_model}` must be enabled"
                )));
            }
        }
        Ok(())
    }
}
