//! Session domain contracts and durable event store boundary.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use async_trait::async_trait;
use jiff::Timestamp;
use thiserror::Error;
use ts_rs::TS;

use crate::agent::TurnOutcome;
use crate::model::{IdError, Message, ModelRef, TokenUsage, ToolCall};
use crate::sessions::ConversationTree;

/// Validated session identifier.
///
/// The accepted form is `[A-Za-z0-9][A-Za-z0-9_-]{0,63}`: no path separators
/// and no surrounding whitespace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(String);

impl SessionId {
    /// Validates and constructs a session identifier.
    ///
    /// # Errors
    ///
    /// Returns [`IdError`] when the value does not match the required syntax.
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let value = value.into();
        if !Self::is_safe(&value) {
            return Err(IdError::from_message(
                "session id must match ^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn is_safe(value: &str) -> bool {
        let bytes = value.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 64
            && bytes[0].is_ascii_alphanumeric()
            && bytes[1..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for SessionId {
    type Err = IdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Validated turn identifier scoped within a session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TurnId(String);

impl TurnId {
    /// Validates and constructs a turn identifier.
    ///
    /// # Errors
    ///
    /// Returns [`IdError`] when the value does not match the required syntax.
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let value = value.into();
        if !SessionId::is_safe(&value) {
            return Err(IdError::from_message(
                "turn id must match ^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TurnId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for TurnId {
    type Err = IdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Validated identifier of an agent preset bound to a session.
///
/// The accepted form is `[A-Za-z0-9][A-Za-z0-9_-]{0,31}`. The default preset
/// identifier is `standard`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PresetId(String);

impl PresetId {
    /// Validates and constructs a preset identifier.
    ///
    /// # Errors
    ///
    /// Returns [`IdError`] when the value does not match the required syntax.
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let value = value.into();
        let bytes = value.as_bytes();
        let valid = !bytes.is_empty()
            && bytes.len() <= 32
            && bytes[0].is_ascii_alphanumeric()
            && bytes[1..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        if !valid {
            return Err(IdError::from_message(
                "preset id must match ^[A-Za-z0-9][A-Za-z0-9_-]{0,31}$",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for PresetId {
    fn default() -> Self {
        Self("standard".to_owned())
    }
}

impl fmt::Display for PresetId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for PresetId {
    type Err = IdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Lifecycle state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, TS)]
#[ts(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Session accepts new turns.
    Active,
    /// Session is archived and read-only.
    Archived,
}

impl SessionStatus {
    /// Returns the canonical snake-case string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }
}

impl FromStr for SessionStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "active" => Ok(Self::Active),
            "archived" => Ok(Self::Archived),
            other => Err(format!("unknown session status `{other}`")),
        }
    }
}

/// Execution state of the most recent turn in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, TS)]
#[ts(rename_all = "snake_case")]
pub enum TurnStatus {
    /// No turn has executed yet.
    Idle,
    /// A turn is currently running.
    Running,
    /// The latest turn finished normally or hit the step limit.
    Completed,
    /// The latest turn was cancelled.
    Cancelled,
    /// The latest turn failed with an error.
    Failed,
}

impl TurnStatus {
    /// Returns the canonical snake-case string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

impl FromStr for TurnStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "idle" => Ok(Self::Idle),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            other => Err(format!("unknown turn status `{other}`")),
        }
    }
}

/// Projected metadata summary for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// Session identifier.
    pub id: SessionId,
    /// Agent preset bound to the session.
    pub preset_id: PresetId,
    /// Canonical workspace root that file tools use as the primary working directory.
    pub workspace_root: PathBuf,
    /// Additional host directories explicitly authorized for this session.
    pub extra_roots: Vec<PathBuf>,
    /// Optional per-session system prompt override; when absent the preset prompt is used.
    pub system_prompt_override: Option<String>,
    /// Optional human-readable title.
    pub title: Option<String>,
    /// Session lifecycle state.
    pub status: SessionStatus,
    /// Execution state of the latest turn.
    pub turn_status: TurnStatus,
    /// Default model bound to this session.
    pub model: ModelRef,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Last update timestamp.
    pub updated_at: Timestamp,
}

/// Observed token usage for the most recent model call in a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextUsage {
    /// Turn identifier that produced this observation.
    pub turn_id: TurnId,
    /// Provider and model identity that produced this observation.
    pub model: ModelRef,
    /// Token usage of that single model call.
    pub usage: TokenUsage,
}

/// Projected token usage state for one session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionUsage {
    /// Cumulative token consumption across all recorded model calls in the session.
    pub total: TokenUsage,
    /// Most recent single-call usage observation (for context window display).
    pub last_context: Option<ContextUsage>,
}

/// Projected conversation compaction state for one session.
///
/// Compaction replaces the leading `compacted_messages` durable messages with
/// `summary` for model requests while the full message history remains stored
/// on [`SessionRecord::messages`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRecord {
    /// Standalone summary covering the compacted prefix of the conversation.
    pub summary: String,
    /// Number of leading durable messages covered by `summary`.
    pub compacted_messages: usize,
    /// Estimated effective request tokens before compaction.
    pub tokens_before: u64,
    /// Estimated effective request tokens after compaction.
    pub tokens_after: u64,
}

/// Full materialized state of one session.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRecord {
    /// Session metadata summary.
    pub summary: SessionSummary,
    /// Ordered conversation messages projected along the active branch.
    pub messages: Vec<Message>,
    /// Multi-branch conversation tree backing non-destructive edits and regeneration.
    pub tree: ConversationTree,
    /// Projected cumulative and latest-call token usage.
    pub usage: SessionUsage,
    /// Latest conversation compaction projection, when the session has been compacted.
    pub compaction: Option<CompactionRecord>,
    /// Session-scoped structured task list maintained via `todo_write`.
    pub todos: crate::agent::todo::TodoList,
    /// Turn currently executing in the session, if any.
    ///
    /// Set when a durable `TurnStarted` is committed and cleared by terminal
    /// turn events (`TurnCompleted`, `TurnCancelled`, `TurnFailed`).
    pub active_turn_id: Option<TurnId>,
    /// Per-session sequence number of the last committed event affecting this session.
    pub last_seq: u64,
}

impl SessionRecord {
    /// Projects one committed [`EventEnvelope`] onto this in-memory session
    /// record.
    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive projection match over all SessionEvent variants"
    )]
    pub fn apply_event(&mut self, envelope: &EventEnvelope) {
        self.last_seq = envelope.seq;
        self.summary.updated_at = envelope.timestamp;
        match &envelope.event {
            SessionEvent::TurnStarted {
                turn_id,
                user_message,
            } => {
                self.summary.turn_status = TurnStatus::Running;
                self.active_turn_id = Some(turn_id.clone());
                self.tree.ensure_bootstrapped(&self.messages);
                self.tree.record_turn_started(turn_id, user_message.clone());
                self.messages = self.tree.active_messages();
            }
            SessionEvent::MessageAdded { turn_id, message } => {
                self.tree.ensure_bootstrapped(&self.messages);
                self.tree
                    .record_message_added(Some(turn_id), message.clone());
                self.messages = self.tree.active_messages();
            }
            SessionEvent::ConversationRewound { keep_messages } => {
                self.messages.truncate(*keep_messages);
                self.tree = ConversationTree::from_linear_messages(&self.messages);
                let retained = self.messages.len();
                if self
                    .compaction
                    .as_ref()
                    .is_some_and(|compaction| compaction.compacted_messages > retained)
                {
                    self.compaction = None;
                }
            }
            SessionEvent::BranchPrepared { parent_turn_id } => {
                self.tree.ensure_bootstrapped(&self.messages);
                self.tree.prepare_branch(parent_turn_id.as_ref());
                self.messages = self
                    .tree
                    .prefix_messages_through(parent_turn_id.as_ref().map(TurnId::as_str));
                let retained = self.messages.len();
                if self
                    .compaction
                    .as_ref()
                    .is_some_and(|compaction| compaction.compacted_messages > retained)
                {
                    self.compaction = None;
                }
            }
            SessionEvent::BranchSelected { turn_id } => {
                self.tree.ensure_bootstrapped(&self.messages);
                if self.tree.select_branch(turn_id.as_str()) {
                    self.messages = self.tree.active_messages();
                    self.compaction = None;
                }
            }
            SessionEvent::BranchPruned { turn_id } => {
                self.tree.ensure_bootstrapped(&self.messages);
                if self.tree.prune_branch(turn_id.as_str()) > 0 {
                    self.messages = self.tree.active_messages();
                    self.compaction = None;
                }
            }
            SessionEvent::ModelUsageRecorded {
                turn_id,
                model,
                usage,
            } => {
                self.usage.total.accumulate(*usage);
                self.usage.last_context = Some(ContextUsage {
                    turn_id: turn_id.clone(),
                    model: model.clone(),
                    usage: *usage,
                });
            }
            SessionEvent::SubagentUsageRecorded { usage, .. } => {
                // Subagents run in isolated context windows: roll their tokens
                // into the session total without overwriting `last_context`.
                self.usage.total.accumulate(*usage);
            }
            SessionEvent::TurnCompleted { .. } => {
                self.summary.turn_status = TurnStatus::Completed;
                self.active_turn_id = None;
            }
            SessionEvent::TurnCancelled { .. } => {
                self.summary.turn_status = TurnStatus::Cancelled;
                self.active_turn_id = None;
            }
            SessionEvent::TurnFailed { .. } => {
                self.summary.turn_status = TurnStatus::Failed;
                self.active_turn_id = None;
            }
            SessionEvent::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            } => {
                self.compaction = Some(CompactionRecord {
                    summary: summary.clone(),
                    compacted_messages: *compacted_messages,
                    tokens_before: *tokens_before,
                    tokens_after: *tokens_after,
                });
            }
            SessionEvent::ModelChanged { model } => {
                self.summary.model = model.clone();
            }
            SessionEvent::SessionUpdated {
                title,
                status,
                model,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
            } => {
                self.summary.title.clone_from(title);
                self.summary.status = *status;
                self.summary.model = model.clone();
                self.summary.preset_id = preset_id.clone();
                self.summary.workspace_root.clone_from(workspace_root);
                self.summary.extra_roots.clone_from(extra_roots);
                self.summary
                    .system_prompt_override
                    .clone_from(system_prompt_override);
            }
            SessionEvent::TodoUpdated { todos } => {
                if todos.revision >= self.todos.revision {
                    self.todos = todos.clone();
                }
            }
            SessionEvent::SessionCreated { .. }
            | SessionEvent::SessionDeleted
            | SessionEvent::ToolCallStarted { .. }
            | SessionEvent::ToolCallFinished { .. } => {}
        }
    }
}

/// Durable, per-session sequenced event envelope.
///
/// Ephemeral streaming deltas do **not** use this type or its sequence space.
#[derive(Debug, Clone, PartialEq)]
pub struct EventEnvelope {
    /// Session-local monotonic event sequence number (gaps allowed, never reused).
    pub seq: u64,
    /// Session that owns this event.
    pub session_id: SessionId,
    /// Commit timestamp.
    pub timestamp: Timestamp,
    /// Durable event payload.
    pub event: SessionEvent,
}

/// Durable session facts committed to [`SessionStore`].
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// A new session was created.
    SessionCreated {
        /// Agent preset bound to the session.
        preset_id: PresetId,
        /// Default model for the session.
        model: ModelRef,
        /// Workspace root that file tools use as the primary working directory.
        workspace_root: PathBuf,
        /// Additional host directories explicitly authorized for this session.
        extra_roots: Vec<PathBuf>,
        /// Optional per-session system prompt override.
        system_prompt_override: Option<String>,
        /// Optional title.
        title: Option<String>,
    },
    /// The session was deleted.
    SessionDeleted,
    /// The leading conversation prefix was replaced by a summary for model requests.
    ///
    /// Durable `messages` history is retained unchanged; only the compaction
    /// projection used to build effective requests is updated.
    ContextCompacted {
        /// Standalone summary covering the newly compacted prefix.
        summary: String,
        /// Number of leading durable messages covered by `summary`.
        compacted_messages: usize,
        /// Estimated effective request tokens before compaction.
        tokens_before: u64,
        /// Estimated effective request tokens after compaction.
        tokens_after: u64,
    },
    /// The session's default model changed.
    ModelChanged {
        /// New default model for the session.
        model: ModelRef,
    },
    /// Session metadata (title, status, preset, default model) was updated.
    SessionUpdated {
        /// Human-readable title, or `None` when cleared.
        title: Option<String>,
        /// Session lifecycle status.
        status: SessionStatus,
        /// Default model for the session.
        model: ModelRef,
        /// Agent preset bound to the session.
        preset_id: PresetId,
        /// Workspace root that file tools use as the primary working directory.
        workspace_root: PathBuf,
        /// Additional host directories explicitly authorized for this session.
        extra_roots: Vec<PathBuf>,
        /// Optional per-session system prompt override; `None` uses the preset prompt.
        system_prompt_override: Option<String>,
    },
    /// The session's structured todo list was updated or cleared.
    TodoUpdated {
        /// Full authoritative todo list snapshot after the update.
        todos: crate::agent::todo::TodoList,
    },
    /// A new turn began with the supplied user message.
    TurnStarted {
        /// Turn identifier.
        turn_id: TurnId,
        /// User message appended to start the turn.
        user_message: Message,
    },
    /// A tool call is about to execute.
    ToolCallStarted {
        /// Turn identifier.
        turn_id: TurnId,
        /// 1-based step index.
        step: usize,
        /// Tool call descriptor.
        call: ToolCall,
    },
    /// A tool call finished executing.
    ToolCallFinished {
        /// Turn identifier.
        turn_id: TurnId,
        /// 1-based step index.
        step: usize,
        /// Originating tool call id.
        call_id: String,
        /// Tool output content.
        content: String,
        /// Whether the tool reported an error.
        is_error: bool,
    },
    /// A finalized message was appended to the session history.
    MessageAdded {
        /// Turn identifier.
        turn_id: TurnId,
        /// Appended message.
        message: Message,
    },
    /// The conversation history was rewound to a retained prefix, typically so
    /// the target user message can be regenerated as a fresh turn.
    ConversationRewound {
        /// Number of leading durable messages retained after the rewind.
        keep_messages: usize,
    },
    /// Prepared a non-destructive branch point so the next `TurnStarted` forks
    /// under `parent_turn_id` (`None` for a new root branch) while preserving
    /// all existing sibling timelines.
    BranchPrepared {
        /// Parent turn id for the upcoming sibling turn (`None` for root).
        parent_turn_id: Option<TurnId>,
    },
    /// Switched the active conversation timeline to the branch containing `turn_id`.
    BranchSelected {
        /// Turn id selected as active at its branch point.
        turn_id: TurnId,
    },
    /// Pruned `turn_id` and all of its descendants from the conversation tree.
    BranchPruned {
        /// Root turn id of the pruned subtree.
        turn_id: TurnId,
    },
    /// Token usage was observed for a single model call.
    ModelUsageRecorded {
        /// Turn identifier.
        turn_id: TurnId,
        /// Provider and model identity that produced this usage.
        model: ModelRef,
        /// Single-call token usage reported by the provider.
        usage: TokenUsage,
    },
    /// Token usage consumed by a delegated subagent run (counted in session
    /// `total` only, never overwriting `last_context`).
    SubagentUsageRecorded {
        /// Parent turn identifier that spawned the subagent.
        turn_id: TurnId,
        /// Aggregated token usage reported by the subagent.
        usage: TokenUsage,
    },
    /// A turn completed normally or reached its step limit.
    TurnCompleted {
        /// Turn identifier.
        turn_id: TurnId,
        /// Turn outcome and accumulated summary.
        outcome: TurnOutcome,
    },
    /// A turn was cancelled.
    TurnCancelled {
        /// Turn identifier.
        turn_id: TurnId,
    },
    /// A turn failed with an error.
    TurnFailed {
        /// Turn identifier.
        turn_id: TurnId,
        /// Human-readable error message.
        error: String,
    },
}

/// Kind of ephemeral live streaming delta.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamDeltaKind {
    /// Assistant text delta.
    Text(String),
    /// Reasoning text delta.
    Reasoning(String),
    /// Incremental tool-call snapshot; may still carry partial arguments.
    ToolCall(ToolCall),
}

/// Ephemeral live streaming delta broadcast without a durable `seq`.
///
/// Identified by `(turn_id, stream_index)` so clients never confuse live token
/// deltas with the durable recovery cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamDelta {
    /// Session identifier.
    pub session_id: SessionId,
    /// Turn identifier.
    pub turn_id: TurnId,
    /// Monotonic delta index within this turn (starting at 0).
    pub stream_index: u64,
    /// 1-based step index.
    pub step: usize,
    /// Delta payload.
    pub kind: StreamDeltaKind,
}

/// Paginated durable event query result.
#[derive(Debug, Clone, PartialEq)]
pub struct EventPage {
    /// Committed events for the queried session in strictly ascending `seq` order.
    pub events: Vec<EventEnvelope>,
    /// Session-local high-water sequence number observed during this query.
    pub high_water_seq: u64,
    /// Whether additional events remain beyond `limit`.
    pub has_more: bool,
    /// Whether `after_seq` predates retained history and requires a snapshot resync.
    pub resync_required: bool,
}

/// Errors returned by [`SessionStore`] implementations.
#[derive(Debug, Error)]
pub enum SessionStoreError {
    /// The referenced session does not exist.
    #[error("session not found: {0}")]
    NotFound(SessionId),
    /// A session with this id already exists.
    #[error("session already exists: {0}")]
    AlreadyExists(SessionId),
    /// Storage backend error.
    #[error("session store error: {0}")]
    Backend(String),
}

/// Durable storage boundary for sessions and session-local ordered session events.
///
/// Implementations must allocate the next per-session `seq`, append the event,
/// and update the projected session state atomically.
#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Lists projected summaries for all active sessions.
    async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SessionStoreError>;

    /// Lists projected summaries ordered by most recently updated first,
    /// starting at `offset` and taking at most `limit` rows.
    async fn list_sessions_page(
        &self,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<Vec<SessionSummary>, SessionStoreError> {
        let sessions = self.list_sessions().await?;
        let iter = sessions.into_iter().skip(offset);
        Ok(match limit {
            Some(limit) => iter.take(limit).collect(),
            None => iter.collect(),
        })
    }

    /// Loads one session's projected state and message history.
    async fn load_session(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionRecord>, SessionStoreError>;

    /// Creates a session and atomically commits its [`SessionEvent::SessionCreated`] event.
    async fn create_session(
        &self,
        session: SessionSummary,
    ) -> Result<EventEnvelope, SessionStoreError>;

    /// Deletes a session projection and atomically commits its [`SessionEvent::SessionDeleted`] event.
    async fn delete_session(&self, id: &SessionId) -> Result<EventEnvelope, SessionStoreError>;

    /// Atomically allocates the next per-session `seq`, appends the event, and
    /// updates the session projection.
    async fn append_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventEnvelope, SessionStoreError>;

    /// Lists durable events for `session_id` strictly after `after_seq`.
    async fn list_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<EventPage, SessionStoreError>;
}
