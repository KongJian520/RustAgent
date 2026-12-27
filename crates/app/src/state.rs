//! Shared application state construction.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use harness_core::{
    Agent, AgentContext, CredentialStore, CurrentTimeTool, ReActExecutor, ToolRegistry,
};
use harness_provider::{ProviderConfigStore, ProviderRegistry};

use crate::config::Config;
use crate::credentials::FileCredentialStore;

/// Shared HTTP application state.
#[derive(Clone)]
pub struct AppState {
    pub(crate) agent: Agent,
    #[expect(
        dead_code,
        reason = "shared with ProviderRegistry and read by provider management HTTP handlers in the next phase"
    )]
    pub(crate) providers: Arc<ProviderConfigStore>,
    pub(crate) credentials: Arc<dyn CredentialStore>,
}

impl AppState {
    /// Creates application state from a configured agent, provider store, and
    /// credential store.
    #[must_use]
    pub fn new(
        agent: Agent,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
    ) -> Self {
        Self {
            agent,
            providers,
            credentials,
        }
    }

    /// Builds application state from validated configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the credentials document is invalid or the
    /// provider cannot be built.
    pub fn from_config(config: Config) -> Result<Self> {
        let credentials_config = config.credentials;
        let providers_dir = config.providers_dir;
        let agent_config = config.agent;
        let credentials: Arc<dyn CredentialStore> = Arc::new(
            FileCredentialStore::open(credentials_config.path)
                .context("failed to open credential store")?,
        );
        let providers = Arc::new(ProviderConfigStore::new(providers_dir));
        let registry =
            ProviderRegistry::with_openai_chat(Arc::clone(&providers), Arc::clone(&credentials))
                .context("failed to build provider registry")?;
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(CurrentTimeTool));

        let context = Arc::new(AgentContext {
            model: Arc::new(registry),
            tools: Arc::new(tools),
            system_prompt: agent_config.system_prompt.map(Arc::from),
            model_options: agent_config.model_options,
        });
        let executor = ReActExecutor::new(agent_config.max_steps);
        let agent = Agent::new(context, Arc::new(executor));
        Ok(Self::new(agent, providers, credentials))
    }
}
