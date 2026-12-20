//! Local action layer: filesystem/shell tools, canonical workspace boundaries, and
//! artifact spilling. Registers a [`ToolRegistry`] and a [`WorkspaceView`] into its scope.

mod fs_tools;
mod registry;
mod settings;
mod shell;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{Tool, ToolRegistry, WorkspaceAccess, WorkspaceView, capability};
use serde::Deserialize;

pub use fs_tools::{FsEditTool, FsListTool, FsReadTool, FsSearchTool, FsWriteTool};
pub use registry::LocalToolRegistry;
pub use settings::ToolSettings;
pub use shell::ShellExecTool;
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

/// Configuration table deserialized for `tools.local`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LocalToolsConfig {
    /// Workspace root directory; resolves relative to the process working directory.
    pub workspace_root: String,
    /// Directory for spilled tool output; relative paths resolve against the workspace root.
    pub artifacts_dir: String,
    /// Inline byte budget before output is spilled to an artifact.
    pub max_inline_output_bytes: usize,
    /// Default shell timeout in seconds.
    pub default_timeout_secs: u64,
    /// Hard upper bound for shell timeouts in seconds.
    pub max_timeout_secs: u64,
    /// Default maximum lines returned by `fs_read`.
    pub max_read_lines: usize,
    /// Maximum characters kept per line by `fs_read` / `fs_search`.
    pub max_line_chars: usize,
    /// Default maximum matches returned by `fs_search`.
    pub max_search_results: usize,
    /// Maximum size of a single file scanned by `fs_search`.
    pub max_search_file_bytes: u64,
}

impl Default for LocalToolsConfig {
    fn default() -> Self {
        Self {
            workspace_root: default_workspace_root(),
            artifacts_dir: default_artifacts_dir(),
            max_inline_output_bytes: default_max_inline_output_bytes(),
            default_timeout_secs: default_timeout_secs(),
            max_timeout_secs: default_max_timeout_secs(),
            max_read_lines: default_max_read_lines(),
            max_line_chars: default_max_line_chars(),
            max_search_results: default_max_search_results(),
            max_search_file_bytes: default_max_search_file_bytes(),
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
            std::fs::create_dir_all(&artifacts_dir)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;

            let default_timeout_secs = cfg.default_timeout_secs.max(1);
            let settings = Arc::new(ToolSettings {
                artifacts_dir,
                max_inline_output_bytes: cfg.max_inline_output_bytes,
                default_timeout: Duration::from_secs(default_timeout_secs),
                max_timeout: Duration::from_secs(cfg.max_timeout_secs.max(default_timeout_secs)),
                max_read_lines: cfg.max_read_lines.max(1),
                max_line_chars: cfg.max_line_chars.max(80),
                max_search_results: cfg.max_search_results.max(1),
                max_search_file_bytes: cfg.max_search_file_bytes.max(1024),
            });

            let tools: Vec<Arc<dyn Tool>> = vec![
                Arc::new(FsReadTool::new(Arc::clone(&settings))),
                Arc::new(FsWriteTool),
                Arc::new(FsEditTool),
                Arc::new(FsListTool::new(Arc::clone(&settings))),
                Arc::new(FsSearchTool::new(Arc::clone(&settings))),
                Arc::new(ShellExecTool::new(Arc::clone(&settings))),
            ];

            let registry = Arc::new(LocalToolRegistry::new());
            let mut names = Vec::with_capacity(tools.len());
            for tool in tools {
                names.push(tool.spec().name);
                registry
                    .register(tool)
                    .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            }

            scope.provide::<dyn WorkspaceView>(Arc::new(workspace))?;
            scope.provide::<dyn ToolRegistry>(registry)?;
            tracing::info!(
                workspace = %root.display(),
                artifacts = %settings.artifacts_dir.display(),
                tools = ?names,
                "mounted tools.local"
            );
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use harness_protocol::{
        AgentId, ProtocolError, SessionId, ToolCallId, ToolExecContext, ToolInvocation,
        ToolMutability, ToolStatus, WorkspaceView,
    };
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("harness-tools-{tag}-{nanos}"));
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    fn harness(root: &Path) -> (Arc<LocalWorkspace>, ToolSettings) {
        let ws =
            Arc::new(LocalWorkspace::new(root, WorkspaceAccess::ReadWrite).expect("workspace"));
        let settings = ToolSettings {
            artifacts_dir: ws.root().join(".artifacts"),
            max_inline_output_bytes: 512,
            default_timeout: Duration::from_secs(5),
            max_timeout: Duration::from_secs(10),
            max_read_lines: 200,
            max_line_chars: 500,
            max_search_results: 20,
            max_search_file_bytes: 1024 * 1024,
        };
        std::fs::create_dir_all(&settings.artifacts_dir).expect("artifacts dir");
        (ws, settings)
    }

    fn context(ws: Arc<LocalWorkspace>) -> ToolExecContext {
        ToolExecContext {
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            workspace: ws,
            cancel: CancellationToken::new(),
            output_sink: None,
        }
    }

    fn invocation(tool: &str, arguments: serde_json::Value) -> ToolInvocation {
        ToolInvocation {
            call_id: ToolCallId::new(format!("call-test-{}", uuid_like())),
            tool: tool.into(),
            arguments,
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            mutability: ToolMutability::ReadOnly,
        }
    }

    fn uuid_like() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    }

    #[tokio::test]
    async fn write_read_edit_list_search_roundtrip() {
        let root = temp_root("roundtrip");
        let (ws, settings) = harness(&root);
        let ctx = context(Arc::clone(&ws));
        let writer = FsWriteTool;
        let reader = FsReadTool::new(Arc::new(settings.clone()));
        let editor = FsEditTool;
        let lister = FsListTool::new(Arc::new(settings.clone()));
        let searcher = FsSearchTool::new(Arc::new(settings));

        let written = writer
            .execute(
                invocation(
                    "fs_write",
                    json!({"path": "src/a.txt", "content": "alpha\nbeta\ngamma\n"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("write");
        assert_eq!(written.status, ToolStatus::Success, "{}", written.content);

        editor
            .execute(
                invocation(
                    "fs_edit",
                    json!({"path": "src/a.txt", "old_string": "beta", "new_string": "BETA"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("edit");

        let read = reader
            .execute(
                invocation("fs_read", json!({"path": "src/a.txt", "start_line": 2})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("read");
        assert!(read.content.contains("2│BETA"), "{}", read.content);
        assert!(read.content.contains("gamma"), "{}", read.content);

        let listing = lister
            .execute(invocation("fs_list", json!({"path": "src"})), ctx.clone())
            .await
            .expect("list");
        assert!(listing.content.contains("a.txt"), "{}", listing.content);

        let found = searcher
            .execute(
                invocation("fs_search", json!({"pattern": "BET."})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("search");
        assert!(found.content.contains("src/a.txt:2"), "{}", found.content);

        assert!(matches!(
            ws.resolve_path(Path::new("../escape.txt")),
            Err(ProtocolError::WorkspaceBoundary { .. })
        ));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn spill_large_output_to_artifact_and_preview() {
        let root = temp_root("spill");
        let (ws, settings) = harness(&root);
        let shell = ShellExecTool::new(Arc::new(settings));
        let out = shell
            .execute(
                invocation(
                    "shell_exec",
                    json!({"command": "python3 -c \"print('abcdefghij' * 500)\""}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell");
        assert_eq!(out.status, ToolStatus::Success, "{}", out.content);
        let artifact = out.artifact_path.expect("artifact path");
        assert!(artifact.exists());
        let content = std::fs::read_to_string(&artifact).expect("read artifact");
        assert!(content.len() > 5000);
        assert!(
            out.content.len() < 900,
            "preview too large: {}",
            out.content.len()
        );
        assert!(out.content.contains("truncated"));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn shell_timeout_and_nonzero_exit() {
        let root = temp_root("shell");
        let (ws, settings) = harness(&root);
        let shell = ShellExecTool::new(Arc::new(settings));
        let failed = shell
            .execute(
                invocation("shell_exec", json!({"command": "echo oops >&2; exit 7"})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell");
        assert_eq!(failed.status, ToolStatus::Error);
        assert!(
            failed.content.contains("exit_code: 7"),
            "{}",
            failed.content
        );
        assert!(failed.content.contains("oops"), "{}", failed.content);

        let start = std::time::Instant::now();
        let timed_out = shell
            .execute(
                invocation(
                    "shell_exec",
                    json!({"command": "sleep 30", "timeout_secs": 1}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell");
        assert!(
            timed_out.content.contains("timed out"),
            "{}",
            timed_out.content
        );
        assert!(start.elapsed() < Duration::from_secs(8));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
