//! Provider management and configuration-store errors.

use std::path::PathBuf;

use harness_core::{CredentialId, ProviderId};
use thiserror::Error;

/// Errors returned by provider management operations.
#[derive(Debug, Error)]
pub enum ProviderError {
    /// The provider does not exist.
    #[error("provider not found: {0}")]
    NotFound(ProviderId),
    /// A provider with this identifier already exists.
    #[error("provider already exists: {0}")]
    AlreadyExists(ProviderId),
    /// The provider identifier is invalid.
    #[error("invalid provider id: {0}")]
    InvalidId(String),
    /// The provider configuration failed validation.
    #[error("invalid provider configuration: {0}")]
    InvalidConfiguration(String),
    /// The provider fragment uses an unsupported version.
    #[error("unsupported provider configuration version: {0}")]
    UnsupportedVersion(u32),
    /// A credential id is referenced by more than one provider.
    #[error("credential `{credential_id}` is already used by another provider: {providers:?}")]
    CredentialConflict {
        /// Credential identifier.
        credential_id: CredentialId,
        /// Providers involved in the conflict.
        providers: Vec<ProviderId>,
    },
    /// The provider has no credential binding.
    #[error("provider has no credential binding")]
    CredentialNotBound,
    /// Provider storage failed.
    #[error("provider storage I/O error: {0}")]
    StoreIo(String),
}

/// Errors returned while loading the provider directory.
#[derive(Debug, Error)]
pub enum ProviderStoreError {
    /// The provider directory could not be read.
    #[error("failed to read provider directory `{path}`: {message}")]
    DirectoryRead {
        /// Directory path.
        path: PathBuf,
        /// Underlying error message.
        message: String,
    },
    /// The internal cache lock was poisoned.
    #[error("provider config store lock poisoned")]
    LockPoisoned,
}

/// Errors returned while constructing a provider runtime component.
#[derive(Debug, Error)]
pub enum ProviderInitError {
    /// The underlying model transport client could not be created.
    #[error("failed to build model transport client: {0}")]
    Build(String),
}

impl From<ProviderStoreError> for ProviderError {
    fn from(error: ProviderStoreError) -> Self {
        Self::StoreIo(error.to_string())
    }
}
