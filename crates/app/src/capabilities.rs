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
use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_plan::{InMemoryPlanStore, PlanConfig, PlanReadTool, PlanUpdateTool};
use harness_protocol::{
    GoalId, SessionInbox, SystemClock, Tool, ToolRegistry, WorkspaceView, capability,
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

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent opt-in profile feature flags"
)]
struct CapabilitiesConfig {
    #[serde(default)]
    inbox: bool,
    #[serde(default)]
    effects: bool,
    #[serde(default)]
    effect_journal_path: Option<PathBuf>,
    #[serde(default)]
    goal: Option<GoalConfig>,
    #[serde(default)]
    plan: bool,
    #[serde(default)]
    jobs: bool,
    #[serde(default)]
    workbench: bool,
    #[serde(default)]
    workbench_scripts_dir: Option<PathBuf>,
    #[serde(default)]
    workbench_bridge: bool,
}

impl CapabilitiesConfig {
    fn needs_tool_registry(&self) -> bool {
        self.plan || self.jobs || self.workbench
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
    registry: &Arc<dyn ToolRegistry>,
) -> Result<(), KernelError> {
    let store = Arc::new(InMemoryPlanStore::new(PlanConfig::default()));
    register_tool(
        plugin_id,
        registry,
        Arc::new(PlanReadTool::with_system_clock(Arc::clone(&store))),
    )?;
    register_tool(
        plugin_id,
        registry,
        Arc::new(PlanUpdateTool::with_system_clock(store)),
    )
}

fn mount_job_tools(
    plugin_id: &PluginId,
    registry: &Arc<dyn ToolRegistry>,
    workspace_root: &Path,
    inbox: Option<&Arc<SessionInbox>>,
) -> Result<(), KernelError> {
    let config = JobConfig {
        artifact_dir: Some(workspace_root.join(".harness/job-artifacts")),
        ..JobConfig::default()
    };
    let mut manager = JobManager::new(config, Arc::new(SystemClock));
    if let Some(inbox) = inbox {
        manager = manager.with_inbox(Arc::clone(inbox));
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
    let config = WorkbenchConfig {
        enable_tool_bridge: cfg.workbench_bridge,
        ..WorkbenchConfig::default()
    };
    let tool = WorkbenchRunTool::new(config, store, Arc::new(SystemClock));
    let tool = if cfg.workbench_bridge {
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
            let workspace_root = scope.resolve::<dyn WorkspaceView>().map_or_else(
                || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                |view| view.root().to_path_buf(),
            );

            let inbox = if cfg.inbox {
                let inbox = Arc::new(SessionInbox::default());
                scope
                    .provide::<SessionInbox>(Arc::clone(&inbox))
                    .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))?;
                Some(inbox)
            } else {
                None
            };
            if cfg.effects {
                mount_effect_guard(&plugin_id, scope, &workspace_root, &cfg)?;
            }
            if let Some(goal) = &cfg.goal {
                mount_goal(&plugin_id, scope, goal)?;
            }

            if cfg.needs_tool_registry() {
                let registry = scope
                    .resolve::<dyn ToolRegistry>()
                    .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
                if cfg.plan {
                    mount_plan_tools(&plugin_id, &registry)?;
                }
                if cfg.jobs {
                    mount_job_tools(&plugin_id, &registry, &workspace_root, inbox.as_ref())?;
                }
                if cfg.workbench {
                    mount_workbench(&plugin_id, &registry, &workspace_root, &cfg)?;
                }
            }
            Ok(())
        })
    }
}
