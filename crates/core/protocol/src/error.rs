//! Domain error types shared across protocol trait boundaries.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::id::{AgentId, ApprovalId, SessionId, TaskId, ToolCallId};

/// Structured classification for upstream model provider errors.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderErrorKind {
    /// Unclassified provider error.
    #[default]
    Unknown,
    /// Prompt or total token count exceeded the model's context window.
    ContextLimit,
    /// HTTP request body exceeded the provider's payload size limit (e.g. HTTP 413).
    PayloadTooLarge,
    /// Transient transport, rate-limit (429), or 5xx failure.
    Transient,
    /// Streaming response ended before emitting a finish reason or `[DONE]` marker.
    StreamTruncated,
    /// Streaming SSE payload was malformed or contained invalid UTF-8.
    StreamDecode,
}

/// Errors returned across cross-plugin protocol boundaries.
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum ProtocolError {
    /// Upstream model provider failure.
    #[error("model error: {message}")]
    Model {
        /// Human-readable error details.
        message: String,
        /// Whether retrying the request may succeed.
        retryable: bool,
    },

    /// Classified upstream model provider failure enabling structured emergency recovery.
    #[error("model error ({kind:?}): {message}")]
    ModelClassified {
        /// Structured error classification.
        kind: ProviderErrorKind,
        /// Human-readable error details.
        message: String,
        /// Whether retrying the request may succeed.
        retryable: bool,
    },

    /// Tool validation or execution failure.
    #[error("tool `{tool}` failed: {message}")]
    Tool {
        /// Tool name.
        tool: String,
        /// Optional call identifier.
        call_id: Option<ToolCallId>,
        /// Failure details.
        message: String,
    },

    /// Requested tool does not exist in the active scope.
    #[error("tool `{name}` not found")]
    ToolNotFound {
        /// Missing tool name.
        name: String,
    },

    /// Workspace path attempted to escape the allowed root boundary.
    #[error("path `{path}` escapes workspace root")]
    WorkspaceBoundary {
        /// Offending path representation.
        path: String,
    },

    /// Policy engine explicitly denied an operation.
    #[error("policy denied `{operation}`: {reason}")]
    PolicyDenied {
        /// Denied operation or tool name.
        operation: String,
        /// Explanation provided by the rule or human reviewer.
        reason: String,
    },

    /// A pending approval request was cancelled or timed out.
    #[error("approval `{approval_id}` cancelled")]
    ApprovalCancelled {
        /// Identifier of the cancelled approval request.
        approval_id: ApprovalId,
    },

    /// Storage backend failure (JSONL or SQLite).
    #[error("storage error: {message}")]
    Storage {
        /// Failure details.
        message: String,
    },

    /// Referenced session was not found.
    #[error("session `{session_id}` not found")]
    SessionNotFound {
        /// Missing session identifier.
        session_id: SessionId,
    },

    /// Referenced agent was not found.
    #[error("agent `{agent_id}` not found")]
    AgentNotFound {
        /// Missing agent identifier.
        agent_id: AgentId,
    },

    /// Referenced task was not found or failed an optimistic-lock transition.
    #[error("task `{task_id}` error: {message}")]
    Task {
        /// Task identifier.
        task_id: TaskId,
        /// Failure details.
        message: String,
    },

    /// Context assembly or compaction failure.
    #[error("context error: {message}")]
    Context {
        /// Failure details.
        message: String,
    },

    /// UI panel rendering or action error.
    #[error("ui panel `{panel_id}` error: {message}")]
    Ui {
        /// Panel identifier.
        panel_id: String,
        /// Failure details.
        message: String,
    },

    /// Operation was cancelled via its scope cancellation token.
    #[error("operation cancelled")]
    Cancelled,

    /// Underlying microkernel failure.
    #[error(transparent)]
    Kernel(#[from] harness_kernel::KernelError),
}

impl ProtocolError {
    /// Returns the classified [`ProviderErrorKind`] if this error is a classified model error.
    #[must_use]
    pub const fn provider_error_kind(&self) -> Option<ProviderErrorKind> {
        match self {
            Self::ModelClassified { kind, .. } => Some(*kind),
            _ => None,
        }
    }

    /// Returns `true` when this error indicates the model context limit was exceeded.
    #[must_use]
    pub const fn is_context_limit(&self) -> bool {
        matches!(
            self,
            Self::ModelClassified {
                kind: ProviderErrorKind::ContextLimit,
                ..
            }
        )
    }

    /// Returns `true` when this error indicates the HTTP payload was too large.
    #[must_use]
    pub const fn is_payload_too_large(&self) -> bool {
        matches!(
            self,
            Self::ModelClassified {
                kind: ProviderErrorKind::PayloadTooLarge,
                ..
            }
        )
    }

    /// Returns `true` when this error represents a retryable model stream interruption
    /// or decoding failure (truncated stream, malformed SSE chunk, or transient transport error).
    #[must_use]
    pub const fn is_retryable_stream_error(&self) -> bool {
        matches!(
            self,
            Self::ModelClassified {
                kind: ProviderErrorKind::StreamTruncated
                    | ProviderErrorKind::StreamDecode
                    | ProviderErrorKind::Transient,
                retryable: true,
                ..
            }
        )
    }
}
