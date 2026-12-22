//! Context engineering contracts for prompt assembly, budgeting, and compaction.

use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::id::{EventId, SessionId};
use crate::model::{ChatMessage, ChatRequest};
use crate::tool::ToolSpec;

/// Ordering tier for prompt sections to keep prompt-cache prefixes stable.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSectionKind {
    /// Stable system instructions placed first for maximum prompt cache hits.
    StaticSystem,
    /// Project rules, skills, or workspace conventions.
    WorkspaceRules,
    /// Dynamic session/agent state (active subagents, task board summary).
    DynamicState,
    /// Conversation history messages and tool observations.
    History,
}

/// A named block of text contributed to prompt construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSection {
    /// Cache-ordering tier.
    pub kind: ContextSectionKind,
    /// Human-readable section identifier.
    pub label: String,
    /// Section body text.
    pub content: String,
}

/// Payload passed through [`crate::BeforeAssembleHook`] prior to section sorting and budgeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextAssembleRequest {
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Prompt sections to be sorted by `(kind, label)` into the leading system message.
    pub sections: Vec<ContextSection>,
    /// Conversation history messages and tool observations.
    pub history: Vec<ChatMessage>,
    /// Tool specifications visible in this model request.
    pub tools: Vec<ToolSpec>,
}

/// Budget telemetry snapshot for UI inspection and compaction triggers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBudget {
    /// Estimated prompt tokens currently in context.
    pub estimated_tokens: u64,
    /// Configured maximum context window tokens.
    pub max_tokens: u64,
    /// Number of messages included in the active window.
    pub message_count: usize,
}

/// Payload passed through `OnCompactionHook` when context exceeds its threshold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionRequest {
    /// Session being compacted.
    pub session_id: SessionId,
    /// Messages eligible for summarization/compaction.
    pub messages: Vec<ChatMessage>,
    /// Current token budget telemetry.
    pub budget: ContextBudget,
}

/// Outcome produced after compacting conversation history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionOutcome {
    /// Replacement condensed summary message.
    pub summary_message: ChatMessage,
    /// Number of older records folded into the summary.
    pub folded_count: usize,
    /// Event identifier of the persisted compaction checkpoint, if stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_event_id: Option<EventId>,
}

/// Service assembling a model [`ChatRequest`] from history, sections, and tool specs.
pub trait ContextAssembler: Send + Sync + 'static {
    /// Builds a [`ChatRequest`] respecting token budgets and cache-friendly ordering.
    fn assemble(
        &self,
        session_id: SessionId,
        sections: Vec<ContextSection>,
        history: Vec<ChatMessage>,
        tools: Vec<ToolSpec>,
    ) -> BoxFuture<'_, Result<(ChatRequest, ContextBudget), ProtocolError>>;
}
