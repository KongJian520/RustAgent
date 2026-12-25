//! Optional application-level mounts for the generic harness capabilities.
//!
//! The plugin is registered in the default catalog but is intentionally absent from the
//! default profiles. Enabling it is explicit and opts into each capability independently.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_effect::{EffectGuard, EffectJournal, InMemoryEffectJournal, SqliteEffectJournal};
use harness_goal::{
    AcceptanceCriterion, BoundedContinuationPolicy, ContinuationPolicy, GoalSpec, GoalTracker,
    VerificationLevel,
};
use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Priority, Scope};
use harness_plan::{
    PlanConfig, PlanContextInterceptor, PlanReadTool, PlanUpdateTool, SessionPlanStore,
};
use harness_protocol::{
    BeforeAssembleHook, GoalId, SessionInbox, StateStore, SystemClock, Tool, ToolRegistry,
    WorkspaceView, capability, now_unix_ms,
};
use harness_tools_jobs::{JobConfig, JobManager, job_tools};
use harness_tools_workbench::{ScriptStore, WorkbenchConfig, WorkbenchRunTool};
use serde::Deserialize;

/// Canonical plugin identifier for the optional app-level capability mounts.
pub const CAPABILITIES_PLUGIN_ID: &str = "app.capabilities";

fn default_goal_statement_value() -> String {
    "Complete the user's request with validated results".into()
}

const fn default_max_no_tool_continuations() -> u32 {
    2
}

const fn default_stall_threshold() -> u32 {
    3
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalCriterionConfig {
    id: String,
    description: String,
    #[serde(default)]
    verification: VerificationLevel,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalConfig {
    #[serde(default = "default_goal_statement_value")]
    statement: String,
    #[serde(default)]
    criteria: Vec<GoalCriterionConfig>,
    #[serde(default)]
    continuation: bool,
    #[serde(default = "default_max_no_tool_continuations")]
    max_no_tool_continuations: u32,
    #[serde(default = "default_stall_threshold")]
    stall_threshold: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum FeatureToggle {
    #[default]
    Disabled,
    Enabled,
}

impl FeatureToggle {
    const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

impl<'de> Deserialize<'de> for FeatureToggle {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        bool::deserialize(deserializer).map(
            |flag| {
                if flag { Self::Enabled } else { Self::Disabled }
            },
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilitiesConfig {
    #[serde(default)]
    inbox: FeatureToggle,
    #[serde(default)]
    effects: FeatureToggle,
    #[serde(default)]
    effect_journal_path: Option<PathBuf>,
    #[serde(default)]
    goal: Option<GoalConfig>,
    #[serde(default)]
    plan: FeatureToggle,
    #[serde(default)]
    jobs: FeatureToggle,
    #[serde(default)]
    workbench: FeatureToggle,
    #[serde(default)]
    workbench_scripts_dir: Option<PathBuf>,
    #[serde(default)]
    workbench_bridge: FeatureToggle,
}

impl CapabilitiesConfig {
    fn needs_tool_registry(&self) -> bool {
        self.plan.is_enabled() || self.jobs.is_enabled() || self.workbench.is_enabled()
    }
}

/// Opt-in plugin that mounts generic runner capabilities and optional tools on the root scope.
#[derive(Debug, Default)]
pub struct RuntimeCapabilitiesPlugin;

impl RuntimeCapabilitiesPlugin {
    /// Returns the canonical [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAPABILITIES_PLUGIN_ID)
    }

    fn parse_config(config: &toml::Table) -> Result<CapabilitiesConfig, KernelError> {
        toml::Value::Table(config.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: Self::plugin_id(),
                source,
            })
    }
}

fn mount_error(plugin_id: &PluginId, message: impl Into<String>) -> KernelError {
    KernelError::mount_failed(plugin_id.clone(), std::io::Error::other(message.into()))
}

fn resolve_path(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn register_tool(
    plugin_id: &PluginId,
    registry: &Arc<dyn ToolRegistry>,
    tool: Arc<dyn Tool>,
) -> Result<(), KernelError> {
    registry
        .register(tool)
        .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))
}

fn mount_goal(plugin_id: &PluginId, scope: &Scope, cfg: &GoalConfig) -> Result<(), KernelError> {
    let acceptance = if cfg.criteria.is_empty() {
        vec![AcceptanceCriterion {
            id: "task_completed".into(),
            description: "The requested outcome is delivered and verified by tool evidence".into(),
            verification: VerificationLevel::Required,
        }]
    } else {
        cfg.criteria
            .iter()
            .map(|criterion| AcceptanceCriterion {
                id: criterion.id.clone(),
                description: criterion.description.clone(),
                verification: criterion.verification,
            })
            .collect()
    };
    let policy: Arc<dyn ContinuationPolicy> = if cfg.continuation {
        Arc::new(BoundedContinuationPolicy::enabled(
            cfg.max_no_tool_continuations,
            cfg.stall_threshold,
        ))
    } else {
        Arc::new(BoundedContinuationPolicy::default())
    };
    let goal = GoalSpec {
        id: GoalId::new(),
        statement: cfg.statement.clone(),
        acceptance,
    };
    let tracker = GoalTracker::with_system_clock(goal, policy, None);
    scope
        .provide::<GoalTracker>(Arc::new(tracker))
        .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))
}

fn mount_effect_guard(
    plugin_id: &PluginId,
    scope: &Scope,
    workspace_root: &Path,
    cfg: &CapabilitiesConfig,
) -> Result<(), KernelError> {
    let guard = if let Some(path) = &cfg.effect_journal_path {
        let journal_path = resolve_path(workspace_root, path);
        let journal = SqliteEffectJournal::open(&journal_path)
            .map_err(|err| mount_error(plugin_id, format!("effect journal: {err}")))?;
        if let Err(err) = journal.recover_dispatched_as_unknown(now_unix_ms()) {
            tracing::warn!(error = %err, "failed to recover dispatched effects as unknown");
        }
        EffectGuard::with_defaults(Arc::new(journal) as Arc<dyn EffectJournal>)
    } else {
        EffectGuard::with_defaults(Arc::new(InMemoryEffectJournal::new()) as Arc<dyn EffectJournal>)
    };
    scope
        .provide::<EffectGuard>(Arc::new(guard))
        .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))
}

fn mount_plan_tools(
    plugin_id: &PluginId,
    scope: &Scope,
    registry: &Arc<dyn ToolRegistry>,
) -> Result<(), KernelError> {
    let store = Arc::new(SessionPlanStore::new(PlanConfig::default()));
    register_tool(
        plugin_id,
        registry,
        Arc::new(PlanReadTool::with_system_clock(Arc::clone(&store))),
    )?;
    register_tool(
        plugin_id,
        registry,
        Arc::new(PlanUpdateTool::with_system_clock(Arc::clone(&store))),
    )?;
    let interceptor = Arc::new(PlanContextInterceptor::new(store, Arc::new(SystemClock)));
    scope
        .intercept_global::<BeforeAssembleHook>(Priority::NORMAL, interceptor)
        .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))?;
    Ok(())
}

async fn mount_job_tools(
    plugin_id: &PluginId,
    registry: &Arc<dyn ToolRegistry>,
    workspace_root: &Path,
    inbox: Option<&Arc<SessionInbox>>,
    state_store: Option<&Arc<dyn StateStore>>,
) -> Result<(), KernelError> {
    let config = JobConfig {
        artifact_dir: Some(workspace_root.join(".harness/job-artifacts")),
        ..JobConfig::default()
    };
    let mut manager = JobManager::new(config, Arc::new(SystemClock));
    if let Some(inbox) = inbox {
        manager = manager.with_inbox(Arc::clone(inbox));
    }
    if let Some(store) = state_store {
        manager = manager.with_state_store(Arc::clone(store), "runtime", "jobs");
        if let Err(err) = manager.restore_from_state_store(now_unix_ms()).await {
            tracing::warn!(error = %err, "failed to restore persisted jobs; starting empty");
        }
    }
    let manager = Arc::new(manager);
    for tool in job_tools(manager) {
        register_tool(plugin_id, registry, tool)?;
    }
    Ok(())
}

fn mount_workbench(
    plugin_id: &PluginId,
    registry: &Arc<dyn ToolRegistry>,
    workspace_root: &Path,
    cfg: &CapabilitiesConfig,
) -> Result<(), KernelError> {
    let root = cfg.workbench_scripts_dir.as_ref().map_or_else(
        || workspace_root.join(".harness/workbench"),
        |path| resolve_path(workspace_root, path),
    );
    let store = Arc::new(ScriptStore::new(root));
    let bridge_enabled = cfg.workbench_bridge.is_enabled();
    let config = WorkbenchConfig {
        enable_tool_bridge: bridge_enabled,
        ..WorkbenchConfig::default()
    };
    let tool = WorkbenchRunTool::new(config, store, Arc::new(SystemClock));
    let tool = if bridge_enabled {
        tool.with_bridge_registry(Arc::clone(registry))
    } else {
        tool
    };
    register_tool(plugin_id, registry, Arc::new(tool))
}

impl Plugin for RuntimeCapabilitiesPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let cfg = Self::parse_config(config)?;
        let mut manifest = PluginManifest::new(Self::plugin_id());
        if cfg.needs_tool_registry() {
            manifest = manifest.requires(capability::key(capability::TOOL_REGISTRY));
        }
        if cfg.inbox.is_enabled() || cfg.jobs.is_enabled() {
            manifest = manifest.optional(capability::key(capability::STATE_STORE));
        }
        Ok(manifest)
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg = Self::parse_config(config)?;
            let state_store = scope.resolve::<dyn StateStore>();
            let workspace_root = scope.resolve::<dyn WorkspaceView>().map_or_else(
                || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                |view| view.root().to_path_buf(),
            );

            let inbox = if cfg.inbox.is_enabled() {
                let inbox = Arc::new(SessionInbox::default());
                if let Some(store) = &state_store {
                    inbox.attach_persistence(Arc::clone(store), "runtime", "session_inbox");
                    if let Err(err) = inbox.restore_persisted(now_unix_ms()).await {
                        tracing::warn!(error = %err, "failed to restore persisted inbox; starting empty");
                    }
                }
                scope
                    .provide::<SessionInbox>(Arc::clone(&inbox))
                    .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))?;
                Some(inbox)
            } else {
                None
            };
            if cfg.effects.is_enabled() {
                mount_effect_guard(&plugin_id, scope, &workspace_root, &cfg)?;
            }
            if let Some(goal) = &cfg.goal {
                mount_goal(&plugin_id, scope, goal)?;
            }

            if cfg.needs_tool_registry() {
                let registry = scope
                    .resolve::<dyn ToolRegistry>()
                    .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
                if cfg.plan.is_enabled() {
                    mount_plan_tools(&plugin_id, scope, &registry)?;
                }
                if cfg.jobs.is_enabled() {
                    mount_job_tools(
                        &plugin_id,
                        &registry,
                        &workspace_root,
                        inbox.as_ref(),
                        state_store.as_ref(),
                    )
                    .await?;
                }
                if cfg.workbench.is_enabled() {
                    mount_workbench(&plugin_id, &registry, &workspace_root, &cfg)?;
                }
            }
            Ok(())
        })
    }
}
