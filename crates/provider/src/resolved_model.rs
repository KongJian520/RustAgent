//! Fully resolved model call target.

use harness_core::{ModelId, ProviderId, SecretString};

use crate::provider::ProviderProtocol;

/// Owned snapshot of the data needed for one model call.
///
/// This type intentionally does not implement `Debug`; the resolved API key
/// must not be accidentally printed.
pub struct ResolvedModel {
    /// Provider identity used for replay metadata.
    pub provider_id: ProviderId,
    /// Model identity within the provider.
    pub model_id: ModelId,
    /// Protocol selected from the provider configuration.
    pub protocol: ProviderProtocol,
    /// Provider base URL snapshot.
    pub endpoint: String,
    /// Resolved API key. v1 requires authentication.
    pub api_key: SecretString,
}
