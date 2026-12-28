//! Immutable snapshot of loaded providers and diagnostics.

use std::collections::BTreeMap;

use crate::ProviderId;

use crate::provider::Provider;
use crate::provider::diagnostic::ProviderDiagnostic;

/// A point-in-time view of all active providers.
#[derive(Debug, Clone, Default)]
pub struct ProviderSnapshot {
    /// Active providers, keyed by id.
    pub providers: BTreeMap<ProviderId, Provider>,
    /// Diagnostics for invalid or conflicting fragments.
    pub diagnostics: Vec<ProviderDiagnostic>,
}
