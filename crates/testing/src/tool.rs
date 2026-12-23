//! Scriptable [`Tool`] test double supporting recording, errors, gating, and cancellation.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use harness_kernel::BoxFuture;
use harness_protocol::{
    AgentId, ConcurrencyClass, ProtocolError, SessionId, Tool, ToolCallId, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolSpec,
};
use tokio::sync::Notify;

/// Scripted behavior executed by a single [`FakeTool`] invocation.
#[derive(Debug)]
pub enum FakeToolBehavior {
    /// Returns [`ToolOutput::ok`].
    Ok(String),
    /// Returns [`ToolOutput::error`].
    Error(String),
    /// Returns [`ToolOutput::denied`].
    Denied(String),
    /// Returns an arbitrary pre-built [`ToolOutput`].
    Output(ToolOutput),
    /// Returns a protocol-level [`ProtocolError`].
    ProtocolErr(ProtocolError),
    /// Blocks until the invocation's [`CancellationToken`](tokio_util::sync::CancellationToken) fires.
    BlockUntilCancelled,
    /// Waits for `gate` notification (or cancellation) before returning `output`.
    WaitGate {
        /// Notification barrier released by the test.
        gate: Arc<Notify>,
        /// Output returned once `gate` is notified.
        output: ToolOutput,
    },
}

/// Snapshot of a single invocation received by [`FakeTool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedToolCall {
    /// Correlating call identifier.
    pub call_id: ToolCallId,
    /// Invoked tool name.
    pub tool: String,
    /// Raw JSON arguments passed to the tool.
    pub arguments: serde_json::Value,
    /// Calling session identifier.
    pub session_id: SessionId,
    /// Calling agent identifier.
    pub agent_id: AgentId,
}

/// Scriptable [`Tool`] test double with call recording and deterministic failure/blocking modes.
#[derive(Debug, Clone)]
pub struct FakeTool {
    spec: ToolSpec,
    behaviors: Arc<Mutex<VecDeque<FakeToolBehavior>>>,
    default_output: ToolOutput,
    calls: Arc<Mutex<Vec<RecordedToolCall>>>,
}

impl FakeTool {
    /// Creates a read-only, parallel-safe fake tool named `name` with an empty object schema.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        Self::with_spec(ToolSpec {
            description: format!("Fake test tool `{name}`"),
            name,
            input_schema: serde_json::json!({ "type": "object" }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        })
    }

    /// Creates a fake tool with an explicit [`ToolSpec`].
    #[must_use]
    pub fn with_spec(spec: ToolSpec) -> Self {
        Self {
            spec,
            behaviors: Arc::new(Mutex::new(VecDeque::new())),
            default_output: ToolOutput::ok("ok"),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Overrides the tool's [`ToolMutability`].
    #[must_use]
    pub fn with_mutability(mut self, mutability: ToolMutability) -> Self {
        self.spec.mutability = mutability;
        self
    }

    /// Overrides the tool's [`ConcurrencyClass`].
    #[must_use]
    pub fn with_concurrency(mut self, concurrency: ConcurrencyClass) -> Self {
        self.spec.concurrency = concurrency;
        self
    }

    /// Sets the fallback [`ToolOutput`] returned after all queued behaviors are consumed.
    #[must_use]
    pub fn with_default_output(mut self, output: ToolOutput) -> Self {
        self.default_output = output;
        self
    }

    /// Queues a single scripted behavior (builder form).
    #[must_use]
    pub fn with_behavior(self, behavior: FakeToolBehavior) -> Self {
        self.push_behavior(behavior);
        self
    }

    /// Queues multiple scripted behaviors in execution order (builder form).
    #[must_use]
    pub fn with_behaviors(self, behaviors: impl IntoIterator<Item = FakeToolBehavior>) -> Self {
        self.behaviors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(behaviors);
        self
    }

    /// Appends a scripted behavior at runtime.
    pub fn push_behavior(&self, behavior: FakeToolBehavior) {
        self.behaviors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(behavior);
    }

    /// Returns a snapshot of all recorded invocations in call order.
    #[must_use]
    pub fn recorded_calls(&self) -> Vec<RecordedToolCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Returns the total number of invocations recorded so far.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

impl Tool for FakeTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(RecordedToolCall {
                    call_id: call.call_id,
                    tool: call.tool,
                    arguments: call.arguments,
                    session_id: call.session_id,
                    agent_id: call.agent_id,
                });

            let behavior = self
                .behaviors
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();

            match behavior {
                Some(FakeToolBehavior::Ok(content)) => Ok(ToolOutput::ok(content)),
                Some(FakeToolBehavior::Error(content)) => Ok(ToolOutput::error(content)),
                Some(FakeToolBehavior::Denied(reason)) => Ok(ToolOutput::denied(reason)),
                Some(FakeToolBehavior::Output(output)) => Ok(output),
                Some(FakeToolBehavior::ProtocolErr(err)) => Err(err),
                Some(FakeToolBehavior::BlockUntilCancelled) => {
                    ctx.cancel.cancelled().await;
                    Err(ProtocolError::Cancelled)
                }
                Some(FakeToolBehavior::WaitGate { gate, output }) => {
                    tokio::select! {
                        () = ctx.cancel.cancelled() => Err(ProtocolError::Cancelled),
                        () = gate.notified() => Ok(output),
                    }
                }
                None => Ok(self.default_output.clone()),
            }
        })
    }
}
