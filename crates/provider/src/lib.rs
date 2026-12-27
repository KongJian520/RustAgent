//! GenAI-backed model provider adapter for `harness-core`.

mod adapters;
mod config;
mod diagnostic;
mod error;
mod provider;
mod registry;
mod resolved_model;
mod router;

pub use adapters::OpenAiChatAdapter;
pub use config::{ProviderConfigStore, ProviderSnapshot};
pub use diagnostic::{ProviderDiagnostic, ProviderDiagnosticKind};
pub use error::{ProviderError, ProviderInitError, ProviderStoreError};
pub use provider::{Modality, ModelDescriptor, Provider, ProviderProtocol};
pub use registry::ProviderRegistry;
pub use resolved_model::ResolvedModel;
pub use router::{ProtocolAdapter, ProtocolRouter};
