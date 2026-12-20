//! Kernel plugin exposing the blackboard dispatcher as the protocol [`Orchestrator`] capability.

use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{
    AgentRunner, Board, DispatcherConfig, OrchestrationError, Orchestrator, RunReport, capability,
};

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
            let executor = RunnerTaskExecutor::new(self.scope.clone(), Arc::clone(&self.runner));
            run(&executor, config, board).await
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
