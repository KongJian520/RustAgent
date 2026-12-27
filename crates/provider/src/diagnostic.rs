//! Non-fatal provider fragment diagnostics.

use std::path::PathBuf;

use harness_core::{CredentialId, ProviderId};

/// A problem found while loading one provider fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDiagnostic {
    /// Provider identity, when the filename yields a valid id.
    pub provider_id: Option<ProviderId>,
    /// Fragment path.
    pub path: PathBuf,
    /// Problem category.
    pub kind: ProviderDiagnosticKind,
    /// Whether the previous valid provider snapshot is still active.
    pub using_last_good: bool,
}

/// Categories of non-fatal provider fragment problems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderDiagnosticKind {
    /// The filename stem is not a valid provider id.
    InvalidProviderId,
    /// The file is not valid TOML or has invalid fields.
    InvalidToml,
    /// The fragment version is not supported.
    UnsupportedVersion(u32),
    /// The fragment failed domain validation.
    InvalidConfiguration(String),
    /// The fragment could not be read.
    ReadFailed(String),
    /// A credential id is claimed by multiple providers.
    CredentialConflict {
        /// Conflicting credential id.
        credential_id: CredentialId,
        /// All providers in the conflict group.
        providers: Vec<ProviderId>,
    },
}
