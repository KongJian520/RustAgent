//! Application wiring assembling the built-in [`PluginCatalog`] and booting the [`Kernel`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use harness_context::ContextPlugin;
use harness_kernel::{Kernel, KernelError, PluginCatalog, ProfileDocument, ReloadMode};
use harness_orch_blackboard::BlackboardPlugin;
use harness_policy::PolicyPlugin;
use harness_provider::{DemoModelPlugin, OpenAiModelPlugin};
use harness_runner_react::ReactRunnerPlugin;
use harness_storage_jsonl::{JsonlAuditSink, JsonlStoragePlugin};
use harness_storage_sqlite::SqliteStoragePlugin;
use harness_tools_local::LocalToolsPlugin;
use harness_web::WebConsolePlugin;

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
    catalog.register_fn(LocalToolsPlugin::plugin_id(), || Box::new(LocalToolsPlugin))?;
    catalog.register_fn(PolicyPlugin::plugin_id(), || Box::new(PolicyPlugin))?;
    catalog.register_fn(BlackboardPlugin::plugin_id(), || Box::new(BlackboardPlugin))?;
    catalog.register_fn(OpenAiModelPlugin::plugin_id(), || {
        Box::new(OpenAiModelPlugin)
    })?;
    catalog.register_fn(DemoModelPlugin::plugin_id(), || Box::new(DemoModelPlugin))?;
    catalog.register_fn(ReactRunnerPlugin::plugin_id(), || {
        Box::new(ReactRunnerPlugin)
    })?;
    catalog.register_fn(WebConsolePlugin::plugin_id(), || Box::new(WebConsolePlugin))?;
    Ok(catalog)
}

/// Builds a self-contained demo profile using `data_root` for storage and `bind_addr` for HTTP.
///
/// # Errors
///
/// Returns [`KernelError::ProfileParse`] if the generated TOML cannot be parsed.
pub fn build_demo_profile(
    data_root: &Path,
    bind_addr: &str,
    chunk_delay_ms: u64,
) -> Result<ProfileDocument, KernelError> {
    let sessions_dir = data_root.join("sessions");
    let db_path = data_root.join("state.db");
    let raw = format!(
        r#"
[plugins."storage.jsonl"]
enabled = true
data_dir = "{}"

[plugins."storage.sqlite"]
enabled = true
db_path = "{}"

[plugins."context.default"]
enabled = true
max_context_tokens = 64000
compaction_threshold_ratio = 0.8

[plugins."provider.demo"]
enabled = true
chunk_delay_ms = {chunk_delay_ms}

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 16

[plugins."web.console"]
enabled = true
bind_addr = "{bind_addr}"
"#,
        sessions_dir.display(),
        db_path.display()
    );
    ProfileDocument::from_toml_str(&raw)
}

/// Instantiates a [`Kernel`] with [`default_catalog`], exposes it on its root scope for live
/// inspection/hot-reconcile, and reconciles it to `profile`.
///
/// # Errors
///
/// Propagates catalog or reconciliation errors.
pub async fn boot_kernel(profile: ProfileDocument) -> Result<Arc<Kernel>, KernelError> {
    let kernel = Arc::new(Kernel::new(default_catalog()?));
    kernel
        .root_scope()
        .provide_local::<Kernel>(Arc::clone(&kernel))?;
    if harness_protocol::audit_sink_installed() {
        let root_scope_id = kernel.root_scope().id();
        let mut kernel_events = kernel
            .root_scope()
            .bus()
            .subscribe::<harness_kernel::KernelEvent>();
        tokio::spawn(async move {
            loop {
                match kernel_events.recv().await {
                    Ok(event) => {
                        if let Ok(value) = serde_json::to_value(&*event) {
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
                    }
                    Err(harness_kernel::BusRecvError::Lagged { .. }) => {}
                    Err(_) => break,
                }
            }
        });
    }
    kernel
        .reconcile(profile, ReloadMode::Drain(Duration::from_secs(5)))
        .await?;
    Ok(kernel)
}
