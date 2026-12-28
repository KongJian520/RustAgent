//! Shared application state construction.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use harness_core::{
    Agent, AgentContext, CredentialStore, CurrentTimeTool, ReActExecutor, SessionStore,
    ToolRegistry,
};
use harness_provider::{GenaiProvider, ProviderConfigStore, ProviderRegistry};

use crate::config::Config;
use crate::credentials::FileCredentialStore;
use crate::sessions::{EventHub, MemorySessionStore, SessionRuntime, SqliteSessionStore};

/// Shared HTTP application state.
#[derive(Clone)]
pub struct AppState {
    pub(crate) agent: Agent,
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
        let sessions = Arc::new(SessionRuntime::new(
            agent.clone(),
            store,
            EventHub::default(),
        ));
        Self::with_sessions(agent, providers, credentials, sessions)
    }

    /// Creates application state with an explicit [`SessionRuntime`].
    #[must_use]
    pub fn with_sessions(
        agent: Agent,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
        sessions: Arc<SessionRuntime>,
    ) -> Self {
        Self {
            agent,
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
        let credentials: Arc<dyn CredentialStore> = Arc::new(
            FileCredentialStore::open(credentials_config.path)
                .context("failed to open credential store")?,
        );
        let providers = Arc::new(ProviderConfigStore::new(providers_dir));
        let registry = Arc::new(ProviderRegistry::new(
            Arc::clone(&providers),
            Arc::clone(&credentials),
        ));
        let model = GenaiProvider::new(registry).context("failed to build provider client")?;
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(CurrentTimeTool));

        let context = Arc::new(AgentContext {
            model: Arc::new(model),
            tools: Arc::new(tools),
            system_prompt: agent_config.system_prompt.map(Arc::from),
            model_options: agent_config.model_options,
        });
        let executor = ReActExecutor::new(agent_config.max_steps);
        let agent = Agent::new(context, Arc::new(executor));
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
        let sessions = Arc::new(SessionRuntime::new(
            agent.clone(),
            store,
            EventHub::default(),
        ));
        Ok(Self::with_sessions(agent, providers, credentials, sessions))
    }
}
