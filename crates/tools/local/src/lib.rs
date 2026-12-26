//! Local action layer: filesystem/shell tools, canonical workspace boundaries, and
//! artifact spilling. Registers a [`ToolRegistry`] and a [`WorkspaceView`] into its scope.

mod artifact;
mod backend;
mod catalog;
mod cli_tools;
mod exec;
mod fs_tools;
mod registry;
mod session;
mod settings;
#[cfg(test)]
mod tests;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{
    define_settings, BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope,
    SettingsScope, SettingsSection, SettingsSectionSchema,
};
use harness_protocol::{capability, Tool, ToolRegistry, WorkspaceAccess, WorkspaceView};

pub use artifact::ArtifactReadTool;
pub use backend::ExecutionBackend;
pub use catalog::{
    ToolLoadTool, ToolSearchTool, ToolUnloadTool, TOOL_LOAD, TOOL_SEARCH, TOOL_UNLOAD,
};
pub use cli_tools::{CliTool, CliToolDef};
pub use exec::ExecCommandTool;
pub use fs_tools::{FsEditTool, FsListTool, FsReadTool, FsSearchTool, FsWriteTool};
pub use registry::{LocalToolRegistry, ToolCatalogError};
pub use session::{
    SessionCloseTool, SessionManager, SessionReadTool, SessionSendTool, SessionStartTool,
    SESSION_CLOSE, SESSION_READ, SESSION_SEND, SESSION_START,
};
pub use settings::ToolSettings;
pub use workspace::LocalWorkspace;

/// Canonical plugin identifier for the local tools plugin.
pub const PLUGIN_ID: &str = "tools.local";

const fn default_max_inline_output_bytes() -> usize {
    16 * 1024
}

const fn default_timeout_secs() -> u64 {
    60
}

const fn default_max_timeout_secs() -> u64 {
    600
}

const fn default_max_read_lines() -> usize {
    400
}

const fn default_max_line_chars() -> usize {
    2_000
}

const fn default_max_search_results() -> usize {
    120
}

const fn default_max_search_file_bytes() -> u64 {
    2 * 1024 * 1024
}

fn default_workspace_root() -> String {
    ".".into()
}

fn default_artifacts_dir() -> String {
    ".harness/artifacts".into()
}

define_settings! {
    /// Configuration table deserialized for `tools.local`.
    pub struct LocalToolsConfig {
        plugin = PLUGIN_ID,
        scope = SettingsScope::Workspace,
        fields {
            /// Workspace root directory; resolves relative to the process working directory.
            pub workspace_root: String = default_workspace_root(),
            /// Directory for spilled tool output; relative paths resolve against the workspace root.
            pub artifacts_dir: String = default_artifacts_dir(),
            /// Inline byte budget before output is spilled to an artifact.
            pub max_inline_output_bytes: usize = default_max_inline_output_bytes(),
            /// Default shell timeout in seconds.
            pub default_timeout_secs: u64 = default_timeout_secs(),
            /// Hard upper bound for shell timeouts in seconds.
            pub max_timeout_secs: u64 = default_max_timeout_secs(),
            /// Default maximum lines returned by `fs_read`.
            pub max_read_lines: usize = default_max_read_lines(),
            /// Maximum characters kept per line by `fs_read` / `fs_search`.
            pub max_line_chars: usize = default_max_line_chars(),
            /// Default maximum matches returned by `fs_search`.
            pub max_search_results: usize = default_max_search_results(),
            /// Maximum size of a single file scanned by `fs_search`.
            pub max_search_file_bytes: u64 = default_max_search_file_bytes(),
            /// Opt-in gate for persistent interactive session tools (`session_*`).
            /// Keep `false` outside trusted sandbox/benchmark environments because interactive stdin
            /// bypasses command-level policy rules after `session_start`.
            pub enable_sessions: bool = false,
            /// Process execution backend (`local` | `docker`).
            pub execution_backend: String = "local".into(),
            /// Docker image used when `execution_backend = "docker"`.
            pub docker_image: String = "ubuntu:24.04".into(),
            /// Docker network mode used when `execution_backend = "docker"`.
            pub docker_network: String = "bridge".into(),
            /// Mount container rootfs read-only when `execution_backend = "docker"`.
            pub docker_read_only_root: bool = false,
            /// Drop all Linux capabilities (`--cap-drop=ALL`) for Docker executions.
            pub docker_drop_all_caps: bool = true,
            /// Enable `--security-opt=no-new-privileges:true` for Docker executions.
            pub docker_no_new_privileges: bool = true,
            /// Add `--add-host=host.docker.internal:host-gateway` for Docker executions.
            pub docker_allow_host_gateway: bool = false,
            /// Optional Docker memory limit (e.g. `"2g"`).
            pub docker_memory_limit: Option<String> = Some("2g".into()),
            /// Optional Docker CPU limit (e.g. `"2"`).
            pub docker_cpus: Option<String> = Some("2".into()),
            /// Optional Docker PID limit (e.g. `256`).
            pub docker_pids_limit: Option<u32> = Some(256),
        }
    }
}

impl LocalToolsConfig {
    fn parse(config: &toml::Table) -> Result<Self, KernelError> {
        toml::Value::Table(config.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: LocalToolsPlugin::plugin_id(),
                source,
            })
    }

    fn build_tool_settings(&self, artifacts_dir: PathBuf) -> Arc<ToolSettings> {
        let default_timeout_secs = self.default_timeout_secs.max(1);
        let execution_backend = if self.execution_backend.eq_ignore_ascii_case("docker") {
            ExecutionBackend::Docker {
                image: if self.docker_image.trim().is_empty() {
                    "ubuntu:24.04".into()
                } else {
                    self.docker_image.trim().to_owned()
                },
                network: if self.docker_network.trim().is_empty() {
                    "bridge".into()
                } else {
                    self.docker_network.trim().to_owned()
                },
                read_only_root: self.docker_read_only_root,
                drop_all_caps: self.docker_drop_all_caps,
                no_new_privileges: self.docker_no_new_privileges,
                allow_host_gateway: self.docker_allow_host_gateway,
                memory_limit: self.docker_memory_limit.clone(),
                cpus: self.docker_cpus.clone(),
                pids_limit: self.docker_pids_limit,
            }
        } else {
            ExecutionBackend::Local
        };
        Arc::new(ToolSettings {
            artifacts_dir,
            max_inline_output_bytes: self.max_inline_output_bytes,
            default_timeout: Duration::from_secs(default_timeout_secs),
            max_timeout: Duration::from_secs(self.max_timeout_secs.max(default_timeout_secs)),
            max_read_lines: self.max_read_lines.max(1),
            max_line_chars: self.max_line_chars.max(80),
            max_search_results: self.max_search_results.max(1),
            max_search_file_bytes: self.max_search_file_bytes.max(1024),
            execution_backend,
        })
    }
}

/// Kernel plugin mounting the local filesystem and shell tools.
#[derive(Debug, Default)]
pub struct LocalToolsPlugin;

impl LocalToolsPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for LocalToolsPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let _ = LocalToolsConfig::parse(config)?;
        Ok(PluginManifest::new(Self::plugin_id())
            .provides(capability::key(capability::TOOL_REGISTRY))
            .provides(capability::key(capability::WORKSPACE_VIEW)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg = LocalToolsConfig::parse(config)?;

            let workspace = LocalWorkspace::new(&cfg.workspace_root, WorkspaceAccess::ReadWrite)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            let root = workspace.root().to_path_buf();
            let artifacts_raw = PathBuf::from(&cfg.artifacts_dir);
            let artifacts_dir = if artifacts_raw.is_absolute() {
                artifacts_raw
            } else {
                root.join(artifacts_raw)
            };
            tokio::fs::create_dir_all(&artifacts_dir)
                .await
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;

            let settings = cfg.build_tool_settings(artifacts_dir);

            let mut tools: Vec<Arc<dyn Tool>> = vec![
                Arc::new(FsReadTool::new(Arc::clone(&settings))),
                Arc::new(FsWriteTool),
                Arc::new(FsEditTool),
                Arc::new(FsListTool::new(Arc::clone(&settings))),
                Arc::new(FsSearchTool::new(Arc::clone(&settings))),
                Arc::new(ExecCommandTool::new(Arc::clone(&settings))),
                Arc::new(ArtifactReadTool::new(Arc::clone(&settings))),
            ];

            if cfg.enable_sessions {
                let session_manager = SessionManager::new();
                let cleanup_manager = session_manager.clone();
                scope.on_dispose_async(move || async move {
                    cleanup_manager.close_all().await;
                })?;
                tools.extend([
                    Arc::new(SessionStartTool::new(
                        session_manager.clone(),
                        Arc::clone(&settings),
                    )) as Arc<dyn Tool>,
                    Arc::new(SessionSendTool::new(
                        session_manager.clone(),
                        Arc::clone(&settings),
                    )),
                    Arc::new(SessionReadTool::new(
                        session_manager.clone(),
                        Arc::clone(&settings),
                    )),
                    Arc::new(SessionCloseTool::new(session_manager)),
                ]);
            }

            let registry = Arc::new(LocalToolRegistry::new());
            let mut names = Vec::with_capacity(tools.len());
            for tool in tools {
                names.push(tool.spec().name);
                registry
                    .register(tool)
                    .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            }

            // Always-visible meta-tools for lazy discovery of the optional catalog.
            let weak = Arc::downgrade(&registry);
            for tool in [
                Arc::new(ToolSearchTool::new(weak.clone())) as Arc<dyn Tool>,
                Arc::new(ToolLoadTool::new(weak.clone())),
                Arc::new(ToolUnloadTool::new(weak)),
            ] {
                names.push(tool.spec().name);
                registry
                    .register(tool)
                    .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            }

            // Expose the concrete registry + settings locally so optional tool-set plugins
            // (e.g. tools.security-cli) can register their own lazy catalog entries.
            scope.provide::<LocalToolRegistry>(Arc::clone(&registry))?;
            scope.provide::<ToolSettings>(Arc::clone(&settings))?;
            scope.provide::<dyn WorkspaceView>(Arc::new(workspace))?;
            scope.provide::<dyn ToolRegistry>(registry)?;
            log_mounted_tools(&settings, &root, &names);
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(LocalToolsConfig::schema())
    }
}

fn log_mounted_tools(settings: &ToolSettings, root: &std::path::Path, names: &[String]) {
    match &settings.execution_backend {
        ExecutionBackend::Local => {
            tracing::info!(
                backend = "local",
                tools = names.len(),
                workspace = %root.display(),
                "mounted tools.local"
            );
        }
        ExecutionBackend::Docker {
            image,
            network,
            read_only_root,
            drop_all_caps,
            no_new_privileges,
            allow_host_gateway,
            ..
        } => {
            tracing::info!(
                backend = "docker",
                image = %image,
                network = %network,
                read_only_root,
                drop_all_caps,
                no_new_privileges,
                allow_host_gateway,
                tools = names.len(),
                workspace = %root.display(),
                "mounted tools.local"
            );
        }
    }
    tracing::debug!(
        artifacts = %settings.artifacts_dir.display(),
        tools = ?names,
        "tools.local details"
    );
}
