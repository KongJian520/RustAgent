//! Kernel plugin exposing the blackboard dispatcher as the protocol [`Orchestrator`] capability.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{AgentRunner, ProtocolError, WorkspaceAccess, WorkspaceView, capability};

use crate::{Board, DispatcherConfig, OrchestrationError, Orchestrator, RunReport};

use crate::dispatcher::run;
use crate::executor::RunnerTaskExecutor;

/// Canonical plugin identifier for the blackboard orchestrator plugin.
pub const PLUGIN_ID: &str = "orch.blackboard";

/// Kernel plugin that wires the dispatcher to the scope-resolved [`AgentRunner`].
#[derive(Debug, Default)]
pub struct BlackboardPlugin;

impl BlackboardPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

/// Minimal rooted workspace view used to isolate one challenge project's working directory.
/// `shell_exec` still runs inside the container, but relative paths and default cwd are
/// rooted at the challenge workspace.
struct ChallengeWorkspace {
    root: PathBuf,
}

impl ChallengeWorkspace {
    fn create(root: &Path) -> Result<Self, OrchestrationError> {
        std::fs::create_dir_all(root).map_err(|err| {
            OrchestrationError::Board(format!(
                "cannot create challenge workspace `{}`: {err}",
                root.display()
            ))
        })?;
        let root = std::fs::canonicalize(root).map_err(|err| {
            OrchestrationError::Board(format!(
                "cannot canonicalize challenge workspace `{}`: {err}",
                root.display()
            ))
        })?;
        Ok(Self { root })
    }
}

impl WorkspaceView for ChallengeWorkspace {
    fn root(&self) -> &Path {
        &self.root
    }

    fn access(&self) -> WorkspaceAccess {
        WorkspaceAccess::ReadWrite
    }

    fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.root.join(candidate)
        };
        let mut normalized = PathBuf::new();
        for component in joined.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    normalized.pop();
                }
                other => normalized.push(other.as_os_str()),
            }
        }
        if normalized.starts_with(&self.root) {
            Ok(normalized)
        } else {
            Err(ProtocolError::WorkspaceBoundary {
                path: candidate.display().to_string(),
            })
        }
    }
}

struct BlackboardOrchestrator {
    scope: Scope,
    runner: Arc<dyn AgentRunner>,
}

impl Orchestrator for BlackboardOrchestrator {
    fn run<'a>(
        &'a self,
        board: &'a mut Board,
        config: &'a DispatcherConfig,
    ) -> BoxFuture<'a, Result<RunReport, OrchestrationError>> {
        Box::pin(async move {
            let (base_scope, owns_scope) = match &config.workspace_root {
                Some(root) => {
                    let workspace = ChallengeWorkspace::create(root)?;
                    let child = self
                        .scope
                        .fork("orch:challenge")
                        .map_err(ProtocolError::from)?;
                    child
                        .provide_local::<dyn WorkspaceView>(Arc::new(workspace))
                        .map_err(ProtocolError::from)?;
                    (child, true)
                }
                None => (self.scope.clone(), false),
            };
            let executor = RunnerTaskExecutor::new(base_scope.clone(), Arc::clone(&self.runner));
            let report = run(&executor, config, board).await;
            if owns_scope {
                base_scope.dispose().await;
            }
            report
        })
    }
}

impl Plugin for BlackboardPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        Ok(PluginManifest::new(Self::plugin_id())
            .provides(capability::key(capability::ORCHESTRATOR))
            .requires(capability::key(capability::AGENT_RUNNER)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        _config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let runner = scope.require::<dyn AgentRunner>()?;
            scope.provide::<dyn Orchestrator>(Arc::new(BlackboardOrchestrator {
                scope: scope.clone(),
                runner,
            }))?;
            tracing::info!("mounted orch.blackboard");
            Ok(())
        })
    }
}
