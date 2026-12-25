//! Fine-grained opt-in runtime capability plugins (`cap.*`).
//!
//! Each capability is registered as an independent microkernel [`Plugin`] declaring its own
//! `provides` / `requires` / `optional` capabilities so [`harness_kernel::Kernel`] handles
//! topological ordering and hot-reconcile directly:
//! - `cap.inbox`: persistent [`SessionInbox`]
//! - `cap.effects`: [`GuardedToolExecutor`] backed by in-memory or `SQLite` effect journal
//! - `cap.goal`: [`GoalMonitor`] backed by [`GoalTracker`]
//! - `cap.plan`: `plan_read` / `plan_update` tools + `BeforeAssembleHook`
//! - `cap.jobs`: background job management tools (optionally wired to inbox & state store)
//! - `cap.workbench`: `workbench_run` script execution tool with optional loopback bridge

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_effect::{EffectGuard, EffectJournal, InMemoryEffectJournal, SqliteEffectJournal};
use harness_goal::{
    AcceptanceCriterion, BoundedContinuationPolicy, ContinuationPolicy, GoalSpec, GoalTracker,
    VerificationLevel,
};
use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginCatalog, PluginId, PluginManifest, Priority, Scope,
};
use harness_plan::{
    PlanConfig, PlanContextInterceptor, PlanReadTool, PlanUpdateTool, SessionPlanStore,
};
use harness_protocol::{
    BeforeAssembleHook, GoalId, GoalMonitor, GuardedToolExecutor, SessionInbox, StateStore,
    SystemClock, Tool, ToolRegistry, WorkspaceView, capability, now_unix_ms,
};
use harness_tools_jobs::{JobConfig, JobManager, job_tools};
use harness_tools_workbench::{ScriptStore, WorkbenchConfig, WorkbenchRunTool};
use serde::Deserialize;

/// Plugin ID for the persistent control inbox capability.
pub const CAP_INBOX_PLUGIN_ID: &str = "cap.inbox";
/// Plugin ID for the guarded tool execution / effect journal capability.
pub const CAP_EFFECTS_PLUGIN_ID: &str = "cap.effects";
/// Plugin ID for the goal monitor / bounded continuation capability.
pub const CAP_GOAL_PLUGIN_ID: &str = "cap.goal";
/// Plugin ID for the session plan tools and prompt-injection hook.
pub const CAP_PLAN_PLUGIN_ID: &str = "cap.plan";
/// Plugin ID for the background job tools.
pub const CAP_JOBS_PLUGIN_ID: &str = "cap.jobs";
/// Plugin ID for the script workbench tool.
pub const CAP_WORKBENCH_PLUGIN_ID: &str = "cap.workbench";

/// Registers all 6 fine-grained capability plugins into `catalog`.
///
/// # Errors
///
/// Returns [`KernelError`] if a duplicate plugin ID is already registered.
pub fn register_capability_plugins(catalog: &mut PluginCatalog) -> Result<(), KernelError> {
    catalog.register_fn(InboxCapabilityPlugin::plugin_id(), || {
        Box::new(InboxCapabilityPlugin)
    })?;
    catalog.register_fn(EffectsCapabilityPlugin::plugin_id(), || {
        Box::new(EffectsCapabilityPlugin)
    })?;
    catalog.register_fn(GoalCapabilityPlugin::plugin_id(), || {
        Box::new(GoalCapabilityPlugin)
    })?;
    catalog.register_fn(PlanCapabilityPlugin::plugin_id(), || {
        Box::new(PlanCapabilityPlugin)
    })?;
    catalog.register_fn(JobsCapabilityPlugin::plugin_id(), || {
        Box::new(JobsCapabilityPlugin)
    })?;
    catalog.register_fn(WorkbenchCapabilityPlugin::plugin_id(), || {
        Box::new(WorkbenchCapabilityPlugin)
    })?;
    Ok(())
}

fn parse_table<T: for<'de> Deserialize<'de>>(
    plugin_id: &PluginId,
    config: &toml::Table,
) -> Result<T, KernelError> {
    toml::Value::Table(config.clone())
        .try_into()
        .map_err(|source| KernelError::InvalidPluginConfig {
            plugin_id: plugin_id.clone(),
            source,
        })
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

fn workspace_root_of(scope: &Scope) -> PathBuf {
    scope.resolve::<dyn WorkspaceView>().map_or_else(
        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        |view| view.root().to_path_buf(),
    )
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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyConfig {}

// ---------------------------------------------------------------------------
// 1. cap.inbox
// ---------------------------------------------------------------------------

/// Microkernel plugin mounting [`SessionInbox`] with optional [`StateStore`] persistence.
#[derive(Debug, Default)]
pub struct InboxCapabilityPlugin;

impl InboxCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.inbox`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_INBOX_PLUGIN_ID)
    }
}

impl Plugin for InboxCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: EmptyConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::SESSION_INBOX))
            .optional(capability::key(capability::STATE_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let _: EmptyConfig = parse_table(&plugin_id, config)?;
            let inbox = Arc::new(SessionInbox::default());
            if let Some(store) = scope.resolve::<dyn StateStore>() {
                inbox.attach_persistence(store, "runtime", "session_inbox");
                if let Err(err) = inbox.restore_persisted(now_unix_ms()).await {
                    tracing::warn!(error = %err, "failed to restore persisted inbox; starting empty");
                }
            }
            scope
                .provide::<SessionInbox>(inbox)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }
}

// ---------------------------------------------------------------------------
// 2. cap.effects
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EffectsConfig {
    #[serde(default)]
    journal_path: Option<PathBuf>,
}

/// Microkernel plugin mounting [`GuardedToolExecutor`] backed by [`EffectGuard`].
#[derive(Debug, Default)]
pub struct EffectsCapabilityPlugin;

impl EffectsCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.effects`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_EFFECTS_PLUGIN_ID)
    }
}

impl Plugin for EffectsCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: EffectsConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::EFFECT_GUARD)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: EffectsConfig = parse_table(&plugin_id, config)?;
            let workspace_root = workspace_root_of(scope);
            let guard = if let Some(path) = &cfg.journal_path {
                let journal_path = resolve_path(&workspace_root, path);
                let journal = SqliteEffectJournal::open(&journal_path)
                    .map_err(|err| mount_error(&plugin_id, format!("effect journal: {err}")))?;
                if let Err(err) = journal.recover_dispatched_as_unknown(now_unix_ms()) {
                    tracing::warn!(error = %err, "failed to recover dispatched effects as unknown");
                }
                EffectGuard::with_defaults(Arc::new(journal) as Arc<dyn EffectJournal>)
            } else {
                EffectGuard::with_defaults(
                    Arc::new(InMemoryEffectJournal::new()) as Arc<dyn EffectJournal>
                )
            };
            let executor: Arc<dyn GuardedToolExecutor> = Arc::new(guard);
            scope
                .provide::<dyn GuardedToolExecutor>(executor)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }
}

// ---------------------------------------------------------------------------
// 3. cap.goal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalCriterionConfig {
    id: String,
    description: String,
    #[serde(default)]
    verification: VerificationLevel,
}

fn default_goal_statement() -> String {
    "Complete the requested task with verified evidence.".to_owned()
}

const fn default_max_no_tool_continuations() -> u32 {
    2
}

const fn default_stall_threshold() -> u32 {
    3
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalConfig {
    #[serde(default = "default_goal_statement")]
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

/// Microkernel plugin mounting [`GoalMonitor`] backed by [`GoalTracker`].
#[derive(Debug, Default)]
pub struct GoalCapabilityPlugin;

impl GoalCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.goal`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_GOAL_PLUGIN_ID)
    }
}

impl Plugin for GoalCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: GoalConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::GOAL_MONITOR)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: GoalConfig = parse_table(&plugin_id, config)?;
            let acceptance = if cfg.criteria.is_empty() {
                vec![AcceptanceCriterion {
                    id: "task_completed".into(),
                    description: "The requested outcome is delivered and verified by tool evidence"
                        .into(),
                    verification: VerificationLevel::Required,
                }]
            } else {
                cfg.criteria
                    .iter()
                    .map(|c| AcceptanceCriterion {
                        id: c.id.clone(),
                        description: c.description.clone(),
                        verification: c.verification,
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
                statement: cfg.statement,
                acceptance,
            };
            let tracker: Arc<dyn GoalMonitor> =
                Arc::new(GoalTracker::with_system_clock(goal, policy, None));
            scope
                .provide::<dyn GoalMonitor>(tracker)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }
}

// ---------------------------------------------------------------------------
// 4. cap.plan
// ---------------------------------------------------------------------------

/// Microkernel plugin registering `plan_read` / `plan_update` tools and [`BeforeAssembleHook`].
#[derive(Debug, Default)]
pub struct PlanCapabilityPlugin;

impl PlanCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.plan`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_PLAN_PLUGIN_ID)
    }
}

impl Plugin for PlanCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: EmptyConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::PLAN_TOOLS))
            .requires(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let _: EmptyConfig = parse_table(&plugin_id, config)?;
            let registry = scope
                .resolve::<dyn ToolRegistry>()
                .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
            let store = Arc::new(SessionPlanStore::new(PlanConfig::default()));
            register_tool(
                &plugin_id,
                &registry,
                Arc::new(PlanReadTool::with_system_clock(Arc::clone(&store))),
            )?;
            register_tool(
                &plugin_id,
                &registry,
                Arc::new(PlanUpdateTool::with_system_clock(Arc::clone(&store))),
            )?;
            let interceptor = Arc::new(PlanContextInterceptor::new(store, Arc::new(SystemClock)));
            scope
                .intercept_global::<BeforeAssembleHook>(Priority::NORMAL, interceptor)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))?;
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// 5. cap.jobs
// ---------------------------------------------------------------------------

/// Microkernel plugin registering background job management tools.
#[derive(Debug, Default)]
pub struct JobsCapabilityPlugin;

impl JobsCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.jobs`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_JOBS_PLUGIN_ID)
    }
}

impl Plugin for JobsCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: EmptyConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::JOB_TOOLS))
            .requires(capability::key(capability::TOOL_REGISTRY))
            .optional(capability::key(capability::SESSION_INBOX))
            .optional(capability::key(capability::STATE_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let _: EmptyConfig = parse_table(&plugin_id, config)?;
            let registry = scope
                .resolve::<dyn ToolRegistry>()
                .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
            let workspace_root = workspace_root_of(scope);
            let config = JobConfig {
                artifact_dir: Some(workspace_root.join(".harness/job-artifacts")),
                ..JobConfig::default()
            };
            let mut manager = JobManager::new(config, Arc::new(SystemClock));
            if let Some(inbox) = scope.resolve::<SessionInbox>() {
                manager = manager.with_inbox(inbox);
            }
            if let Some(store) = scope.resolve::<dyn StateStore>() {
                manager = manager.with_state_store(store, "runtime", "jobs");
                if let Err(err) = manager.restore_from_state_store(now_unix_ms()).await {
                    tracing::warn!(error = %err, "failed to restore persisted jobs; starting empty");
                }
            }
            let manager = Arc::new(manager);
            for tool in job_tools(manager) {
                register_tool(&plugin_id, &registry, tool)?;
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// 6. cap.workbench
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkbenchCapConfig {
    #[serde(default)]
    scripts_dir: Option<PathBuf>,
    #[serde(default)]
    bridge: bool,
}

/// Microkernel plugin registering the `workbench_run` script execution tool.
#[derive(Debug, Default)]
pub struct WorkbenchCapabilityPlugin;

impl WorkbenchCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.workbench`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_WORKBENCH_PLUGIN_ID)
    }
}

impl Plugin for WorkbenchCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: WorkbenchCapConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::WORKBENCH_TOOLS))
            .requires(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: WorkbenchCapConfig = parse_table(&plugin_id, config)?;
            let registry = scope
                .resolve::<dyn ToolRegistry>()
                .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
            let workspace_root = workspace_root_of(scope);
            let root = cfg.scripts_dir.as_ref().map_or_else(
                || workspace_root.join(".harness/workbench"),
                |path| resolve_path(&workspace_root, path),
            );
            let store = Arc::new(ScriptStore::new(root));
            let wb_cfg = WorkbenchConfig {
                enable_tool_bridge: cfg.bridge,
                ..WorkbenchConfig::default()
            };
            let tool = WorkbenchRunTool::new(wb_cfg, store, Arc::new(SystemClock));
            let tool = if cfg.bridge {
                tool.with_bridge_registry(Arc::clone(&registry))
            } else {
                tool
            };
            register_tool(&plugin_id, &registry, Arc::new(tool))
        })
    }
}
