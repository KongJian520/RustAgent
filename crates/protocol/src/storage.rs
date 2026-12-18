//! CQRS storage traits: JSONL event-log source of truth and SQLite indexed state store.

use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::agent::{AgentMessage, AgentRecord, TaskItem, TaskStatus};
use crate::error::ProtocolError;
use crate::event::EventEnvelope;
use crate::id::{AgentId, EventId, SessionId, TaskId};
use crate::policy::{ApprovalMemoryEntry, ApprovalScope};

/// Indexed metadata describing a conversation session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Session identifier.
    pub session_id: SessionId,
    /// Human-readable title.
    pub title: String,
    /// Current active leaf event in the session tree, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_event_id: Option<EventId>,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
    /// Last update timestamp in Unix epoch milliseconds.
    pub updated_at_ms: i64,
}

/// Append-only event log source of truth (default implementation: `crates/storage/jsonl`).
///
/// Storing `parent_id` on every [`EventEnvelope`] forms a Session Tree supporting
/// branch forking and deterministic trajectory replay.
pub trait EventLogStore: Send + Sync + 'static {
    /// Appends a single event envelope to the session's durable log.
    fn append<'a>(&'a self, event: &'a EventEnvelope) -> BoxFuture<'a, Result<(), ProtocolError>>;

    /// Reads all events recorded for `session_id` in append order.
    fn read_session(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<EventEnvelope>, ProtocolError>>;

    /// Walks `parent_id` links backward from `leaf_event_id` and returns the branch in
    /// chronological root-to-leaf order.
    fn read_branch(
        &self,
        session_id: SessionId,
        leaf_event_id: EventId,
    ) -> BoxFuture<'_, Result<Vec<EventEnvelope>, ProtocolError>>;
}

/// Indexed coordination and projection store (default implementation: `crates/storage/sqlite`).
pub trait StateStore: Send + Sync + 'static {
    /// Creates or updates a session metadata row.
    fn upsert_session<'a>(
        &'a self,
        meta: &'a SessionMeta,
    ) -> BoxFuture<'a, Result<(), ProtocolError>>;

    /// Fetches metadata for a single session.
    fn get_session(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Option<SessionMeta>, ProtocolError>>;

    /// Lists all sessions ordered by most recently updated first.
    fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionMeta>, ProtocolError>>;

    /// Persists or updates an agent record.
    fn upsert_agent<'a>(
        &'a self,
        record: &'a AgentRecord,
    ) -> BoxFuture<'a, Result<(), ProtocolError>>;

    /// Lists agents belonging to `session_id`.
    fn list_agents(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<AgentRecord>, ProtocolError>>;

    /// Saves a policy approval memory entry (`Session` or `Workspace` scope).
    fn save_approval_memory<'a>(
        &'a self,
        entry: &'a ApprovalMemoryEntry,
    ) -> BoxFuture<'a, Result<(), ProtocolError>>;

    /// Loads approval memory entries applicable to `scope` and optional `session_id`.
    fn list_approval_memories(
        &self,
        scope: ApprovalScope,
        session_id: Option<SessionId>,
    ) -> BoxFuture<'_, Result<Vec<ApprovalMemoryEntry>, ProtocolError>>;

    /// Inserts a task into the shared task board.
    fn insert_task<'a>(&'a self, task: &'a TaskItem) -> BoxFuture<'a, Result<(), ProtocolError>>;

    /// Lists all tasks for `session_id`.
    fn list_tasks(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<TaskItem>, ProtocolError>>;

    /// Atomically updates a task using optimistic concurrency (`expected_version`).
    fn transition_task(
        &self,
        task_id: TaskId,
        status: TaskStatus,
        owner: Option<AgentId>,
        result: Option<String>,
        expected_version: u64,
    ) -> BoxFuture<'_, Result<TaskItem, ProtocolError>>;

    /// Persists an inter-agent mailbox message.
    fn append_mailbox_message<'a>(
        &'a self,
        message: &'a AgentMessage,
    ) -> BoxFuture<'a, Result<(), ProtocolError>>;

    /// Loads mailbox messages recorded for `session_id`.
    fn list_mailbox_messages(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<AgentMessage>, ProtocolError>>;
}
