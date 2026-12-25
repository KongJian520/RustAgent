//! Write-only credential store capability seam.
//!
//! Keeps secret values out of declarative [`harness_kernel::ProfileDocument`] files:
//! profile entries carry only a key reference (such as `DEEPSEEK_API_KEY`), while a
//! [`CredentialStore`] plugin resolves secrets dynamically per request and exposes only
//! redacted [`CredentialInfo`] descriptors to UIs.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;

/// Origin of a resolved credential reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredentialSource {
    /// Stored explicitly in the managed credential store (highest priority).
    Store,
    /// Supplied by the process environment as a fallback.
    Env,
    /// Neither store nor environment supplies a non-empty value.
    None,
}

/// UI-safe, write-only descriptor of a credential reference (never contains raw secret text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialInfo {
    /// Credential reference name (e.g. `DEEPSEEK_API_KEY`).
    pub key_ref: String,
    /// Whether a non-empty secret is currently resolvable.
    pub configured: bool,
    /// Where the active secret comes from.
    pub source: CredentialSource,
    /// Redacted preview for managed-store keys (omitted for env fallbacks or absent keys).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masked_preview: Option<String>,
    /// Whether this store supports mutating this reference at runtime.
    pub writable: bool,
}

/// Produces a redacted preview of a secret value without revealing the secret body.
///
/// Preserves the prefix before the first `-`/`_` plus up to 5 leading and 4 trailing
/// Unicode scalar values only when at least 8 middle characters remain hidden; otherwise
/// masks the entire value.
#[must_use]
pub fn mask_secret_preview(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let sep_idx = chars
        .iter()
        .position(|&c| c == '-' || c == '_')
        .map(|i| i + 1)
        .unwrap_or(0);
    let lead_end = sep_idx.saturating_add(5);
    let tail_len = 4;
    if chars.len() >= lead_end + tail_len + 8 {
        let head: String = chars[..lead_end].iter().collect();
        let tail: String = chars[chars.len() - tail_len..].iter().collect();
        format!("{head}••••••{tail}")
    } else {
        "••••••••".to_owned()
    }
}

/// Capability trait providing per-request secret resolution and write-only management.
pub trait CredentialStore: Send + Sync + 'static {
    /// Resolves the live secret value for `key_ref` (managed store takes precedence over env).
    fn resolve(&self, key_ref: &str) -> Option<String>;

    /// Returns a UI-safe, redacted descriptor for `key_ref` without exposing the secret.
    fn describe(&self, key_ref: &str) -> CredentialInfo;

    /// Persists a non-empty secret under `key_ref`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::InvalidInput`] for empty refs/secrets or storage I/O failures.
    fn set(&self, key_ref: &str, secret: &str) -> Result<(), ProtocolError>;

    /// Removes any managed-store override for `key_ref` (revealing env fallback if present).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError`] if persisting the removal fails.
    fn unset(&self, key_ref: &str) -> Result<(), ProtocolError>;

    /// Lists UI-safe descriptors for all references currently stored in the managed store.
    fn list_refs(&self) -> Vec<CredentialInfo>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_long_and_short_secrets_safely() {
        let long = "sk-1234567890abcdefghijklmnop";
        let masked = mask_secret_preview(long);
        assert!(masked.starts_with("sk-12345"));
        assert!(masked.ends_with("mnop"));
        assert!(masked.contains("••••••"));
        assert!(!masked.contains("67890abc"));

        assert_eq!(mask_secret_preview("short-key"), "••••••••");
    }
}
