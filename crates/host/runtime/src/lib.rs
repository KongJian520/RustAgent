//! Headless microkernel runtime host assembling built-in [`PluginCatalog`] plugins and booting [`Kernel`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use harness_context::ContextPlugin;
#[cfg(feature = "feedback")]
use harness_feedback::FeedbackPlugin;
use harness_kernel::{Kernel, KernelError, PluginCatalog, ProfileDocument, ReloadMode};
#[cfg(feature = "orch-blackboard")]
use harness_orch_blackboard::BlackboardPlugin;
use harness_policy::PolicyPlugin;
use harness_protocol::HarnessPaths;
use harness_provider::{DemoModelPlugin, OpenAiModelPlugin};
use harness_runner_react::ReactRunnerPlugin;
use harness_skills::SkillsPlugin;
use harness_storage_jsonl::{JsonlAuditSink, JsonlStoragePlugin};
#[cfg(feature = "storage-sqlite")]
use harness_storage_sqlite::SqliteStoragePlugin;
use harness_tools_local::LocalToolsPlugin;

pub mod credentials;
mod inbox;

pub use credentials::{
    CREDENTIAL_PLUGIN_ID, LocalCredentialConfig, LocalCredentialPlugin, LocalCredentialStore,
};
pub use harness_context::{MODEL_COMPACTOR_PLUGIN_ID, ModelCompactorPlugin};
#[cfg(feature = "cap-effects")]
pub use harness_effect::{CAP_EFFECTS_PLUGIN_ID, EffectsCapabilityPlugin};
#[cfg(feature = "cap-goal")]
pub use harness_goal::{CAP_GOAL_PLUGIN_ID, GoalCapabilityPlugin};
#[cfg(feature = "cap-plan")]
pub use harness_plan::{CAP_PLAN_PLUGIN_ID, PlanCapabilityPlugin};
pub use harness_runner_react::ReactRunnerConfig;
pub use harness_skills::SkillsConfig;
#[cfg(feature = "cap-jobs")]
pub use harness_tools_jobs::{CAP_JOBS_PLUGIN_ID, JobsCapabilityPlugin};
pub use harness_tools_local::{LocalToolsConfig, LocalWorkspace};
#[cfg(feature = "cap-workbench")]
pub use harness_tools_workbench::{
    CAP_WORKBENCH_PLUGIN_ID, WorkbenchCapConfig, WorkbenchCapabilityPlugin,
};
pub use inbox::{CAP_INBOX_PLUGIN_ID, InboxCapabilityPlugin};

/// Registers all enabled fine-grained capability plugins (`cap.*`) into `catalog`.
///
/// # Errors
///
/// Returns [`KernelError`] if a duplicate plugin ID is already registered.
pub fn register_capability_plugins(catalog: &mut PluginCatalog) -> Result<(), KernelError> {
    catalog.register_fn(InboxCapabilityPlugin::plugin_id(), || {
        Box::new(InboxCapabilityPlugin)
    })?;
    #[cfg(feature = "cap-effects")]
    catalog.register_fn(EffectsCapabilityPlugin::plugin_id(), || {
        Box::new(EffectsCapabilityPlugin)
    })?;
    #[cfg(feature = "cap-goal")]
    catalog.register_fn(GoalCapabilityPlugin::plugin_id(), || {
        Box::new(GoalCapabilityPlugin)
    })?;
    #[cfg(feature = "cap-plan")]
    catalog.register_fn(PlanCapabilityPlugin::plugin_id(), || {
        Box::new(PlanCapabilityPlugin)
    })?;
    #[cfg(feature = "cap-jobs")]
    catalog.register_fn(JobsCapabilityPlugin::plugin_id(), || {
        Box::new(JobsCapabilityPlugin)
    })?;
    #[cfg(feature = "cap-workbench")]
    catalog.register_fn(WorkbenchCapabilityPlugin::plugin_id(), || {
        Box::new(WorkbenchCapabilityPlugin)
    })?;
    Ok(())
}

/// Installs the always-on built-in audit trail (not a plugin; cannot be disabled by a profile).
///
/// The harness binary calls this unconditionally at startup. The sink is a process-wide
/// append-only JSONL file; records are written by the harness only (no model access).
///
/// # Errors
///
/// Returns filesystem errors when the audit log directory/file cannot be created.
pub fn init_builtin_audit(path: impl AsRef<Path>) -> std::io::Result<()> {
    if harness_protocol::audit_sink_installed() {
        return Ok(());
    }
    let sink = JsonlAuditSink::open(path)?;
    let _ = harness_protocol::install_audit_sink(Arc::new(sink));
    Ok(())
}

/// Flushes any buffered entries in the process-wide built-in audit sink before exit.
pub fn flush_builtin_audit() {
    harness_protocol::audit::flush_audit_sink();
}

/// Registers all domain-agnostic built-in plugins into a fresh [`PluginCatalog`].
///
/// Domain distributions (such as `harness-cyber` and `harness-tsecbench`) call this first
/// and then register their domain-specific plugins into the returned catalog before invoking
/// [`boot_kernel_with_catalog`].
///
/// # Errors
///
/// Returns [`KernelError::DuplicatePlugin`] if a plugin identifier is registered twice.
pub fn default_catalog() -> Result<PluginCatalog, KernelError> {
    let mut catalog = PluginCatalog::new();
    catalog.register_fn(JsonlStoragePlugin::plugin_id(), || {
        Box::new(JsonlStoragePlugin)
    })?;
    #[cfg(feature = "storage-sqlite")]
    catalog.register_fn(SqliteStoragePlugin::plugin_id(), || {
        Box::new(SqliteStoragePlugin)
    })?;
    catalog.register_fn(ContextPlugin::plugin_id(), || Box::new(ContextPlugin))?;
    catalog.register_fn(SkillsPlugin::plugin_id(), || Box::new(SkillsPlugin))?;
    catalog.register_fn(LocalToolsPlugin::plugin_id(), || Box::new(LocalToolsPlugin))?;
    catalog.register_fn(PolicyPlugin::plugin_id(), || Box::new(PolicyPlugin))?;
    #[cfg(feature = "orch-blackboard")]
    catalog.register_fn(BlackboardPlugin::plugin_id(), || Box::new(BlackboardPlugin))?;
    catalog.register_fn(OpenAiModelPlugin::plugin_id(), || {
        Box::new(OpenAiModelPlugin)
    })?;
    catalog.register_fn(DemoModelPlugin::plugin_id(), || Box::new(DemoModelPlugin))?;
    catalog.register_fn(ReactRunnerPlugin::plugin_id(), || {
        Box::new(ReactRunnerPlugin)
    })?;
    #[cfg(feature = "feedback")]
    catalog.register_fn(FeedbackPlugin::plugin_id(), || Box::new(FeedbackPlugin))?;
    register_capability_plugins(&mut catalog)?;
    catalog.register_fn(ModelCompactorPlugin::plugin_id(), || {
        Box::new(ModelCompactorPlugin)
    })?;
    catalog.register_fn(LocalCredentialPlugin::plugin_id(), || {
        Box::new(LocalCredentialPlugin)
    })?;
    Ok(catalog)
}

/// Removes entries from `profile` whose plugin IDs are not registered in `catalog`,
/// returning the pruned identifiers so callers can log a warning.
///
/// This keeps persisted `profile.patch.toml` overlays resilient across distribution switches
/// (e.g. `harness-cyber` -> `harness`) and legacy plugin renames/splits.
pub fn prune_unknown_plugins(
    catalog: &PluginCatalog,
    profile: &mut ProfileDocument,
) -> Vec<harness_kernel::PluginId> {
    let unknown: Vec<_> = profile
        .plugins
        .keys()
        .filter(|id| !catalog.contains(id))
        .cloned()
        .collect();
    for id in &unknown {
        profile.plugins.remove(id);
    }
    unknown
}

/// Instantiates a [`Kernel`] with [`default_catalog`], exposes it on its root scope for live
/// inspection/hot-reconcile, and reconciles it to `profile`.
///
/// # Errors
///
/// Propagates catalog or reconciliation errors.
pub async fn boot_kernel(profile: ProfileDocument) -> Result<Arc<Kernel>, KernelError> {
    boot_kernel_with_catalog(default_catalog()?, profile).await
}

/// Boots a [`Kernel`] from an explicit plugin catalog and reconciles it to `profile`.
///
/// This is the entry point for tests and domain distributions that extend [`default_catalog`].
///
/// # Errors
///
/// Propagates catalog or reconciliation errors.
pub async fn boot_kernel_with_catalog(
    catalog: PluginCatalog,
    profile: ProfileDocument,
) -> Result<Arc<Kernel>, KernelError> {
    boot_kernel_with_catalog_and_paths(catalog, profile, None).await
}

/// Boots a [`Kernel`] from an explicit plugin catalog, optionally injects [`HarnessPaths`]
/// into the root scope before reconciliation, and reconciles to `profile`.
///
/// # Errors
///
/// Propagates catalog or reconciliation errors.
pub async fn boot_kernel_with_catalog_and_paths(
    catalog: PluginCatalog,
    profile: ProfileDocument,
    paths: Option<HarnessPaths>,
) -> Result<Arc<Kernel>, KernelError> {
    let kernel = Arc::new(Kernel::new(catalog));
    kernel
        .root_scope()
        .provide_local::<Kernel>(Arc::clone(&kernel))?;
    if let Some(paths) = paths {
        kernel
            .root_scope()
            .provide_local::<HarnessPaths>(Arc::new(paths))?;
    }
    if harness_protocol::audit_sink_installed() {
        let root_scope_id = kernel.root_scope().id();
        let mut kernel_events = kernel
            .root_scope()
            .bus()
            .subscribe::<harness_kernel::KernelEvent>();
        let record = move |event: &harness_kernel::KernelEvent| {
            if let Ok(value) = serde_json::to_value(event) {
                let tag = value
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("event");
                harness_protocol::record_audit(
                    &format!("kernel.{tag}"),
                    None,
                    None,
                    Some(root_scope_id),
                    value,
                );
            }
        };
        kernel.root_scope().spawn_task(move |cancel| async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => {
                        while let Ok(Some(event)) = kernel_events.try_recv() {
                            record(&event);
                        }
                        break;
                    }
                    message = kernel_events.recv() => match message {
                        Ok(event) => record(&event),
                        Err(harness_kernel::BusRecvError::Lagged { .. }) => {}
                        Err(_) => break,
                    },
                }
            }
        })?;
    }
    kernel
        .reconcile(profile, ReloadMode::Drain(Duration::from_secs(5)))
        .await?;
    Ok(kernel)
}

/// Waits for `Ctrl-C` (or `SIGTERM` on Unix) for graceful host shutdown.
pub async fn wait_for_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::warn!(%err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
