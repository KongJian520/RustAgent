//! Context engineering contracts for prompt assembly, budgeting, and compaction.

use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::id::{EventId, SessionId};
use crate::model::{ChatMessage, ChatRequest, TokenUsage};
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
    /// Dynamic session/agent state (active subagents, progress snapshot, task board summary).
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

/// Source of the token count used to evaluate compaction thresholds.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCountSource {
    /// Local tokenizer estimation fallback.
    #[default]
    Estimated,
    /// Actual prompt token usage reported by the upstream model provider.
    ProviderUsage,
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
    /// Optional most recent provider-reported token usage for real-budget triggering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_usage: Option<TokenUsage>,
}

/// Budget telemetry snapshot for UI inspection and compaction triggers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBudget {
    /// Prompt tokens evaluated for this context assembly.
    pub estimated_tokens: u64,
    /// Effective maximum context window tokens (`min(configured, model_window)`).
    pub max_tokens: u64,
    /// Number of messages included in the active window.
    pub message_count: usize,
    /// Whether history compaction or emergency truncation occurred during this assembly.
    #[serde(default)]
    pub compacted: bool,
    /// Whether the budget trigger used provider-reported usage or local estimation.
    #[serde(default)]
    pub count_source: TokenCountSource,
    /// Number of historical messages dropped/folded during compaction.
    #[serde(default)]
    pub dropped_messages: usize,
    /// Byte length of the generated compaction summary, if any.
    #[serde(default)]
    pub summary_bytes: usize,
    /// Elapsed compaction wall time in milliseconds, if compaction ran.
    #[serde(default)]
    pub compaction_duration_ms: u64,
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

    /// Builds a [`ChatRequest`] with optional provider-reported [`TokenUsage`] from the prior step.
    fn assemble_with_usage(
        &self,
        session_id: SessionId,
        sections: Vec<ContextSection>,
        history: Vec<ChatMessage>,
        tools: Vec<ToolSpec>,
        _last_usage: Option<TokenUsage>,
    ) -> BoxFuture<'_, Result<(ChatRequest, ContextBudget), ProtocolError>> {
        self.assemble(session_id, sections, history, tools)
    }

    /// Emergency in-place compaction invoked when a model request hits context/payload limits.
    ///
    /// Returns the number of older messages folded.
    fn emergency_compact(
        &self,
        _history: &mut Vec<ChatMessage>,
        _keep_recent: usize,
        _max_tool_bytes: usize,
    ) -> usize {
        0
    }
}
