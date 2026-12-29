//! Dynamic provider fragment store.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{Hash as _, Hasher as _};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::agent::ContextBudget;
use crate::model::ModelRef;
use crate::{CredentialId, ProviderId};
use tempfile::Builder as TempFileBuilder;

use super::fragment::ProviderFragment;
use super::snapshot::ProviderSnapshot;
use crate::provider::diagnostic::{ProviderDiagnostic, ProviderDiagnosticKind};
use crate::provider::error::{ProviderError, ProviderStoreError};
use crate::provider::{Modality, Provider};

/// Runtime store backed by a directory of `*.toml` provider fragments.
pub struct ProviderConfigStore {
    dir: PathBuf,
    state: Mutex<StoreState>,
}

struct StoreState {
    snapshot: Arc<ProviderSnapshot>,
    files: BTreeMap<PathBuf, CachedFile>,
}

#[derive(Debug, Clone)]
struct CachedFile {
    fingerprint: ContentFingerprint,
    parsed: ParsedFragment,
    last_good: Option<Provider>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentFingerprint {
    len: usize,
    hash: u64,
}

impl ContentFingerprint {
    fn of_str(text: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        Self {
            len: text.len(),
            hash: hasher.finish(),
        }
    }
}

#[derive(Debug, Clone)]
enum ParsedFragment {
    Valid(Provider),
    Invalid(ProviderDiagnosticKind),
}

struct PendingFile {
    path: PathBuf,
    candidate: Provider,
}

impl ProviderConfigStore {
    /// Creates a store rooted at a provider fragment directory.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            state: Mutex::new(StoreState {
                snapshot: Arc::new(ProviderSnapshot::default()),
                files: BTreeMap::new(),
            }),
        }
    }

    /// Returns the provider directory path.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.dir
    }

    /// Resolves the configured [`ContextBudget`] for `model`, returning `None`
    /// when the model has no configured `context_window`.
    #[must_use]
    pub fn resolve_context_budget(&self, model: &ModelRef) -> Option<ContextBudget> {
        let snapshot = self.snapshot().ok()?;
        let provider = snapshot.providers.get(&model.provider_id)?;
        let descriptor = provider
            .models
            .iter()
            .find(|candidate| candidate.id == model.model_id)?;
        let context_window = descriptor.context_window?;
        Some(ContextBudget::new(
            context_window,
            descriptor.max_output_tokens,
        ))
    }

    /// Reports whether the configured model advertises image input support.
    ///
    /// Returns `None` when the provider/model is unknown or the model does not
    /// declare input modalities; callers should treat that as unknown rather
    /// than unsupported.
    #[must_use]
    pub fn model_supports_images(&self, model: &ModelRef) -> Option<bool> {
        let snapshot = self.snapshot().ok()?;
        let provider = snapshot.providers.get(&model.provider_id)?;
        let descriptor = provider
            .models
            .iter()
            .find(|candidate| candidate.id == model.model_id)?;
        let modalities = descriptor.input_modalities.as_ref()?;
        Some(modalities.contains(&Modality::Image))
    }

    /// Returns the current provider snapshot, refreshing changed fragments.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderStoreError`] when the provider directory itself
    /// cannot be read or the internal cache lock is poisoned.
    pub fn snapshot(&self) -> Result<Arc<ProviderSnapshot>, ProviderStoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProviderStoreError::LockPoisoned)?;
        self.refresh_locked(&mut state)
    }

    /// Creates a new provider fragment.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError`] when the provider already exists, is invalid,
    /// conflicts with another provider's credential binding, or cannot be
    /// written.
    pub fn create(&self, provider: Provider) -> Result<Provider, ProviderError> {
        let mut state = self.lock_state()?;
        let snapshot = self
            .refresh_locked(&mut state)
            .map_err(ProviderError::from)?;
        let provider = provider.normalize();
        provider.validate()?;
        let path = self.path_for(&provider.id);
        if snapshot.providers.contains_key(&provider.id) || path.exists() {
            return Err(ProviderError::AlreadyExists(provider.id));
        }
        Self::ensure_credential_available(&snapshot, &provider, None)?;
        self.write_provider_file(&provider)?;
        self.refresh_locked(&mut state)
            .map_err(ProviderError::from)?;
        Ok(provider)
    }

    /// Updates an existing provider fragment.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError`] when the provider does not exist, is invalid,
    /// conflicts with another provider's credential binding, or cannot be
    /// written.
    pub fn update(&self, provider: Provider) -> Result<Provider, ProviderError> {
        let mut state = self.lock_state()?;
        let snapshot = self
            .refresh_locked(&mut state)
            .map_err(ProviderError::from)?;
        let provider = provider.normalize();
        provider.validate()?;
        let path = self.path_for(&provider.id);
        if !path.exists() {
            return Err(ProviderError::NotFound(provider.id));
        }
        Self::ensure_credential_available(&snapshot, &provider, Some(&provider.id))?;
        self.write_provider_file(&provider)?;
        self.refresh_locked(&mut state)
            .map_err(ProviderError::from)?;
        Ok(provider)
    }

    /// Deletes a provider fragment without deleting its credential.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError`] when the provider does not exist or the file
    /// cannot be removed.
    pub fn delete(&self, provider_id: &ProviderId) -> Result<(), ProviderError> {
        let mut state = self.lock_state()?;
        self.refresh_locked(&mut state)
            .map_err(ProviderError::from)?;
        let path = self.path_for(provider_id);
        if !path.exists() {
            return Err(ProviderError::NotFound(provider_id.clone()));
        }
        fs::remove_file(&path).map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        self.refresh_locked(&mut state)
            .map_err(ProviderError::from)?;
        Ok(())
    }

    fn lock_state(&self) -> Result<MutexGuard<'_, StoreState>, ProviderError> {
        self.state
            .lock()
            .map_err(|_| ProviderError::StoreIo("provider store lock poisoned".to_owned()))
    }

    fn path_for(&self, provider_id: &ProviderId) -> PathBuf {
        self.dir.join(format!("{provider_id}.toml"))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single-pass snapshot assembly includes per-fragment fallback and cross-provider conflict resolution"
    )]
    fn refresh_locked(
        &self,
        state: &mut StoreState,
    ) -> Result<Arc<ProviderSnapshot>, ProviderStoreError> {
        let previous = Arc::clone(&state.snapshot);
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if state.files.is_empty()
                    && previous.providers.is_empty()
                    && previous.diagnostics.is_empty()
                {
                    return Ok(previous);
                }
                state.files.clear();
                let snapshot = Arc::new(ProviderSnapshot::default());
                state.snapshot = Arc::clone(&snapshot);
                return Ok(snapshot);
            }
            Err(error) => {
                return Err(ProviderStoreError::DirectoryRead {
                    path: self.dir.clone(),
                    message: error.to_string(),
                });
            }
        };

        let mut seen = BTreeSet::new();
        let mut diagnostics = Vec::new();
        let mut pending = BTreeMap::new();
        let mut changed = false;

        for entry_result in entries {
            let entry = entry_result.map_err(|error| ProviderStoreError::DirectoryRead {
                path: self.dir.clone(),
                message: error.to_string(),
            })?;
            let path = entry.path();
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                changed = true;
                diagnostics.push(Self::diagnostic(
                    None,
                    path,
                    ProviderDiagnosticKind::InvalidProviderId,
                    false,
                ));
                continue;
            };
            let Some(stem) = file_name.strip_suffix(".toml") else {
                continue;
            };
            let Ok(provider_id) = ProviderId::new(stem) else {
                changed = true;
                diagnostics.push(Self::diagnostic(
                    None,
                    path,
                    ProviderDiagnosticKind::InvalidProviderId,
                    false,
                ));
                continue;
            };
            seen.insert(path.clone());

            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    changed = true;
                    continue;
                }
                Err(error) => {
                    changed = true;
                    let last_good = state
                        .files
                        .get(&path)
                        .and_then(|cached| cached.last_good.clone())
                        .or_else(|| previous.providers.get(&provider_id).cloned());
                    diagnostics.push(Self::diagnostic(
                        Some(provider_id.clone()),
                        path.clone(),
                        ProviderDiagnosticKind::ReadFailed(error.to_string()),
                        last_good.is_some(),
                    ));
                    if let Some(candidate) = last_good {
                        pending.insert(provider_id, PendingFile { path, candidate });
                    }
                    continue;
                }
            };
            let fingerprint = ContentFingerprint::of_str(&text);
            let cached = state
                .files
                .get(&path)
                .filter(|cached| cached.fingerprint == fingerprint);

            let (parsed, last_good) = if let Some(cached) = cached {
                (cached.parsed.clone(), cached.last_good.clone())
            } else {
                changed = true;
                let last_good = state
                    .files
                    .get(&path)
                    .and_then(|cached| cached.last_good.clone())
                    .or_else(|| previous.providers.get(&provider_id).cloned());
                (Self::parse_fragment(provider_id.clone(), &text), last_good)
            };

            let candidate = match &parsed {
                ParsedFragment::Valid(provider) => Some(provider.clone()),
                ParsedFragment::Invalid(kind) => {
                    diagnostics.push(Self::diagnostic(
                        Some(provider_id.clone()),
                        path.clone(),
                        kind.clone(),
                        last_good.is_some(),
                    ));
                    last_good.clone()
                }
            };
            state.files.insert(
                path.clone(),
                CachedFile {
                    fingerprint,
                    parsed,
                    last_good,
                },
            );
            if let Some(candidate) = candidate {
                pending.insert(provider_id, PendingFile { path, candidate });
            }
        }
        let previous_file_count = state.files.len();
        state.files.retain(|path, _| seen.contains(path));
        if state.files.len() != previous_file_count {
            changed = true;
        }
        if !changed && diagnostics.is_empty() && previous.diagnostics.is_empty() {
            return Ok(previous);
        }

        let mut credential_groups: BTreeMap<CredentialId, Vec<ProviderId>> = BTreeMap::new();
        for (provider_id, pending_file) in &pending {
            if let Some(credential_id) = &pending_file.candidate.credential_id {
                credential_groups
                    .entry(credential_id.clone())
                    .or_default()
                    .push(provider_id.clone());
            }
        }

        let mut rejected: BTreeMap<ProviderId, Option<Provider>> = BTreeMap::new();
        for (credential_id, ids) in &credential_groups {
            if ids.len() < 2 {
                continue;
            }
            let previous_owner = ids
                .iter()
                .filter(|provider_id| {
                    previous
                        .providers
                        .get(*provider_id)
                        .and_then(|provider| provider.credential_id.as_ref())
                        == Some(credential_id)
                })
                .min()
                .cloned();
            let winner = previous_owner
                .or_else(|| ids.iter().min().cloned())
                .expect("credential conflict group is non-empty");
            for provider_id in ids {
                if provider_id == &winner {
                    continue;
                }
                let Some(pending_file) = pending.get(provider_id) else {
                    continue;
                };
                let last_good = state
                    .files
                    .get(&pending_file.path)
                    .and_then(|cached| cached.last_good.clone())
                    .or_else(|| previous.providers.get(provider_id).cloned());
                diagnostics.push(Self::diagnostic(
                    Some(provider_id.clone()),
                    pending_file.path.clone(),
                    ProviderDiagnosticKind::CredentialConflict {
                        credential_id: credential_id.clone(),
                        providers: ids.clone(),
                    },
                    last_good.is_some(),
                ));
                rejected.insert(provider_id.clone(), last_good);
            }
        }

        let mut providers = BTreeMap::new();
        for (provider_id, pending_file) in &pending {
            if let Some(fallback) = rejected.get(provider_id) {
                if let Some(provider) = fallback {
                    providers.insert(provider_id.clone(), provider.clone());
                }
                continue;
            }
            providers.insert(provider_id.clone(), pending_file.candidate.clone());
            if let Some(cached) = state.files.get_mut(&pending_file.path)
                && matches!(cached.parsed, ParsedFragment::Valid(_))
            {
                cached.last_good = Some(pending_file.candidate.clone());
            }
        }

        diagnostics.sort_by(|left, right| left.path.cmp(&right.path));
        let snapshot = Arc::new(ProviderSnapshot {
            providers,
            diagnostics,
        });
        state.snapshot = Arc::clone(&snapshot);
        Ok(snapshot)
    }

    fn parse_fragment(provider_id: ProviderId, text: &str) -> ParsedFragment {
        let Ok(fragment) = toml::from_str::<ProviderFragment>(text) else {
            return ParsedFragment::Invalid(ProviderDiagnosticKind::InvalidToml);
        };
        match fragment.into_provider(provider_id) {
            Ok(provider) => ParsedFragment::Valid(provider),
            Err(error) => ParsedFragment::Invalid(match error {
                ProviderError::UnsupportedVersion(version) => {
                    ProviderDiagnosticKind::UnsupportedVersion(version)
                }
                ProviderError::InvalidConfiguration(message)
                | ProviderError::InvalidId(message) => {
                    ProviderDiagnosticKind::InvalidConfiguration(message)
                }
                other => ProviderDiagnosticKind::InvalidConfiguration(other.to_string()),
            }),
        }
    }

    const fn diagnostic(
        provider_id: Option<ProviderId>,
        path: PathBuf,
        kind: ProviderDiagnosticKind,
        using_last_good: bool,
    ) -> ProviderDiagnostic {
        ProviderDiagnostic {
            provider_id,
            path,
            kind,
            using_last_good,
        }
    }

    fn ensure_credential_available(
        snapshot: &ProviderSnapshot,
        provider: &Provider,
        current_id: Option<&ProviderId>,
    ) -> Result<(), ProviderError> {
        let Some(credential_id) = &provider.credential_id else {
            return Ok(());
        };
        if let Some(existing) = snapshot.providers.values().find(|existing| {
            Some(&existing.id) != current_id
                && existing.credential_id.as_ref() == Some(credential_id)
        }) {
            return Err(ProviderError::CredentialConflict {
                credential_id: credential_id.clone(),
                providers: vec![existing.id.clone(), provider.id.clone()],
            });
        }
        Ok(())
    }

    fn write_provider_file(&self, provider: &Provider) -> Result<(), ProviderError> {
        let fragment = ProviderFragment::from_provider(provider);
        let text = toml::to_string_pretty(&fragment)
            .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
        fs::create_dir_all(&self.dir).map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        let path = self.path_for(&provider.id);
        let mut temporary = TempFileBuilder::new()
            .prefix(".provider-")
            .suffix(".tmp")
            .tempfile_in(&self.dir)
            .map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        temporary
            .write_all(text.as_bytes())
            .map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        temporary
            .flush()
            .map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        temporary
            .persist(&path)
            .map_err(|error| ProviderError::StoreIo(error.to_string()))?;
        Self::sync_directory(&self.dir);
        Ok(())
    }

    #[cfg(unix)]
    fn sync_directory(dir: &Path) {
        use std::fs::File;

        if let Ok(directory) = File::open(dir) {
            let _ = directory.sync_all();
        }
    }

    #[cfg(not(unix))]
    fn sync_directory(_dir: &Path) {}
}
