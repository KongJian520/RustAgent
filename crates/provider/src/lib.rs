//! GenAI-backed model provider adapter for `harness-core`.

mod config;
mod diagnostic;
mod discovery;
mod error;
mod genai_bridge;
mod genai_provider;
mod provider;
mod registry;
mod resolved_model;

pub use config::{ProviderConfigStore, ProviderSnapshot};
pub use diagnostic::{ProviderDiagnostic, ProviderDiagnosticKind};
pub use discovery::{DiscoveredModel, discover_models};
pub use error::{ProviderError, ProviderInitError, ProviderStoreError};
pub use genai_provider::GenaiProvider;
pub use provider::{Modality, ModelDescriptor, Provider, ProviderProtocol};
pub use registry::ProviderRegistry;
pub use resolved_model::ResolvedModel;
