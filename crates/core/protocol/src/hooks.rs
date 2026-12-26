//! Strongly typed [`harness_kernel::HookPoint`] definitions for the agent lifecycle.

use harness_kernel::HookPoint;

use crate::context::{CompactionOutcome, CompactionRequest, ContextAssembleRequest};
use crate::error::ProtocolError;
use crate::model::{ChatRequest, ModelResponse};
use crate::tool::{ToolInvocation, ToolOutput};

/// Intercepts a [`ContextAssembleRequest`] before sections are sorted, budgeted, and compacted.
///
/// Plugins (such as skills, project rules, or memory) attach here to contribute
/// [`crate::ContextSection`] entries (e.g. [`crate::ContextSectionKind::WorkspaceRules`])
/// so they participate in cache-stable ordering and token budgeting.
#[derive(Debug, Clone, Copy)]
pub struct BeforeAssembleHook;

impl HookPoint for BeforeAssembleHook {
    type Payload = ContextAssembleRequest;
    type ShortCircuit = ContextAssembleRequest;
    type Error = ProtocolError;
}

/// Intercepts a [`ChatRequest`] right before dispatching it to a [`crate::ModelProvider`].
///
/// Interceptors may mutate the request (e.g. inject rules, trim tokens), short-circuit with a
/// cached/mocked [`ModelResponse`], or abort with [`ProtocolError`].
#[derive(Debug, Clone, Copy)]
pub struct BeforeModelHook;

impl HookPoint for BeforeModelHook {
    type Payload = ChatRequest;
    type ShortCircuit = ModelResponse;
    type Error = ProtocolError;
}

/// Intercepts a materialized [`ModelResponse`] after a model step finishes.
#[derive(Debug, Clone, Copy)]
pub struct AfterModelHook;

impl HookPoint for AfterModelHook {
    type Payload = ModelResponse;
    type ShortCircuit = ();
    type Error = ProtocolError;
}

/// Intercepts a [`ToolInvocation`] prior to tool execution.
///
/// Primary attachment point for `harness-policy` (rules, approval memory, suspend/resume gate).
/// Returning `InterceptOutcome::ShortCircuit(ToolOutput)` bypasses actual execution (e.g. cached
/// result or soft policy denial returned to the model).
#[derive(Debug, Clone, Copy)]
pub struct BeforeToolHook;

impl HookPoint for BeforeToolHook {
    type Payload = ToolInvocation;
    type ShortCircuit = ToolOutput;
    type Error = ProtocolError;
}

/// Context payload delivered to [`AfterToolHook`] interceptors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResultContext {
    /// The invocation that was executed.
    pub invocation: ToolInvocation,
    /// Output produced by the tool (may be truncated or annotated by interceptors).
    pub output: ToolOutput,
}

/// Intercepts a tool execution result before it is appended to model history.
#[derive(Debug, Clone, Copy)]
pub struct AfterToolHook;

impl HookPoint for AfterToolHook {
    type Payload = ToolResultContext;
    type ShortCircuit = ToolOutput;
    type Error = ProtocolError;
}

/// Intercepts context compaction requests when history exceeds configured token budgets.
#[derive(Debug, Clone, Copy)]
pub struct OnCompactionHook;

impl HookPoint for OnCompactionHook {
    type Payload = CompactionRequest;
    type ShortCircuit = CompactionOutcome;
    type Error = ProtocolError;
}
