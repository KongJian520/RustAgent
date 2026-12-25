//! Application wiring assembling the built-in [`PluginCatalog`] and booting the [`Kernel`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use harness_context::ContextPlugin;
use harness_feedback::FeedbackPlugin;
use harness_kernel::{Kernel, KernelError, PluginCatalog, ProfileDocument, ReloadMode};
use harness_orch_blackboard::BlackboardPlugin;
use harness_policy::PolicyPlugin;
use harness_provider::{DemoModelPlugin, OpenAiModelPlugin};
use harness_runner_react::ReactRunnerPlugin;
use harness_skills::SkillsPlugin;
use harness_storage_jsonl::{JsonlAuditSink, JsonlStoragePlugin};
use harness_storage_sqlite::SqliteStoragePlugin;
use harness_tools_local::LocalToolsPlugin;
use harness_tools_security_cli::SecurityCliToolsPlugin;

mod capabilities;
mod compaction;
pub mod credentials;
pub mod server;

pub use capabilities::{CAPABILITIES_PLUGIN_ID, RuntimeCapabilitiesPlugin};
pub use compaction::{MODEL_COMPACTOR_PLUGIN_ID, ModelCompactorPlugin};
pub use credentials::{CREDENTIAL_PLUGIN_ID, LocalCredentialPlugin, LocalCredentialStore};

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

/// Registers all built-in Phase 1 plugins into a fresh [`PluginCatalog`].
///
/// # Errors
///
/// Returns [`KernelError::DuplicatePlugin`] if a plugin identifier is registered twice.
pub fn default_catalog() -> Result<PluginCatalog, KernelError> {
    let mut catalog = PluginCatalog::new();
    catalog.register_fn(JsonlStoragePlugin::plugin_id(), || {
        Box::new(JsonlStoragePlugin)
    })?;
    catalog.register_fn(SqliteStoragePlugin::plugin_id(), || {
        Box::new(SqliteStoragePlugin)
    })?;
    catalog.register_fn(ContextPlugin::plugin_id(), || Box::new(ContextPlugin))?;
    catalog.register_fn(SkillsPlugin::plugin_id(), || Box::new(SkillsPlugin))?;
    catalog.register_fn(LocalToolsPlugin::plugin_id(), || Box::new(LocalToolsPlugin))?;
    catalog.register_fn(SecurityCliToolsPlugin::plugin_id(), || {
        Box::new(SecurityCliToolsPlugin)
    })?;
    catalog.register_fn(PolicyPlugin::plugin_id(), || Box::new(PolicyPlugin))?;
    catalog.register_fn(BlackboardPlugin::plugin_id(), || Box::new(BlackboardPlugin))?;
    catalog.register_fn(OpenAiModelPlugin::plugin_id(), || {
        Box::new(OpenAiModelPlugin)
    })?;
    catalog.register_fn(DemoModelPlugin::plugin_id(), || Box::new(DemoModelPlugin))?;
    catalog.register_fn(ReactRunnerPlugin::plugin_id(), || {
        Box::new(ReactRunnerPlugin)
    })?;
    catalog.register_fn(FeedbackPlugin::plugin_id(), || Box::new(FeedbackPlugin))?;
    catalog.register_fn(RuntimeCapabilitiesPlugin::plugin_id(), || {
        Box::new(RuntimeCapabilitiesPlugin)
    })?;
    catalog.register_fn(ModelCompactorPlugin::plugin_id(), || {
        Box::new(ModelCompactorPlugin)
    })?;
    catalog.register_fn(LocalCredentialPlugin::plugin_id(), || {
        Box::new(LocalCredentialPlugin)
    })?;
    Ok(catalog)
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
/// This is the entry point for tests and embedders that extend [`default_catalog`].
///
/// # Errors
///
/// Propagates catalog or reconciliation errors.
pub async fn boot_kernel_with_catalog(
    catalog: PluginCatalog,
    profile: ProfileDocument,
) -> Result<Arc<Kernel>, KernelError> {
    let kernel = Arc::new(Kernel::new(catalog));
    kernel
        .root_scope()
        .provide_local::<Kernel>(Arc::clone(&kernel))?;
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
                        // Drain already-queued events (e.g. final PluginDisposed / reconcile)
                        // before leaving when the root scope is disposed.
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
