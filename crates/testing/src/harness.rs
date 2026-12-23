//! Deterministic temporary workspace and kernel/session setup helpers for tests.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_context::{ContextConfig, DefaultContextAssembler};
use harness_kernel::{Kernel, PluginCatalog, Scope};
use harness_protocol::{
    AgentId, ContextAssembler, SessionId, Tool, ToolExecContext, ToolRegistry, WorkspaceAccess,
    WorkspaceView,
};
use harness_tools_local::{LocalToolRegistry, LocalWorkspace};
use tokio_util::sync::CancellationToken;

/// RAII temporary directory removed automatically on drop.
#[derive(Debug)]
pub struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    /// Creates a unique directory under [`std::env::temp_dir`] prefixed with `prefix`.
    ///
    /// # Panics
    ///
    /// Panics if the temporary directory cannot be created.
    #[must_use]
    pub fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("harness-test-{prefix}-{}", SessionId::new()));
        std::fs::create_dir_all(&path).expect("create test temp dir");
        Self { path }
    }

    /// Returns the filesystem path of this temporary directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Builds a [`ToolExecContext`] bound to `workspace_root` with read-write access.
///
/// # Panics
///
/// Panics if `workspace_root` cannot be created or canonicalized.
#[must_use]
pub fn test_exec_context(workspace_root: &Path, cancel: CancellationToken) -> ToolExecContext {
    let workspace = LocalWorkspace::new(workspace_root, WorkspaceAccess::ReadWrite)
        .expect("create test local workspace");
    ToolExecContext {
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        workspace: Arc::new(workspace),
        cancel,
        output_sink: None,
        interceptors: None,
        tool_registry: None,
        tool_executor: None,
    }
}

/// Minimal booted [`Kernel`] fixture with mounted workspace, tool registry, and context assembler.
#[derive(Debug)]
pub struct TestKernelHarness {
    /// Underlying kernel instance.
    pub kernel: Kernel,
    /// Root capability scope.
    pub root: Scope,
    /// Mounted local tool registry.
    pub tools: Arc<LocalToolRegistry>,
    /// Mounted read-write workspace rooted in the temporary directory.
    pub workspace: Arc<LocalWorkspace>,
    temp_dir: TestTempDir,
}

impl TestKernelHarness {
    /// Boots a minimal test kernel with `context_config` and the provided `tools` mounted.
    ///
    /// # Panics
    ///
    /// Panics if the temporary workspace cannot be created, duplicate tool names are supplied,
    /// or registering core test capabilities into the root scope fails.
    #[must_use]
    pub fn boot(prefix: &str, context_config: ContextConfig, tools: Vec<Arc<dyn Tool>>) -> Self {
        let temp_dir = TestTempDir::new(prefix);
        let kernel = Kernel::new(PluginCatalog::new());
        let root = kernel.root_scope();

        let workspace = Arc::new(
            LocalWorkspace::new(temp_dir.path(), WorkspaceAccess::ReadWrite)
                .expect("create harness test workspace"),
        );
        let registry = Arc::new(LocalToolRegistry::new());
        for tool in tools {
            registry.register(tool).expect("register test tool");
        }
        let assembler = Arc::new(DefaultContextAssembler::new(root.clone(), context_config));

        root.provide::<dyn WorkspaceView>(Arc::clone(&workspace) as Arc<dyn WorkspaceView>)
            .expect("provide workspace");
        root.provide::<dyn ToolRegistry>(Arc::clone(&registry) as Arc<dyn ToolRegistry>)
            .expect("provide tool registry");
        root.provide::<dyn ContextAssembler>(assembler)
            .expect("provide context assembler");

        Self {
            kernel,
            root,
            tools: registry,
            workspace,
            temp_dir,
        }
    }

    /// Returns the canonical temporary workspace root path.
    #[must_use]
    pub fn temp_path(&self) -> &Path {
        self.temp_dir.path()
    }
}
