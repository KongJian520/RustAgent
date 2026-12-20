//! [`TaskExecutor`] adapter that runs each blackboard task through an [`AgentRunner`] in a
//! fresh child scope with its own session (so worker transcripts never leak into each other).

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_kernel::{BoxFuture, Scope};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ProtocolError, SessionId, TurnId, TurnInput, TurnOutcome,
};

use crate::dispatcher::{TaskExecutor, TaskRequest};

/// Executes tasks with the kernel's configured [`AgentRunner`] (typically `runner.react`).
#[derive(Clone)]
pub struct RunnerTaskExecutor {
    scope: Scope,
    runner: Arc<dyn AgentRunner>,
    role: String,
}

impl RunnerTaskExecutor {
    /// Creates an executor forking worker scopes from `scope` and calling `runner`.
    #[must_use]
    pub fn new(scope: Scope, runner: Arc<dyn AgentRunner>) -> Self {
        Self {
            scope,
            runner,
            role: "blackboard-worker".into(),
        }
    }

    /// Overrides the logical role label recorded in agent contexts.
    #[must_use]
    pub fn with_role(mut self, role: impl Into<String>) -> Self {
        self.role = role.into();
        self
    }
}

impl TaskExecutor for RunnerTaskExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            let worker_scope = self
                .scope
                .fork(format!("blackboard:{}", request.kind))
                .map_err(ProtocolError::from)?;
            let context = AgentContext {
                session_id: SessionId::new(),
                agent_id: AgentId::new(),
                role: self.role.clone(),
                scope: worker_scope.clone(),
            };
            let mut metadata = BTreeMap::new();
            metadata.insert(
                "task_kind".into(),
                serde_json::Value::String(request.kind.to_string()),
            );
            metadata.insert(
                "project_id".into(),
                serde_json::Value::String(request.project_id),
            );
            let turn = TurnInput {
                turn_id: TurnId::new(),
                prompt: request.prompt,
                metadata,
            };
            let outcome = self.runner.run_turn(&context, turn).await;
            worker_scope.dispose().await;
            match outcome? {
                TurnOutcome::Completed(summary)
                | TurnOutcome::MaxStepsReached { partial: summary } => Ok(summary.final_text),
                TurnOutcome::Cancelled { .. } => Err(ProtocolError::Cancelled),
                other => Err(ProtocolError::Tool {
                    tool: "blackboard-dispatcher".into(),
                    call_id: None,
                    message: format!("unexpected turn outcome: {other:?}"),
                }),
            }
        })
    }
}
