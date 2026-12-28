//! Validated model-addressing identifiers.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

/// Error returned when a provider or model identifier is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct IdError(String);

impl IdError {
    pub(crate) fn from_message(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Stable identifier of a configured model provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProviderId(String);

impl ProviderId {
    /// Creates and validates a provider identifier.
    ///
    /// The accepted form is `[a-z0-9][a-z0-9_-]{0,63}`. It is safe to use as
    /// a provider filename stem.
    ///
    /// # Errors
    ///
    /// Returns [`IdError`] when the identifier does not match the required
    /// form.
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let value = value.into();
        let bytes = value.as_bytes();
        let valid = !bytes.is_empty()
            && bytes.len() <= 64
            && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
            && bytes[1..]
                .iter()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
        if !valid {
            return Err(IdError::new(
                "provider id must match ^[a-z0-9][a-z0-9_-]{0,63}$",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ProviderId {
    type Err = IdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Model identifier within a provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModelId(String);

impl ModelId {
    /// Creates and validates a model identifier.
    ///
    /// Model identifiers keep the syntax used by model providers, including
    /// characters such as `:` and `/`. They must be non-empty, at most 256
    /// bytes, free of control characters, and have no surrounding whitespace.
    ///
    /// # Errors
    ///
    /// Returns [`IdError`] when the identifier is invalid.
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let value = value.into();
        let valid = !value.is_empty()
            && value.len() <= 256
            && value.trim() == value
            && !value.chars().any(char::is_control);
        if !valid {
            return Err(IdError::new(
                "model id must be non-empty, at most 256 bytes, and contain no control characters or surrounding whitespace",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModelId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ModelId {
    type Err = IdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Fully qualified model address.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelRef {
    /// Provider that owns the model.
    pub provider_id: ProviderId,
    /// Model identifier within the provider.
    pub model_id: ModelId,
}

impl ModelRef {
    /// Creates a model reference.
    #[must_use]
    pub const fn new(provider_id: ProviderId, model_id: ModelId) -> Self {
        Self {
            provider_id,
            model_id,
        }
    }
}
