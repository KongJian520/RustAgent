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
use harness_core::{
    Agent, ApprovalBroker, ChatModel, CredentialStore, ExposeSecret as _, McpConfigStore,
    McpManager, PresetId, SecretString, SessionStore, SkillRegistry, ToolAuditStore,
    ToolPermissionStore, WebToolsStore, WorkspacePolicyStore, WorkspaceRoot,
};

use crate::auth::AuthManager;
use crate::config::Config;
use crate::session_workspace::SessionWorkspaces;

const PASSWORD_ENV: &str = "HARNESS_PASSWORD";

struct PolicyStores {
    workspace_policy: Arc<WorkspacePolicyStore>,
    tool_permissions: Arc<ToolPermissionStore>,
    mcp_config: Arc<McpConfigStore>,
    skills: Arc<SkillRegistry>,
    web_tools: Arc<WebToolsStore>,
}

/// Shared HTTP application state.
#[derive(Clone)]
pub struct AppState {
    pub(crate) agent: Agent,
    pub(crate) presets: Arc<PresetRegistry>,
    pub(crate) providers: Arc<ProviderConfigStore>,
    pub(crate) credentials: Arc<dyn CredentialStore>,
    pub(crate) sessions: Arc<SessionRuntime>,
    pub(crate) workspaces: SessionWorkspaces,
    pub(crate) workspace_policy: Arc<WorkspacePolicyStore>,
    pub(crate) tool_permissions: Arc<ToolPermissionStore>,
    pub(crate) approvals: Arc<ApprovalBroker>,
    pub(crate) audit_store: Arc<dyn ToolAuditStore>,
    pub(crate) mcp: Arc<McpManager>,
    pub(crate) skills: Arc<SkillRegistry>,
    pub(crate) web_tools: Arc<WebToolsStore>,
    pub(crate) auth: AuthManager,
}

impl AppState {
    /// Stops all live session actors and MCP child processes cleanly.
    pub async fn shutdown(&self) {
        self.sessions.shutdown().await;
        self.mcp.shutdown().await;
    }

    /// Creates application state from a configured agent, provider store, and
    /// credential store, backed by a default in-memory [`SessionRuntime`].
    #[must_use]
    pub fn new(
        agent: Agent,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
    ) -> Self {
        let memory_store = Arc::new(MemorySessionStore::new());
        let store: Arc<dyn SessionStore> = Arc::clone(&memory_store) as Arc<dyn SessionStore>;
        let audit_store: Arc<dyn ToolAuditStore> =
            Arc::clone(&memory_store) as Arc<dyn ToolAuditStore>;
        let presets = Arc::new(PresetRegistry::single_standard(agent.clone()));
        let workspace_policy = Arc::new(WorkspacePolicyStore::default());
        let tool_permissions = Arc::new(ToolPermissionStore::default());
        let hub = EventHub::default();
        let approvals = Arc::new(ApprovalBroker::new(
            Arc::clone(&tool_permissions),
            Some(Arc::clone(&audit_store)),
            hub.clone(),
        ));
        let mcp = Arc::new(McpManager::new(
            Arc::new(McpConfigStore::default()),
            Some(Arc::clone(&credentials)),
        ));
        let skills = Arc::new(SkillRegistry::ephemeral());
        let web_tools = Arc::new(WebToolsStore::default());
        let sessions = Arc::new(
            SessionRuntime::with_presets(Arc::clone(&presets), store, hub)
                .with_providers(Arc::clone(&providers))
                .with_workspace_policy(Arc::clone(&workspace_policy)),
        );
        Self::with_workspaces(
            agent,
            presets,
            providers,
            credentials,
            sessions,
            SessionWorkspaces::ephemeral(),
            workspace_policy,
            tool_permissions,
            approvals,
            audit_store,
            mcp,
            skills,
            web_tools,
            AuthManager::disabled(),
        )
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
        let tool_permissions = Arc::new(ToolPermissionStore::default());
        let audit_store: Arc<dyn ToolAuditStore> = Arc::new(MemorySessionStore::new());
        let approvals = Arc::new(ApprovalBroker::new(
            Arc::clone(&tool_permissions),
            Some(Arc::clone(&audit_store)),
            sessions.hub().clone(),
        ));
        let mcp = Arc::new(McpManager::new(
            Arc::new(McpConfigStore::default()),
            Some(Arc::clone(&credentials)),
        ));
        let skills = Arc::new(SkillRegistry::ephemeral());
        let web_tools = Arc::new(WebToolsStore::default());
        Self::with_workspaces(
            agent,
            presets,
            providers,
            credentials,
            sessions,
            SessionWorkspaces::ephemeral(),
            Arc::new(WorkspacePolicyStore::default()),
            tool_permissions,
            approvals,
            audit_store,
            mcp,
            skills,
            web_tools,
            AuthManager::disabled(),
        )
    }

    /// Overrides the base directory used for per-session managed workspaces.
    #[must_use]
    pub fn with_workspaces_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspaces = SessionWorkspaces::new(dir);
        self
    }

    /// Overrides the hot-reloading system-wide workspace allowlist store.
    #[must_use]
    pub fn with_workspace_policy(mut self, workspace_policy: Arc<WorkspacePolicyStore>) -> Self {
        self.workspace_policy = workspace_policy;
        self
    }

    /// Overrides the HTTP authentication and browser-boundary manager.
    #[must_use]
    pub fn with_auth(mut self, auth: AuthManager) -> Self {
        self.auth = auth;
        self
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal constructor wires AppState dependencies"
    )]
    fn with_workspaces(
        agent: Agent,
        presets: Arc<PresetRegistry>,
        providers: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
        sessions: Arc<SessionRuntime>,
        workspaces: SessionWorkspaces,
        workspace_policy: Arc<WorkspacePolicyStore>,
        tool_permissions: Arc<ToolPermissionStore>,
        approvals: Arc<ApprovalBroker>,
        audit_store: Arc<dyn ToolAuditStore>,
        mcp: Arc<McpManager>,
        skills: Arc<SkillRegistry>,
        web_tools: Arc<WebToolsStore>,
        auth: AuthManager,
    ) -> Self {
        Self {
            agent,
            presets,
            providers,
            credentials,
            sessions,
            workspaces,
            workspace_policy,
            tool_permissions,
            approvals,
            audit_store,
            mcp,
            skills,
            web_tools,
            auth,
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
        let auth = Self::build_auth_manager(config.ip, config.auth.password)?;
        let (session_config, agent_config, compaction_config) =
            (config.session, config.agent, config.compaction);
        let workspace_root = WorkspaceRoot::resolve(&agent_config.workspace_root)
            .context("invalid `agent.workspace_root`")?
            .into_path();
        let turn_timeout = agent_config.turn_timeout;
        let credentials: Arc<dyn CredentialStore> = Arc::new(
            FileCredentialStore::open(config.credentials.path)
                .context("failed to open credential store")?,
        );
        let providers = Arc::new(ProviderConfigStore::new(config.providers_dir));
        let presets_path = config.presets_path;
        let registry = Arc::new(ProviderRegistry::new(
            Arc::clone(&providers),
            Arc::clone(&credentials),
        ));
        let model: Arc<dyn ChatModel> =
            Arc::new(GenaiProvider::new(registry).context("failed to build provider client")?);
        let compactor: Arc<dyn harness_core::compaction::ConversationCompactor> =
            Arc::new(ModelCompactor::new(Arc::clone(&model)));
        let generate_titles = agent_config.generate_titles;
        let workspaces_dir = session_config.resolved_workspaces_dir();
        let PolicyStores {
            workspace_policy,
            tool_permissions,
            mcp_config,
            skills,
            web_tools,
        } = Self::open_policy_stores(&session_config.workspace_policy_path, &workspaces_dir)?;
        let mcp = Arc::new(McpManager::new(mcp_config, Some(Arc::clone(&credentials))));
        let presets = Arc::new(
            PresetRegistry::new(
                Arc::clone(&model),
                agent_config.model_options,
                agent_config.system_prompt,
                agent_config.max_steps,
            )
            .with_mcp_manager(Arc::clone(&mcp))
            .with_skill_registry(Arc::clone(&skills))
            .with_web_tools(Arc::clone(&web_tools), Arc::clone(&credentials))
            .with_store_path(&presets_path)
            .with_context(|| format!("failed to load preset store `{}`", presets_path.display()))?,
        );
        let agent = presets
            .agent_for(&PresetId::default())
            .context("standard preset must be registered")?;
        let sqlite_store = Arc::new(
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
        let store: Arc<dyn SessionStore> = Arc::clone(&sqlite_store) as Arc<dyn SessionStore>;
        let audit_store: Arc<dyn ToolAuditStore> =
            Arc::clone(&sqlite_store) as Arc<dyn ToolAuditStore>;
        let hub = EventHub::default();
        let approvals = Arc::new(ApprovalBroker::new(
            Arc::clone(&tool_permissions),
            Some(Arc::clone(&audit_store)),
            hub.clone(),
        ));
        let mut sessions = SessionRuntime::with_presets(Arc::clone(&presets), store, hub)
            .with_providers(Arc::clone(&providers))
            .with_workspace_policy(Arc::clone(&workspace_policy))
            .with_approval_broker(Arc::clone(&approvals))
            .with_compactor(compactor)
            .with_compaction_config(compaction_config)
            .with_todo_config(agent_config.todo)
            .with_turn_timeout(turn_timeout);
        if generate_titles {
            sessions = sessions.with_title_generator(Arc::new(ModelTitleGenerator::new(model)));
        }
        let sessions = Arc::new(sessions);
        let workspaces = SessionWorkspaces::new(workspaces_dir);
        Ok(Self::with_workspaces(
            agent,
            presets,
            providers,
            credentials,
            sessions,
            workspaces,
            workspace_policy,
            tool_permissions,
            approvals,
            audit_store,
            mcp,
            skills,
            web_tools,
            auth,
        ))
    }

    fn open_policy_stores(
        workspace_policy_path: &std::path::Path,
        isolated_workspaces_dir: &std::path::Path,
    ) -> Result<PolicyStores> {
        let workspace_policy = Arc::new(
            WorkspacePolicyStore::open(workspace_policy_path).with_context(|| {
                format!(
                    "failed to load workspace policy `{}`",
                    workspace_policy_path.display()
                )
            })?,
        );
        let tool_permissions_path = workspace_policy_path.with_file_name("tool_permissions.toml");
        let tool_permissions = Arc::new(
            ToolPermissionStore::open(&tool_permissions_path).with_context(|| {
                format!(
                    "failed to load tool permissions `{}`",
                    tool_permissions_path.display()
                )
            })?,
        );
        let mcp_config_path = workspace_policy_path.with_file_name("mcp_servers.toml");
        let mcp_config = Arc::new(McpConfigStore::open(&mcp_config_path).with_context(|| {
            format!(
                "failed to load MCP servers config `{}`",
                mcp_config_path.display()
            )
        })?);
        let skills_config_path = workspace_policy_path.with_file_name("skills_config.toml");
        let data_dir = workspace_policy_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let skills = Arc::new(
            SkillRegistry::load_or_default(
                skills_config_path.clone(),
                SkillRegistry::default_global_dirs(data_dir),
            )
            .with_context(|| {
                format!(
                    "failed to load skills config `{}`",
                    skills_config_path.display()
                )
            })?
            .with_isolated_root(isolated_workspaces_dir),
        );
        let web_tools_path = workspace_policy_path.with_file_name("web_tools.toml");
        let web_tools = Arc::new(WebToolsStore::open(&web_tools_path).with_context(|| {
            format!(
                "failed to load web tools config `{}`",
                web_tools_path.display()
            )
        })?);
        Ok(PolicyStores {
            workspace_policy,
            tool_permissions,
            mcp_config,
            skills,
            web_tools,
        })
    }

    fn build_auth_manager(
        listen_ip: std::net::IpAddr,
        configured_password: Option<SecretString>,
    ) -> Result<AuthManager> {
        let effective = std::env::var(PASSWORD_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .map(SecretString::from)
            .or(configured_password);
        if let Some(password) = effective {
            return Ok(AuthManager::with_password(password, listen_ip));
        }
        let (manager, generated) =
            AuthManager::with_generated_password(listen_ip).map_err(anyhow::Error::msg)?;
        tracing::warn!(
            "no local password configured (set {PASSWORD_ENV} or `[auth] password`); \
             generated a one-time startup password"
        );
        print_startup_password_notice(generated.expose_secret());
        Ok(manager)
    }
}

fn print_startup_password_notice(password: &str) {
    use std::io::IsTerminal as _;

    if std::io::stderr().is_terminal() {
        eprintln!(
            "\x1b[1;33m  WARN\x1b[0m  One-time startup password: \x1b[1;36m{password}\x1b[0m\n\
             \x1b[2m        Set {PASSWORD_ENV} or `[auth] password` in harness.toml to fix it.\x1b[0m"
        );
    } else {
        eprintln!(
            "  WARN  One-time startup password: {password}\n\
             Set {PASSWORD_ENV} or `[auth] password` in harness.toml to fix it."
        );
    }
}
