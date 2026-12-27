//! Protocol router for model adapters.

use async_trait::async_trait;
use harness_core::{ModelError, ModelRequest, ModelStream};

use crate::adapters::OpenAiChatAdapter;
use crate::provider::ProviderProtocol;
use crate::resolved_model::ResolvedModel;

/// A protocol-specific model adapter.
#[async_trait]
pub trait ProtocolAdapter: Send + Sync {
    /// Streams one model call.
    async fn stream(
        &self,
        resolved: &ResolvedModel,
        request: ModelRequest,
    ) -> Result<ModelStream, ModelError>;
}

/// Selects a protocol adapter from a provider protocol.
pub struct ProtocolRouter {
    openai_chat: OpenAiChatAdapter,
}

impl ProtocolRouter {
    /// Creates a router with the `OpenAI` Chat adapter.
    #[must_use]
    pub const fn new(openai_chat: OpenAiChatAdapter) -> Self {
        Self { openai_chat }
    }

    /// Routes a provider protocol to its adapter.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::UnsupportedProtocol`] when no adapter is
    /// registered for the protocol.
    pub fn route(&self, protocol: ProviderProtocol) -> Result<&dyn ProtocolAdapter, ModelError> {
        match protocol {
            ProviderProtocol::OpenAiChat => Ok(&self.openai_chat),
            other => Err(ModelError::UnsupportedProtocol {
                protocol: other.as_str().to_owned(),
            }),
        }
    }
}
