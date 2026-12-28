//! Shared application state construction.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use harness_core::compaction::ModelCompactor;
use harness_core::provider::{GenaiProvider, ProviderConfigStore, ProviderRegistry};
use harness_core::{
    Agent, ChatModel, ContextBudget, CredentialStore, ModelRef, PresetId, SessionStore,
};

use crate::config::Config;
use crate::credentials::FileCredentialStore;
use crate::presets::PresetRegistry;
use crate::sessions::{EventHub, MemorySessionStore, SessionRuntime, SqliteSessionStore};

/// Shared HTTP application state.
#[derive(Clone)]
pub struct AppState {
    pub(crate) agent: Agent,
    pub(crate) presets: Arc<PresetRegistry>,
    pub(crate) providers: Arc<ProviderConfigStore>,
    pub(crate) credentials: Arc<dyn CredentialStore>,
    pub(crate) sessions: Arc<SessionRuntime>,
}

impl AppState {
    /// Creates application state from a configured agent, provider store, and
    /// credential store, backed by a default in-memory [`SessionRuntime`].
    #[must_use]
    pub fn new(
        agent: Agent,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
    ) -> Self {
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let presets = Arc::new(PresetRegistry::single_standard(agent.clone()));
        let sessions = Arc::new(
            SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
                .with_providers(Arc::clone(&providers)),
        );
        Self::with_presets(agent, presets, providers, credentials, sessions)
    }

    /// Creates application state with an explicit [`SessionRuntime`].
    ///
    /// The supplied agent is wrapped as the sole `standard` preset.
    #[must_use]
    pub fn with_sessions(
        agent: Agent,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
        sessions: Arc<SessionRuntime>,
    ) -> Self {
        let presets = Arc::new(PresetRegistry::single_standard(agent.clone()));
        Self::with_presets(agent, presets, providers, credentials, sessions)
    }

    /// Creates application state with an explicit preset registry and
    /// [`SessionRuntime`].
    #[must_use]
    pub fn with_presets(
        agent: Agent,
        presets: Arc<PresetRegistry>,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
        sessions: Arc<SessionRuntime>,
    ) -> Self {
        Self {
            agent,
            presets,
            providers,
            credentials,
            sessions,
        }
    }

    /// Builds application state from validated configuration using SQLite
    /// session persistence.
    ///
    /// # Errors
    ///
    /// Returns an error when the credentials document is invalid, the
    /// provider client cannot be built, or the SQLite session store cannot be
    /// opened.
    pub async fn from_config(config: Config) -> Result<Self> {
        let credentials_config = config.credentials;
        let providers_dir = config.providers_dir;
        let session_config = config.session;
        let agent_config = config.agent;
        let compaction_config = config.compaction;
        let credentials: Arc<dyn CredentialStore> = Arc::new(
            FileCredentialStore::open(credentials_config.path)
                .context("failed to open credential store")?,
        );
        let providers = Arc::new(ProviderConfigStore::new(providers_dir));
        let registry = Arc::new(ProviderRegistry::new(
            Arc::clone(&providers),
            Arc::clone(&credentials),
        ));
        let model: Arc<dyn ChatModel> =
            Arc::new(GenaiProvider::new(registry).context("failed to build provider client")?);
        let compactor: Arc<dyn harness_core::compaction::ConversationCompactor> =
            Arc::new(ModelCompactor::new(Arc::clone(&model)));
        let presets = Arc::new(PresetRegistry::new(
            model,
            agent_config.workspace_root,
            agent_config.model_options,
            agent_config.system_prompt,
            agent_config.max_steps,
        ));
        let agent = presets
            .agent_for(&PresetId::default())
            .context("standard preset must be registered")?;
        let store: Arc<dyn SessionStore> = Arc::new(
            SqliteSessionStore::open(&session_config.database_path)
                .await
                .with_context(|| {
                    format!(
                        "failed to open session database `{}`",
                        session_config.database_path.display()
                    )
                })?,
        );
        let sessions = Arc::new(
            SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
                .with_providers(Arc::clone(&providers))
                .with_compactor(compactor)
                .with_compaction_config(compaction_config),
        );
        Ok(Self::with_presets(
            agent,
            presets,
            providers,
            credentials,
            sessions,
        ))
    }

    /// Resolves the configured [`ContextBudget`] for `model` from the provider
    /// snapshot, returning `None` when the model has no configured `context_window`.
    pub(crate) fn resolve_context_budget(
        providers: &ProviderConfigStore,
        model: &ModelRef,
    ) -> Option<ContextBudget> {
        let snapshot = providers.snapshot().ok()?;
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
}
