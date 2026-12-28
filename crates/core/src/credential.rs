//! Provider-neutral credential resolution and storage contracts.

use std::fmt;

use async_trait::async_trait;
pub use secrecy::ExposeSecret;
pub use secrecy::SecretString;
use thiserror::Error;

mod file;
mod memory;

pub use file::FileCredentialStore;
pub use memory::MemoryCredentialStore;

/// A named credential reference.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CredentialId(String);

impl CredentialId {
    /// Creates a validated credential identifier.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError::InvalidId`] when the identifier is empty,
    /// too long, or contains characters outside ASCII letters, digits, `.`,
    /// `_`, and `-`.
    pub fn new(value: impl Into<String>) -> Result<Self, CredentialError> {
        let value = value.into();
        let value = value.trim();
        if value.is_empty() || value.len() > 128 {
            return Err(CredentialError::InvalidId(
                "credential id must contain 1..=128 characters".to_owned(),
            ));
        }
        if !value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        }) {
            return Err(CredentialError::InvalidId(
                "credential id may contain only ASCII letters, digits, `.`, `_`, and `-`"
                    .to_owned(),
            ));
        }
        Ok(Self(value.to_owned()))
    }

    /// Returns the credential identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CredentialId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Safe description of a credential without exposing its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialInfo {
    /// Whether the credential currently resolves to a non-empty value.
    pub configured: bool,
    /// Whether the store can overwrite this credential.
    pub writable: bool,
    /// Backend-specific source layer, when configured.
    pub source: Option<String>,
    /// Masked preview, when configured.
    pub masked: Option<String>,
}

/// Errors returned by credential storage backends.
#[derive(Debug, Error)]
pub enum CredentialError {
    /// The credential identifier is invalid.
    #[error("invalid credential id: {0}")]
    InvalidId(String),
    /// The backing store failed.
    #[error("credential store error: {0}")]
    Store(String),
}

/// Resolves, describes, and mutates named credentials.
#[async_trait]
pub trait CredentialStore: Send + Sync {
    /// Resolves the current value of a credential, if configured.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError`] when the backing store cannot be read.
    async fn resolve(&self, id: &CredentialId) -> Result<Option<SecretString>, CredentialError>;

    /// Stores a non-empty credential value.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError`] when the value is empty or the backing
    /// store cannot be written.
    async fn set(&self, id: &CredentialId, value: SecretString) -> Result<(), CredentialError>;

    /// Removes a credential value. Removing an absent credential is a no-op.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError`] when the backing store cannot be written.
    async fn unset(&self, id: &CredentialId) -> Result<(), CredentialError>;

    /// Describes a credential without returning its value.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError`] when the backing store cannot be read.
    async fn describe(&self, id: &CredentialId) -> Result<CredentialInfo, CredentialError>;
}

/// Masks a secret for display, retaining only a short prefix and suffix when
/// enough hidden characters remain.
#[must_use]
pub fn mask_secret(secret: &str) -> String {
    let characters: Vec<char> = secret.chars().collect();
    if characters.len() <= 8 {
        return "•".repeat(characters.len());
    }
    let prefix: String = characters.iter().take(4).collect();
    let suffix: String = characters
        .iter()
        .skip(characters.len().saturating_sub(4))
        .collect();
    format!("{prefix}…{suffix}")
}
