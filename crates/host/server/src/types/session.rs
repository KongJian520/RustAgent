//! Session snapshot, message, blackboard projection, and status enum DTOs.

use std::collections::BTreeMap;

use harness_protocol::SessionId;
use serde::{Deserialize, Serialize};

/// Open-ended execution mode identifier for a workbench session (serialized as a plain string).
///
/// Built-in core mode is `"chat"`. Pluggable domain drivers (such as `"solve"` from
/// `harness-domain-cyber-web`) register additional mode IDs dynamically without modifying this type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionMode(pub String);

impl SessionMode {
    /// Canonical driver ID for direct multi-turn `ReAct` chat.
    pub const CHAT: &'static str = "chat";

    /// Creates the built-in `"chat"` session mode.
    #[must_use]
    pub fn chat() -> Self {
        Self(Self::CHAT.to_owned())
    }

    /// Creates a custom session mode matching a registered [`super::super::driver::SessionDriver::id`].
    #[must_use]
    pub fn custom(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the canonical [`super::super::driver::SessionDriver`] identifier for this mode.
    #[must_use]
    pub fn as_driver_id(&self) -> &str {
        &self.0
    }
}

/// Session lifecycle status mirrored to the frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Actively executing.
    Running,
    /// Paused by user request.
    Paused,
    /// Finished cleanly.
    Done,
    /// Force-terminated by user request.
    Stopped,
    /// Terminated with an error.
    Error,
}

/// Steering action submitted from the frontend composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerIntent {
    /// Inject a non-disruptive hint into `SessionInbox`.
    Hint,
    /// Dispatch a high-priority direction or next chat turn.
    Dispatch,
    /// Request a structured progress summary.
    Progress,
}

/// Author role of a workbench chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    /// Human operator / user message.
    User,
    /// Assistant response message.
    Assistant,
}

/// Execution status of a tool call card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// Tool invocation is currently executing.
    Running,
    /// Tool invocation completed successfully.
    Done,
    /// Tool invocation failed or was terminated.
    Error,
}

/// Lifecycle status of a projected blackboard fact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactStatusView {
    /// Fact is currently valid and active.
    #[default]
    Active,
    /// Fact has been retired or superseded.
    Retired,
}

/// Lifecycle status of a projected blackboard intent node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatusView {
    /// Intent is queued and unclaimed.
    Open,
    /// Intent is claimed by a worker.
    Claimed,
    /// Intent finished with a conclusion.
    Concluded,
    /// Intent was abandoned without concluding.
    Abandoned,
}

/// Execution state of a projected lane row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneStatus {
    /// Lane is ready to run.
    Ready,
    /// Lane is actively executing an intent.
    Running,
    /// Lane is blocked waiting on an external handle.
    Waiting,
    /// Lane work has completed.
    Done,
}

/// Completion state of a plan checklist step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    /// Step is finished.
    Done,
    /// Step is currently in progress.
    InProgress,
    /// Step has not started yet.
    Pending,
}

/// Execution state of a background job entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobItemStatus {
    /// Job is currently running.
    Running,
    /// Job completed successfully.
    Done,
    /// Job failed or was aborted.
    Failed,
}

/// Tool call display card synchronized over SSE.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallItem {
    /// Unique tool call identifier.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Effect classification badge.
    pub effect: String,
    /// Short one-line summary.
    pub summary: String,
    /// Raw JSON arguments if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_json: Option<String>,
    /// Collected output text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Optional artifact path when large tool output was spilled to disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    /// Execution status (`running` | `done` | `error`).
    pub status: ToolCallStatus,
    /// Tool start timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// Tool completion timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// Optional owning agent identifier from the event envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// Ordered content segment preserving exact interleaving of assistant prose and tool calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessagePartRecord {
    /// Assistant chain-of-thought / reasoning chunk.
    Reasoning {
        /// Reasoning text content.
        text: String,
    },
    /// Assistant narrative text chunk.
    Text {
        /// Text content.
        text: String,
    },
    /// Reference to a tool call in `ChatMessageRecord::tools` by `id`.
    Tool {
        /// Matching [`ToolCallItem::id`].
        #[serde(rename = "callId")]
        call_id: String,
    },
}

/// Chat message persisted in the workbench session view.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessageRecord {
    /// Message identifier.
    pub id: String,
    /// Author role (`user` | `assistant`).
    pub role: ChatRole,
    /// Optional subtle pill tag (e.g. `目标任务`, `线索注入`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Visible message prose.
    pub text: String,
    /// Optional reasoning/thinking text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Optional formatted reasoning duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_duration: Option<String>,
    /// Tool calls invoked during this assistant message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolCallItem>,
    /// Chronologically interleaved text and tool call segments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<MessagePartRecord>,
    /// Optional workspace files uploaded alongside this message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<UploadedFileItem>,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

impl ChatMessageRecord {
    /// Builds a user chat message record stamped with the current Unix time.
    #[must_use]
    pub fn user(
        id: String,
        tag: Option<String>,
        text: String,
        attachments: Vec<UploadedFileItem>,
    ) -> Self {
        let parts = if text.is_empty() {
            Vec::new()
        } else {
            vec![MessagePartRecord::Text { text: text.clone() }]
        };
        Self {
            id,
            role: ChatRole::User,
            tag,
            text,
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts,
            attachments,
            created_at_ms: harness_protocol::now_unix_ms(),
        }
    }

    /// Builds an assistant text message record stamped with the current Unix time.
    #[must_use]
    pub fn assistant_text(id: String, tag: Option<String>, text: String) -> Self {
        let parts = if text.is_empty() {
            Vec::new()
        } else {
            vec![MessagePartRecord::Text { text: text.clone() }]
        };
        Self {
            id,
            role: ChatRole::Assistant,
            tag,
            text,
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts,
            attachments: Vec::new(),
            created_at_ms: harness_protocol::now_unix_ms(),
        }
    }
}

/// Metadata for a file uploaded into a session's isolated `workspace/uploads/` directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFileItem {
    /// Sanitized file name saved under `uploads/`.
    pub name: String,
    /// Relative path inside the session workspace (e.g. `uploads/input.zip`).
    pub relative_path: String,
    /// File size in bytes.
    pub size: u64,
    /// Reported or inferred MIME content type.
    pub mime: String,
    /// Upload timestamp in Unix epoch milliseconds.
    pub uploaded_at_ms: i64,
}

/// Fact row rendered in the inspector drawer and blackboard DAG.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactItem {
    /// Fact identifier or key.
    pub key: String,
    /// Confirmed description.
    pub val: String,
    /// Creator or source label.
    pub source: String,
    /// Supporting raw evidence snippets.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Intent that produced this fact, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_intent: Option<String>,
    /// Upstream facts referenced by this fact.
    #[serde(default)]
    pub from_facts: Vec<String>,
    /// Fact status (`active` | `retired`).
    #[serde(default)]
    pub status: FactStatusView,
    /// Optional reason why this fact was retired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_reason: Option<String>,
    /// Optional superseding fact ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Domain/classification tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Structured intent node for the live Blackboard DAG canvas.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentNodeItem {
    /// Intent identifier (e.g. `i1`).
    pub id: String,
    /// Intent description.
    pub description: String,
    /// Upstream fact IDs triggering this intent.
    #[serde(default)]
    pub from: Vec<String>,
    /// Upstream intent IDs this intent depends on.
    #[serde(default)]
    pub after: Vec<String>,
    /// Creator agent or user.
    pub creator: String,
    /// Intent status (`open` | `claimed` | `concluded` | `abandoned`).
    pub status: IntentStatusView,
    /// Worker currently claiming or executing this intent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// Execution lane label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// Blocking wait handle, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// Fact ID produced when this intent concluded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion_fact: Option<String>,
    /// Optional conclusion/abandonment note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion_note: Option<String>,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Operator or system hint node on the blackboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HintNodeItem {
    /// Hint identifier (e.g. `h1`).
    pub id: String,
    /// Hint content.
    pub content: String,
    /// Creator label.
    pub creator: String,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Completion node on the blackboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionNodeItem {
    /// Supporting fact IDs.
    #[serde(default)]
    pub from: Vec<String>,
    /// Completion summary.
    pub description: String,
    /// Agent that declared completion.
    pub by: String,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Execution lane row rendered in the inspector drawer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneItem {
    /// Lane identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Lane state (`ready` | `running` | `waiting` | `done`).
    pub status: LaneStatus,
    /// Optional blocking wait label.
    pub waiting_on: Option<String>,
}

/// Goal/plan checklist step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStep {
    /// Step title.
    pub title: String,
    /// Step status (`done` | `in_progress` | `pending`).
    pub status: PlanStepStatus,
}

/// Background job entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobItem {
    /// Job identifier.
    pub id: String,
    /// Job display name.
    pub name: String,
    /// Job status (`running` | `done` | `failed`).
    pub status: JobItemStatus,
    /// Formatted elapsed duration.
    pub elapsed: String,
}

/// Operator steering message recorded in `SessionInbox`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    /// Unique inbox item identifier.
    pub id: String,
    /// Message text.
    pub text: String,
    /// Steering intent.
    pub intent: SteerIntent,
    /// Whether the runner/dispatcher has consumed it.
    pub consumed: bool,
}

/// Compact audit stream entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditItem {
    /// Timestamp label.
    pub time: String,
    /// Event name.
    pub event: String,
    /// Short detail text.
    pub detail: String,
}

/// Serialized blackboard projection sent to the frontend.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSnapshot {
    /// Confirmed facts.
    pub facts: Vec<FactItem>,
    /// Execution lanes.
    pub lanes: Vec<LaneItem>,
    /// Open exploration intents (summary list).
    pub intents: Vec<String>,
    /// Initial task origin text.
    #[serde(default)]
    pub origin: String,
    /// Active board goal.
    #[serde(default)]
    pub goal: String,
    /// Current blackboard revision number.
    #[serde(default)]
    pub revision: u64,
    /// Full structured intent nodes for DAG rendering.
    #[serde(default)]
    pub intent_nodes: Vec<IntentNodeItem>,
    /// Operator hints injected onto the board.
    #[serde(default)]
    pub hints: Vec<HintNodeItem>,
    /// Optional board completion node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<CompletionNodeItem>,
}

/// Complete session payload returned by `GET /api/sessions` and `POST /api/sessions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSession {
    /// Public string session identifier.
    pub id: String,
    /// Kernel [`SessionId`] used by event logs, SQLite indexes, and live event routing.
    ///
    /// Persisted in `session.json` so restarts resume the exact same conversation history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_session_id: Option<SessionId>,
    /// Session display title.
    pub title: String,
    /// Execution mode.
    pub mode: SessionMode,
    /// Lifecycle status.
    pub status: SessionStatus,
    /// Optional target URL for mode drivers that accept one.
    pub url: String,
    /// Completed step count.
    pub step: u32,
    /// Progress percentage (`0..=100`).
    pub progress: u8,
    /// Estimated context usage percentage (`0..=100`).
    pub context_pct: u8,
    /// Human-readable recency label.
    pub updated_at: String,
    /// Conversation message list.
    pub messages: Vec<ChatMessageRecord>,
    /// Generic structured board projection.
    pub board: BoardSnapshot,
    /// Plan checklist.
    pub plan: Vec<PlanStep>,
    /// Active/completed background jobs.
    pub jobs: Vec<JobItem>,
    /// Steering inbox records.
    pub inbox: Vec<InboxItem>,
    /// Audit event log.
    pub audit: Vec<AuditItem>,
    /// Files uploaded into the session's isolated `workspace/uploads/` directory.
    #[serde(default)]
    pub uploads: Vec<UploadedFileItem>,
    /// Extensible per-mode structured state for pluggable `SessionDriver` implementations.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub mode_state: serde_json::Value,
    /// Flattened domain extension fields serialized at top level for backward-compatible wire JSON
    /// (e.g. `"candidateFlags"` managed exclusively by `harness-domain-cyber-web`).
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
