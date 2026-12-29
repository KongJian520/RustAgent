//! Shared application state construction.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use harness_core::compaction::ModelCompactor;
use harness_core::credential::FileCredentialStore;
use harness_core::presets::PresetRegistry;
use harness_core::provider::{GenaiProvider, ProviderConfigStore, ProviderRegistry};
use harness_core::sessions::{EventHub, MemorySessionStore, SessionRuntime, SqliteSessionStore};
use harness_core::title::ModelTitleGenerator;
use harness_core::{Agent, ChatModel, CredentialStore, PresetId, SessionStore, WorkspaceRoot};

use crate::config::Config;
use crate::session_workspace::SessionWorkspaces;

/// Shared HTTP application state.
#[derive(Clone)]
pub struct AppState {
    pub(crate) agent: Agent,
    pub(crate) presets: Arc<PresetRegistry>,
    pub(crate) providers: Arc<ProviderConfigStore>,
    pub(crate) credentials: Arc<dyn CredentialStore>,
    pub(crate) sessions: Arc<SessionRuntime>,
    pub(crate) workspaces: SessionWorkspaces,
}

impl AppState {
    /// Stops all live session actors, cancelling active turns and failing
    /// queued turns.
    pub async fn shutdown(&self) {
        self.sessions.shutdown().await;
    }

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
        Self::with_workspaces(
            agent,
            presets,
            providers,
            credentials,
            sessions,
            SessionWorkspaces::ephemeral(),
        )
    }

    /// Overrides the base directory used for per-session managed workspaces.
    #[must_use]
    pub fn with_workspaces_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspaces = SessionWorkspaces::new(dir);
        self
    }

    fn with_workspaces(
        agent: Agent,
        presets: Arc<PresetRegistry>,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
        sessions: Arc<SessionRuntime>,
        workspaces: SessionWorkspaces,
    ) -> Self {
        Self {
            agent,
            presets,
            providers,
            credentials,
            sessions,
            workspaces,
        }
    }

    /// Builds application state from validated configuration using SQLite
    /// session persistence.
    ///
    /// # Errors
    ///
    /// Returns an error when the credentials document is invalid, the
    /// provider client cannot be built, the preset store cannot be loaded, or
    /// the SQLite session store cannot be opened.
    pub async fn from_config(config: Config) -> Result<Self> {
        let credentials_config = config.credentials;
        let providers_dir = config.providers_dir;
        let presets_path = config.presets_path;
        let session_config = config.session;
        let agent_config = config.agent;
        let compaction_config = config.compaction;
        let workspace_root = WorkspaceRoot::resolve(&agent_config.workspace_root)
            .context("invalid `agent.workspace_root`")?
            .into_path();
        let turn_timeout = agent_config.turn_timeout;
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
        let generate_titles = agent_config.generate_titles;
        let presets = Arc::new(
            PresetRegistry::new(
                Arc::clone(&model),
                agent_config.model_options,
                agent_config.system_prompt,
                agent_config.max_steps,
            )
            .with_store_path(&presets_path)
            .with_context(|| format!("failed to load preset store `{}`", presets_path.display()))?,
        );
        let agent = presets
            .agent_for(&PresetId::default())
            .context("standard preset must be registered")?;
        let store: Arc<dyn SessionStore> = Arc::new(
            SqliteSessionStore::open_with_legacy_workspace(
                &session_config.database_path,
                &workspace_root,
            )
            .await
            .with_context(|| {
                format!(
                    "failed to open session database `{}`",
                    session_config.database_path.display()
                )
            })?,
        );
        let mut sessions =
            SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
                .with_providers(Arc::clone(&providers))
                .with_compactor(compactor)
                .with_compaction_config(compaction_config)
                .with_turn_timeout(turn_timeout);
        if generate_titles {
            sessions = sessions.with_title_generator(Arc::new(ModelTitleGenerator::new(model)));
        }
        let sessions = Arc::new(sessions);
        let workspaces = SessionWorkspaces::new(session_config.resolved_workspaces_dir());
        Ok(Self::with_workspaces(
            agent,
            presets,
            providers,
            credentials,
            sessions,
            workspaces,
        ))
    }
}
