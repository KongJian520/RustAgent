//! Application wiring assembling the built-in [`PluginCatalog`] and booting the [`Kernel`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use harness_context::ContextPlugin;
use harness_kernel::{Kernel, KernelError, PluginCatalog, ProfileDocument, ReloadMode};
use harness_model_openai::{DemoModelPlugin, OpenAiModelPlugin};
use harness_orch_blackboard::BlackboardPlugin;
use harness_policy::PolicyPlugin;
use harness_runner_react::ReactRunnerPlugin;
use harness_storage_jsonl::JsonlStoragePlugin;
use harness_storage_sqlite::SqliteStoragePlugin;
use harness_tools_local::LocalToolsPlugin;
use harness_web::WebConsolePlugin;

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

[plugins."model.demo"]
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
    kernel
        .reconcile(profile, ReloadMode::Drain(Duration::from_secs(5)))
        .await?;
    Ok(kernel)
}
