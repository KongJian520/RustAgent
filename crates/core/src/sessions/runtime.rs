//! Session runtime coordinating [`SessionStore`], [`EventHub`], and per-session actors.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::future::join_all;

use crate::compaction::ConversationCompactor;
use crate::provider::ProviderConfigStore;
use crate::title::TitleGenerator;
use crate::{
    Agent, AgentError, Message, ModelRef, PresetId, Role, SessionEvent, SessionId, SessionRecord,
    SessionStatus, SessionStore, SessionStoreError, SessionSummary, TurnId, TurnStatus,
};
use thiserror::Error;

use super::actor::{ActorSpawnConfig, EnqueueError, SessionHandle};
use super::event_hub::EventHub;
use crate::compaction::CompactionConfig;
use crate::presets::PresetRegistry;

/// Default maximum number of queued turns allowed in a single session's inbox.
pub const DEFAULT_MAX_INBOX_LEN: usize = 16;

#[derive(Default)]
pub(in crate::sessions) struct ActorRegistry {
    pub(in crate::sessions) actors: BTreeMap<SessionId, ActorEntry>,
    pub(in crate::sessions) deleting: BTreeSet<SessionId>,
}

pub(in crate::sessions) type SharedActorRegistry = Arc<Mutex<ActorRegistry>>;

/// Process-wide suffix keeping turn IDs distinct when two allocations happen
/// within the same clock tick, including across runtime instances.
static NEXT_TURN_SUFFIX: AtomicU64 = AtomicU64::new(1);

/// Errors returned by [`SessionRuntime`] operations.
#[derive(Debug, Error)]
pub enum SessionRuntimeError {
    /// The session does not exist in the store.
    #[error("session not found: {0}")]
    NotFound(SessionId),
    /// A session with this identifier already exists.
    #[error("session already exists: {0}")]
    AlreadyExists(SessionId),
    /// The session is archived and does not accept new turns.
    #[error("session is archived: {0}")]
    Archived(SessionId),
    /// The session actor stopped unexpectedly.
    #[error("session actor stopped")]
    ActorStopped,
    /// A turn is currently active in the session.
    #[error("session has an active turn: {0}")]
    Busy(SessionId),
    /// The requested regeneration target is not a valid user message.
    #[error("invalid turn: {0}")]
    InvalidTurn(String),
    /// The session does not contain enough turns to compact.
    #[error("nothing to compact in session: {0}")]
    NothingToCompact(SessionId),
    /// No conversation compactor is configured for the runtime.
    #[error("compaction is unavailable")]
    CompactionUnavailable,
    /// The compaction model call failed.
    #[error(transparent)]
    Compaction(AgentError),
    /// The requested session metadata update is invalid.
    #[error("invalid session update: {0}")]
    InvalidUpdate(String),
    /// Storage backend error.
    #[error(transparent)]
    Store(SessionStoreError),
}

impl From<SessionStoreError> for SessionRuntimeError {
    fn from(error: SessionStoreError) -> Self {
        match error {
            SessionStoreError::NotFound(id) => Self::NotFound(id),
            SessionStoreError::AlreadyExists(id) => Self::AlreadyExists(id),
            other @ SessionStoreError::Backend(_) => Self::Store(other),
        }
    }
}

impl From<AgentError> for SessionRuntimeError {
    fn from(error: AgentError) -> Self {
        Self::Compaction(error)
    }
}

/// Result of a successful manual compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionOutcome {
    /// Session that was compacted.
    pub session_id: SessionId,
    /// Standalone summary now covering the compacted prefix.
    pub summary: String,
    /// Number of leading durable messages covered by the summary.
    pub compacted_messages: usize,
    /// Estimated effective request tokens before compaction.
    pub tokens_before: u64,
    /// Estimated effective request tokens after compaction.
    pub tokens_after: u64,
}

pub(in crate::sessions) struct ActorEntry {
    pub(in crate::sessions) generation: u64,
    pub(in crate::sessions) handle: SessionHandle,
}

/// Partial update to a session's metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionUpdate {
    /// `None` leaves the title unchanged, `Some(None)` clears it, and
    /// `Some(Some(title))` sets it.
    pub title: Option<Option<String>>,
    /// New lifecycle status.
    pub status: Option<SessionStatus>,
    /// New bound preset.
    pub preset_id: Option<PresetId>,
    /// New default model.
    pub model: Option<ModelRef>,
    /// New per-session workspace root.
    pub workspace_root: Option<PathBuf>,
    /// Replacement list of additional host directories authorized for this session.
    pub extra_roots: Option<Vec<PathBuf>>,
    /// `None` leaves the override unchanged, `Some(None)` clears it, and
    /// `Some(Some(prompt))` replaces the preset prompt for this session.
    pub system_prompt_override: Option<Option<String>>,
}

impl SessionUpdate {
    const fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.status.is_none()
            && self.preset_id.is_none()
            && self.model.is_none()
            && self.workspace_root.is_none()
            && self.extra_roots.is_none()
            && self.system_prompt_override.is_none()
    }
}

/// Manages the lifecycle of session actors decoupled from durable storage.
pub struct SessionRuntime {
    presets: Arc<PresetRegistry>,
    store: Arc<dyn SessionStore>,
    hub: EventHub,
    providers: Option<Arc<ProviderConfigStore>>,
    workspace_policy: Arc<crate::WorkspacePolicyStore>,
    approval_broker: Option<Arc<crate::ApprovalBroker>>,
    compactor: Option<Arc<dyn ConversationCompactor>>,
    title_generator: Option<Arc<dyn TitleGenerator>>,
    compaction: CompactionConfig,
    todo_config: crate::TodoConfig,
    turn_timeout: Option<Duration>,
    max_inbox_len: usize,
    registry: SharedActorRegistry,
    session_locks: Mutex<BTreeMap<SessionId, Weak<tokio::sync::Mutex<()>>>>,
    next_actor_generation: AtomicU64,
}

impl SessionRuntime {
    /// Creates a new session runtime backed by the given agent, store, and
    /// event hub.
    ///
    /// The supplied agent is wrapped as the sole `standard` preset; sessions
    /// using any other preset fail their turns. Use [`Self::with_presets`] to
    /// serve multiple presets.
    #[must_use]
    pub fn new(agent: Agent, store: Arc<dyn SessionStore>, hub: EventHub) -> Self {
        Self::with_presets(Arc::new(PresetRegistry::single_standard(agent)), store, hub)
    }

    /// Creates a new session runtime backed by a preset registry, store, and
    /// event hub.
    #[must_use]
    pub fn with_presets(
        presets: Arc<PresetRegistry>,
        store: Arc<dyn SessionStore>,
        hub: EventHub,
    ) -> Self {
        Self {
            presets,
            store,
            hub,
            providers: None,
            workspace_policy: Arc::new(crate::WorkspacePolicyStore::default()),
            approval_broker: None,
            compactor: None,
            title_generator: None,
            compaction: CompactionConfig::default(),
            todo_config: crate::TodoConfig::default(),
            turn_timeout: None,
            max_inbox_len: DEFAULT_MAX_INBOX_LEN,
            registry: Arc::new(Mutex::new(ActorRegistry::default())),
            session_locks: Mutex::new(BTreeMap::new()),
            next_actor_generation: AtomicU64::new(1),
        }
    }

    /// Attaches a provider configuration store so turns resolve model context budgets.
    #[must_use]
    pub fn with_providers(mut self, providers: Arc<ProviderConfigStore>) -> Self {
        self.providers = Some(providers);
        self
    }

    /// Attaches a hot-reloading system-wide workspace allowlist store.
    #[must_use]
    pub fn with_workspace_policy(
        mut self,
        workspace_policy: Arc<crate::WorkspacePolicyStore>,
    ) -> Self {
        self.workspace_policy = workspace_policy;
        self
    }

    /// Attaches a tool approval and audit broker enforced on every tool call.
    #[must_use]
    pub fn with_approval_broker(mut self, broker: Arc<crate::ApprovalBroker>) -> Self {
        self.approval_broker = Some(broker);
        self
    }

    /// Attaches the conversation compactor used for automatic and manual compaction.
    ///
    /// Without a compactor, automatic compaction is disabled and manual
    /// [`Self::compact`] calls return [`SessionRuntimeError::CompactionUnavailable`].
    #[must_use]
    pub fn with_compactor(mut self, compactor: Arc<dyn ConversationCompactor>) -> Self {
        self.compactor = Some(compactor);
        self
    }

    /// Attaches the generator used to title untitled sessions after their first
    /// successful turn.
    ///
    /// Without a generator, or while no title is eligible, session titles are
    /// left untouched.
    #[must_use]
    pub fn with_title_generator(mut self, generator: Arc<dyn TitleGenerator>) -> Self {
        self.title_generator = Some(generator);
        self
    }

    /// Overrides the automatic compaction trigger and turn-retention settings.
    #[must_use]
    pub const fn with_compaction_config(mut self, compaction: CompactionConfig) -> Self {
        self.compaction = compaction;
        self
    }

    /// Overrides the todo validation, stale-reminder, and auto-continuation config.
    #[must_use]
    pub fn with_todo_config(mut self, todo_config: crate::TodoConfig) -> Self {
        self.todo_config = todo_config;
        self
    }

    /// Overrides the per-turn execution deadline.
    ///
    /// When `None`, turns have no deadline and run until completion or
    /// cancellation.
    #[must_use]
    pub const fn with_turn_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.turn_timeout = timeout;
        self
    }

    /// Overrides the maximum number of turns allowed to wait in a single
    /// session's FIFO inbox before new submissions fail with
    /// [`SessionRuntimeError::Busy`].
    #[must_use]
    pub const fn with_max_inbox_len(mut self, max_inbox_len: usize) -> Self {
        self.max_inbox_len = max_inbox_len;
        self
    }

    /// Returns the number of currently live session actors.
    #[must_use]
    pub fn active_actor_count(&self) -> usize {
        self.registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .actors
            .len()
    }

    /// Returns the underlying durable session store.
    #[must_use]
    pub fn store(&self) -> &Arc<dyn SessionStore> {
        &self.store
    }

    /// Returns the live event broadcast hub.
    #[must_use]
    pub const fn hub(&self) -> &EventHub {
        &self.hub
    }

    /// Lists projected summaries for all existing sessions.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] if reading from the store fails.
    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SessionRuntimeError> {
        Ok(self.store.list_sessions().await?)
    }

    /// Lists projected summaries ordered by most recently updated first with
    /// optional offset/limit pagination.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] if reading from the store fails.
    pub async fn list_sessions_page(
        &self,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<Vec<SessionSummary>, SessionRuntimeError> {
        Ok(self.store.list_sessions_page(offset, limit).await?)
    }

    /// Loads one session's projected state and message history.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] if reading from the store fails.
    pub async fn load_session(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionRecord>, SessionRuntimeError> {
        Ok(self.store.load_session(id).await?)
    }

    /// Applies a partial metadata update to an existing session.
    ///
    /// Archiving a session with an active turn is rejected with
    /// [`SessionRuntimeError::Busy`]. Unknown presets are rejected with
    /// [`SessionRuntimeError::InvalidUpdate`].
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, the update
    /// is empty or invalid, the session is busy, or persistence fails.
    pub async fn update_session(
        &self,
        id: &SessionId,
        update: SessionUpdate,
    ) -> Result<SessionSummary, SessionRuntimeError> {
        if update.is_empty() {
            return Err(SessionRuntimeError::InvalidUpdate(
                "at least one field must be provided".to_owned(),
            ));
        }
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;

        let mut summary = record.summary.clone();
        if !self.apply_session_update(id, &record.summary, &mut summary, update)? {
            return Ok(summary);
        }

        let envelope = self
            .store
            .append_event(
                id,
                SessionEvent::SessionUpdated {
                    title: summary.title.clone(),
                    status: summary.status,
                    model: summary.model.clone(),
                    preset_id: summary.preset_id.clone(),
                    workspace_root: summary.workspace_root.clone(),
                    extra_roots: summary.extra_roots.clone(),
                    system_prompt_override: summary.system_prompt_override.clone(),
                },
            )
            .await?;
        self.hub.publish_durable(envelope.clone());
        summary.updated_at = envelope.timestamp;
        Ok(summary)
    }

    fn apply_session_update(
        &self,
        id: &SessionId,
        current: &SessionSummary,
        summary: &mut SessionSummary,
        update: SessionUpdate,
    ) -> Result<bool, SessionRuntimeError> {
        let mut changed = false;
        if let Some(title) = update.title
            && summary.title != title
        {
            summary.title = title;
            changed = true;
        }
        if let Some(status) = update.status {
            if status == SessionStatus::Archived
                && (current.turn_status == TurnStatus::Running || self.has_live_actor(id))
            {
                return Err(SessionRuntimeError::Busy(id.clone()));
            }
            if summary.status != status {
                summary.status = status;
                changed = true;
            }
        }
        if let Some(preset_id) = update.preset_id {
            if !self.presets.contains(&preset_id) {
                return Err(SessionRuntimeError::InvalidUpdate(format!(
                    "unknown preset `{preset_id}`"
                )));
            }
            if summary.preset_id != preset_id {
                summary.preset_id = preset_id;
                changed = true;
            }
        }
        if let Some(model) = update.model
            && summary.model != model
        {
            summary.model = model;
            changed = true;
        }
        if let Some(workspace_root) = update.workspace_root {
            let resolved = crate::WorkspaceRoot::resolve(workspace_root)
                .map_err(|error| {
                    SessionRuntimeError::InvalidUpdate(format!("invalid `workspace_root`: {error}"))
                })?
                .into_path();
            if summary.workspace_root != resolved {
                summary.workspace_root = resolved;
                changed = true;
            }
        }
        if let Some(extra_roots) = update.extra_roots {
            let resolved = crate::canonicalize_roots(extra_roots).map_err(|error| {
                SessionRuntimeError::InvalidUpdate(format!("invalid `extra_roots`: {error}"))
            })?;
            if summary.extra_roots != resolved {
                summary.extra_roots = resolved;
                changed = true;
            }
        }
        if let Some(system_prompt_override) = update.system_prompt_override {
            let normalized = system_prompt_override
                .map(|prompt| prompt.trim().to_owned())
                .filter(|prompt| !prompt.is_empty());
            if summary.system_prompt_override != normalized {
                summary.system_prompt_override = normalized;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// Creates a new session in the store and publishes its creation event.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] if the session already exists or persistence fails.
    pub async fn create_session(
        &self,
        mut summary: SessionSummary,
    ) -> Result<SessionSummary, SessionRuntimeError> {
        summary.workspace_root = crate::WorkspaceRoot::resolve(&summary.workspace_root)
            .map_err(|error| {
                SessionRuntimeError::InvalidUpdate(format!("invalid `workspace_root`: {error}"))
            })?
            .into_path();
        summary.extra_roots = crate::canonicalize_roots(summary.extra_roots).map_err(|error| {
            SessionRuntimeError::InvalidUpdate(format!("invalid `extra_roots`: {error}"))
        })?;
        summary.system_prompt_override = summary
            .system_prompt_override
            .map(|prompt| prompt.trim().to_owned())
            .filter(|prompt| !prompt.is_empty());
        let envelope = self.store.create_session(summary.clone()).await?;
        self.hub.publish_durable(envelope);
        Ok(summary)
    }

    /// Deletes a session, shutting down any live actor before removing the projection.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] if the session does not exist or deletion fails.
    pub async fn delete_session(&self, id: &SessionId) -> Result<(), SessionRuntimeError> {
        let handle = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !registry.deleting.insert(id.clone()) {
                return Err(SessionRuntimeError::NotFound(id.clone()));
            }
            registry.actors.remove(id).map(|entry| entry.handle)
        };
        let result = async {
            if let Some(broker) = &self.approval_broker {
                broker.clear_session(id);
            }
            if let Some(handle) = handle {
                handle.cancel_compaction();
                handle.shutdown().await;
            }
            let session_lock = self.session_lock(id);
            let _guard = session_lock.lock().await;
            let envelope = self.store.delete_session(id).await?;
            self.hub.publish_durable(envelope);
            Ok(())
        }
        .await;
        {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.deleting.remove(id);
        }
        result
    }

    /// Stops every live session actor concurrently, cancelling active turns and
    /// failing queued turns.
    ///
    /// Actors are spawned lazily, so sessions without a live actor need no
    /// shutdown work; their durable state is already consistent.
    pub async fn shutdown(&self) {
        let handles: Vec<SessionHandle> = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut registry.actors)
                .into_values()
                .map(|entry| entry.handle)
                .collect()
        };
        for handle in &handles {
            handle.cancel_compaction();
        }
        join_all(handles.into_iter().map(|handle| async move {
            handle.shutdown().await;
        }))
        .await;
        self.hub.shutdown();
    }

    /// Submits a user message to a session's FIFO inbox.
    ///
    /// Actors are spawned lazily from durable store state when absent or after
    /// an unexpected exit. Archived sessions reject new messages.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, archived,
    /// or the actor fails to accept the message.
    pub async fn submit(
        &self,
        id: &SessionId,
        user_message: Message,
        model_override: Option<ModelRef>,
    ) -> Result<TurnId, SessionRuntimeError> {
        self.submit_with_options(id, user_message, model_override, None)
            .await
    }

    /// Submits a user message with optional per-turn model and reasoning-effort overrides.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, archived,
    /// or the actor fails to accept the message.
    pub async fn submit_with_options(
        &self,
        id: &SessionId,
        user_message: Message,
        model_override: Option<ModelRef>,
        reasoning_effort: Option<crate::ReasoningEffort>,
    ) -> Result<TurnId, SessionRuntimeError> {
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        self.submit_locked(id, user_message, model_override, reasoning_effort)
            .await
    }

    async fn submit_locked(
        &self,
        id: &SessionId,
        user_message: Message,
        model_override: Option<ModelRef>,
        reasoning_effort: Option<crate::ReasoningEffort>,
    ) -> Result<TurnId, SessionRuntimeError> {
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        if record.summary.status == SessionStatus::Archived {
            return Err(SessionRuntimeError::Archived(id.clone()));
        }

        let model = model_override.unwrap_or(record.summary.model);
        let turn_id = allocate_turn_id()?;

        // Enqueue under the shared registry mutex so neither actor idle-exit nor
        // concurrent session deletion can race with command submission.
        for attempt in 0..2 {
            let (generation, reply_rx) = self.enqueue_submit(
                id,
                turn_id.clone(),
                user_message.clone(),
                model.clone(),
                reasoning_effort,
            )?;
            match reply_rx.await {
                Ok(Ok(id)) => return Ok(id),
                Ok(Err(error)) => return Err(error),
                Err(_) if attempt == 0 => {
                    self.remove_actor_if_matches(id, generation);
                }
                Err(_) => return Err(SessionRuntimeError::ActorStopped),
            }
        }
        Err(SessionRuntimeError::ActorStopped)
    }

    /// Rewinds a session's durable conversation to just before a target user
    /// message and submits that message again as a fresh turn.
    ///
    /// When `turn_id` is `Some`, the target is the user message durably tagged
    /// with that turn; when `None`, the most recent user message is used, which
    /// also covers legacy sessions whose messages carry no turn id. The rewind
    /// is committed as a durable [`SessionEvent::ConversationRewound`] before
    /// resubmission, so a failed submit leaves the history rewound.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError::NotFound`] when the session is missing or
    /// being deleted, [`SessionRuntimeError::Archived`] when it is archived,
    /// [`SessionRuntimeError::Busy`] when a turn is running,
    /// [`SessionRuntimeError::InvalidTurn`] when no matching user message
    /// exists, or a store/actor error when rewinding or resubmitting fails.
    pub async fn regenerate(
        &self,
        id: &SessionId,
        turn_id: Option<&TurnId>,
    ) -> Result<TurnId, SessionRuntimeError> {
        self.regenerate_with_options(id, turn_id, None, None).await
    }

    /// Creates a new sibling branch at `turn_id` (or the latest user turn)
    /// without deleting the previous branch, optionally replacing the user text
    /// (`edited_content`) and/or overriding `reasoning_effort`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, archived,
    /// busy, or the target turn cannot be found.
    pub async fn regenerate_with_options(
        &self,
        id: &SessionId,
        turn_id: Option<&TurnId>,
        edited_content: Option<String>,
        reasoning_effort: Option<crate::ReasoningEffort>,
    ) -> Result<TurnId, SessionRuntimeError> {
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let mut record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        if record.summary.status == SessionStatus::Archived {
            return Err(SessionRuntimeError::Archived(id.clone()));
        }
        if record.summary.turn_status == TurnStatus::Running || self.has_live_actor(id) {
            return Err(SessionRuntimeError::Busy(id.clone()));
        }
        record.tree.ensure_bootstrapped(&record.messages);
        let target_index = match turn_id {
            Some(target) => record
                .messages
                .iter()
                .position(|message| {
                    message.role == Role::User && message.turn_id.as_ref() == Some(target)
                })
                .ok_or_else(|| {
                    SessionRuntimeError::InvalidTurn(format!(
                        "turn `{target}` has no matching user message in session `{id}`"
                    ))
                })?,
            None => record
                .messages
                .iter()
                .rposition(|message| message.role == Role::User)
                .ok_or_else(|| {
                    SessionRuntimeError::InvalidTurn(format!(
                        "session `{id}` has no user message to regenerate"
                    ))
                })?,
        };
        let original = &record.messages[target_index];
        let parent_turn_id = original
            .turn_id
            .as_ref()
            .and_then(|tid| record.tree.parent_of(tid.as_str()))
            .flatten()
            .and_then(|raw| TurnId::new(raw).ok());
        // Discard a half-finished cancelled leaf turn instead of keeping a dead
        // sibling branch in the conversation tree when the user regenerates it.
        let discard_cancelled_turn = original.turn_id.as_ref().and_then(|tid| {
            let is_active_leaf = record
                .tree
                .active_path_ids()
                .last()
                .is_some_and(|last| last == tid.as_str());
            if record.summary.turn_status == TurnStatus::Cancelled
                && is_active_leaf
                && record.tree.is_leaf(tid.as_str())
            {
                Some(tid.clone())
            } else {
                None
            }
        });
        let mut target_message = if let Some(new_text) = edited_content {
            let images: Vec<_> = original.images().into_iter().cloned().collect();
            Message::user_with_images(Some(&new_text), images)
        } else {
            original.clone()
        };
        target_message.turn_id = None;

        if let Some(cancelled_turn_id) = discard_cancelled_turn {
            let pruned = self
                .store
                .append_event(
                    id,
                    SessionEvent::BranchPruned {
                        turn_id: cancelled_turn_id,
                    },
                )
                .await?;
            self.hub.publish_durable(pruned);
        }

        let envelope = self
            .store
            .append_event(id, SessionEvent::BranchPrepared { parent_turn_id })
            .await?;
        self.hub.publish_durable(envelope);
        self.submit_locked(id, target_message, None, reasoning_effort)
            .await
    }

    /// Switches the active timeline of `id` to the branch containing `turn_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, busy, or
    /// `turn_id` does not exist in the session's conversation tree.
    pub async fn select_branch(
        &self,
        id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<SessionRecord, SessionRuntimeError> {
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let mut record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;
        if record.summary.turn_status == TurnStatus::Running || self.has_live_actor(id) {
            return Err(SessionRuntimeError::Busy(id.clone()));
        }
        record.tree.ensure_bootstrapped(&record.messages);
        if !record.tree.contains(turn_id.as_str()) {
            return Err(SessionRuntimeError::InvalidTurn(format!(
                "branch turn `{turn_id}` not found in session `{id}`"
            )));
        }
        let envelope = self
            .store
            .append_event(
                id,
                SessionEvent::BranchSelected {
                    turn_id: turn_id.clone(),
                },
            )
            .await?;
        record.apply_event(&envelope);
        self.hub.publish_durable(envelope);
        Ok(record)
    }

    /// Prepares a new fork point directly under `parent_turn_id` so the active
    /// timeline ends at `parent_turn_id` and the next user message creates a
    /// sibling child branch without removing any existing children.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, busy, or
    /// `parent_turn_id` does not exist in the session's conversation tree.
    pub async fn fork_branch(
        &self,
        id: &SessionId,
        parent_turn_id: &TurnId,
    ) -> Result<SessionRecord, SessionRuntimeError> {
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let mut record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;
        if record.summary.turn_status == TurnStatus::Running || self.has_live_actor(id) {
            return Err(SessionRuntimeError::Busy(id.clone()));
        }
        record.tree.ensure_bootstrapped(&record.messages);
        if !record.tree.contains(parent_turn_id.as_str()) {
            return Err(SessionRuntimeError::InvalidTurn(format!(
                "branch turn `{parent_turn_id}` not found in session `{id}`"
            )));
        }
        let envelope = self
            .store
            .append_event(
                id,
                SessionEvent::BranchPrepared {
                    parent_turn_id: Some(parent_turn_id.clone()),
                },
            )
            .await?;
        record.apply_event(&envelope);
        self.hub.publish_durable(envelope);
        Ok(record)
    }

    /// Prunes `turn_id` and all of its descendants from the session's
    /// conversation tree, switching to a surviving sibling when needed.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, busy, or
    /// `turn_id` does not exist in the session's conversation tree.
    pub async fn prune_branch(
        &self,
        id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<SessionRecord, SessionRuntimeError> {
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let mut record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;
        if record.summary.turn_status == TurnStatus::Running || self.has_live_actor(id) {
            return Err(SessionRuntimeError::Busy(id.clone()));
        }
        record.tree.ensure_bootstrapped(&record.messages);
        if !record.tree.contains(turn_id.as_str()) {
            return Err(SessionRuntimeError::InvalidTurn(format!(
                "branch turn `{turn_id}` not found in session `{id}`"
            )));
        }
        let envelope = self
            .store
            .append_event(
                id,
                SessionEvent::BranchPruned {
                    turn_id: turn_id.clone(),
                },
            )
            .await?;
        record.apply_event(&envelope);
        self.hub.publish_durable(envelope);
        Ok(record)
    }

    /// Clears a session's structured todo list, bumping its revision and
    /// broadcasting a durable [`SessionEvent::TodoUpdated`] event.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session does not exist or
    /// persistence fails.
    pub async fn clear_todos(
        &self,
        id: &SessionId,
    ) -> Result<crate::agent::todo::TodoList, SessionRuntimeError> {
        let session_lock = self.session_lock(id);
        let _guard = session_lock.lock().await;
        if self.is_deleting(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        let record = self
            .store
            .load_session(id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(id.clone()))?;
        let cleared = record.todos.cleared();
        let envelope = self
            .store
            .append_event(
                id,
                SessionEvent::TodoUpdated {
                    todos: cleared.clone(),
                },
            )
            .await?;
        self.hub.publish_durable(envelope);
        Ok(cleared)
    }

    /// Cancels the active turn in a session and drains any queued inbox turns.
    ///
    /// Drained queued turns were never started or persisted to durable history.
    /// Returns the drained queued [`TurnId`]s in FIFO order so callers can
    /// restore their drafts to the composer.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session does not exist.
    pub async fn stop(&self, id: &SessionId) -> Result<Vec<TurnId>, SessionRuntimeError> {
        if self.store.load_session(id).await?.is_none() {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        if let Some((generation, handle)) = self.get_actor(id) {
            handle.cancel_compaction();
            match handle.stop().await {
                Ok(withdrawn) => return Ok(withdrawn),
                Err(_) => {
                    self.remove_actor_if_matches(id, generation);
                }
            }
        }
        Ok(Vec::new())
    }

    /// Removes a single queued (not yet started) turn from a session's inbox.
    ///
    /// Returns `Ok(true)` if the turn was found in the pending inbox and
    /// removed, or `Ok(false)` if it was already dequeued or no actor is live.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session does not exist.
    pub async fn withdraw_queued(
        &self,
        id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<bool, SessionRuntimeError> {
        if self.store.load_session(id).await?.is_none() {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        if let Some((generation, handle)) = self.get_actor(id) {
            match handle.withdraw_queued(turn_id.clone()).await {
                Ok(withdrawn) => return Ok(withdrawn),
                Err(_) => {
                    self.remove_actor_if_matches(id, generation);
                }
            }
        }
        Ok(false)
    }

    /// Manually compacts a session through its actor.
    ///
    /// The leading turns selected by the configured `keep_recent_turns` are
    /// summarized by the attached [`ConversationCompactor`], a durable
    /// [`SessionEvent::ContextCompacted`](crate::SessionEvent::ContextCompacted)
    /// event is appended and published, and the full durable message history is
    /// retained. Fails with [`SessionRuntimeError::Busy`] while a turn is active
    /// and with [`SessionRuntimeError::NothingToCompact`] when no new prefix can
    /// be compacted.
    ///
    /// # Errors
    ///
    /// Returns [`SessionRuntimeError`] when the session is missing, busy,
    /// lacks a compactor, has nothing to compact, or the compactor or store
    /// fails.
    pub async fn compact(&self, id: &SessionId) -> Result<CompactionOutcome, SessionRuntimeError> {
        if self.store.load_session(id).await?.is_none() {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        if self.compactor.is_none() {
            return Err(SessionRuntimeError::CompactionUnavailable);
        }

        // Enqueue under the actors mutex so actor idle-exit cannot race with
        // compaction requests.
        for attempt in 0..2 {
            let (generation, reply_rx) = self.enqueue_compact(id)?;
            match reply_rx.await {
                Ok(Ok(outcome)) => return Ok(outcome),
                Ok(Err(error)) => return Err(error),
                Err(_) if attempt == 0 => {
                    self.remove_actor_if_matches(id, generation);
                }
                Err(_) => return Err(SessionRuntimeError::ActorStopped),
            }
        }
        Err(SessionRuntimeError::ActorStopped)
    }

    fn enqueue_submit(
        &self,
        id: &SessionId,
        turn_id: TurnId,
        user_message: Message,
        model: ModelRef,
        reasoning_effort: Option<crate::ReasoningEffort>,
    ) -> Result<
        (
            u64,
            tokio::sync::oneshot::Receiver<Result<TurnId, SessionRuntimeError>>,
        ),
        SessionRuntimeError,
    > {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (generation, handle) = self.ensure_actor_locked(&mut registry, id)?;
        match handle.try_enqueue_submit(
            turn_id.clone(),
            user_message.clone(),
            model.clone(),
            reasoning_effort,
        ) {
            Ok(rx) => Ok((generation, rx)),
            Err(EnqueueError::Full) => Err(SessionRuntimeError::Busy(id.clone())),
            Err(EnqueueError::Closed) => {
                if registry
                    .actors
                    .get(id)
                    .is_some_and(|entry| entry.generation == generation)
                {
                    registry.actors.remove(id);
                }
                let (next_gen, next_handle) = self.ensure_actor_locked(&mut registry, id)?;
                let rx = next_handle
                    .try_enqueue_submit(turn_id, user_message, model, reasoning_effort)
                    .map_err(|err| match err {
                        EnqueueError::Full => SessionRuntimeError::Busy(id.clone()),
                        EnqueueError::Closed => SessionRuntimeError::ActorStopped,
                    })?;
                Ok((next_gen, rx))
            }
        }
    }

    fn enqueue_compact(
        &self,
        id: &SessionId,
    ) -> Result<
        (
            u64,
            tokio::sync::oneshot::Receiver<Result<CompactionOutcome, SessionRuntimeError>>,
        ),
        SessionRuntimeError,
    > {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (generation, handle) = self.ensure_actor_locked(&mut registry, id)?;
        match handle.try_enqueue_compact() {
            Ok(rx) => Ok((generation, rx)),
            Err(EnqueueError::Full) => Err(SessionRuntimeError::Busy(id.clone())),
            Err(EnqueueError::Closed) => {
                if registry
                    .actors
                    .get(id)
                    .is_some_and(|entry| entry.generation == generation)
                {
                    registry.actors.remove(id);
                }
                let (next_gen, next_handle) = self.ensure_actor_locked(&mut registry, id)?;
                let rx = next_handle.try_enqueue_compact().map_err(|err| match err {
                    EnqueueError::Full => SessionRuntimeError::Busy(id.clone()),
                    EnqueueError::Closed => SessionRuntimeError::ActorStopped,
                })?;
                Ok((next_gen, rx))
            }
        }
    }

    fn ensure_actor_locked(
        &self,
        registry: &mut ActorRegistry,
        id: &SessionId,
    ) -> Result<(u64, SessionHandle), SessionRuntimeError> {
        if registry.deleting.contains(id) {
            return Err(SessionRuntimeError::NotFound(id.clone()));
        }
        if let Some(existing) = registry.actors.get(id)
            && !existing.handle.is_closed()
        {
            return Ok((existing.generation, existing.handle.clone()));
        }
        let generation = self.next_actor_generation.fetch_add(1, Ordering::Relaxed);
        let handle = SessionHandle::spawn(ActorSpawnConfig {
            session_id: id.clone(),
            generation,
            registry: Arc::clone(&self.registry),
            presets: Arc::clone(&self.presets),
            store: Arc::clone(&self.store),
            hub: self.hub.clone(),
            providers: self.providers.clone(),
            workspace_policy: Arc::clone(&self.workspace_policy),
            approval_broker: self.approval_broker.clone(),
            compactor: self.compactor.clone(),
            title_generator: self.title_generator.clone(),
            compaction: self.compaction,
            todo_config: self.todo_config.clone(),
            turn_timeout: self.turn_timeout,
            max_inbox_len: self.max_inbox_len,
        });
        registry.actors.insert(
            id.clone(),
            ActorEntry {
                generation,
                handle: handle.clone(),
            },
        );
        Ok((generation, handle))
    }

    fn session_lock(&self, id: &SessionId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .session_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = locks.get(id).and_then(Weak::upgrade) {
            return existing;
        }
        locks.retain(|_, weak| weak.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(id.clone(), Arc::downgrade(&lock));
        lock
    }

    fn has_live_actor(&self, id: &SessionId) -> bool {
        self.get_actor(id).is_some()
    }

    fn get_actor(&self, id: &SessionId) -> Option<(u64, SessionHandle)> {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry
            .actors
            .get(id)
            .filter(|entry| !entry.handle.is_closed())
            .map(|entry| (entry.generation, entry.handle.clone()))
    }

    fn remove_actor_if_matches(&self, id: &SessionId, generation: u64) {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registry
            .actors
            .get(id)
            .is_some_and(|entry| entry.generation == generation)
        {
            registry.actors.remove(id);
        }
    }

    fn is_deleting(&self, id: &SessionId) -> bool {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.deleting.contains(id)
    }
}

/// Allocates a turn ID that remains unique across runtime restarts, where the
/// store still retains events from previous `turn-N` numbering.
///
/// The format is `turn-{unix_nanos:x}-{suffix:x}`: at most 54 ASCII characters,
/// within the 64-character [`TurnId`] limit. The process-wide monotonic suffix
/// separates allocations that observe the same timestamp.
fn allocate_turn_id() -> Result<TurnId, SessionRuntimeError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| {
            SessionRuntimeError::Store(SessionStoreError::Backend(format!(
                "system clock is before the unix epoch: {error}"
            )))
        })?
        .as_nanos();
    let suffix = NEXT_TURN_SUFFIX.fetch_add(1, Ordering::Relaxed);
    TurnId::new(format!("turn-{nanos:x}-{suffix:x}"))
        .map_err(|error| SessionRuntimeError::Store(SessionStoreError::Backend(error.to_string())))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use futures::stream;
    use jiff::Timestamp;
    use tokio::sync::Notify;

    use super::{SessionRuntime, SessionRuntimeError, SessionUpdate, allocate_turn_id};
    use crate::sessions::{EventHub, MemorySessionStore};
    use crate::{
        Agent, AgentContext, ChatModel, ContentPart, FinishReason, Message, ModelError, ModelId,
        ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream, ModelStreamEvent,
        PresetId, ProviderId, ReActExecutor, SessionId, SessionStatus, SessionStore,
        SessionSummary, ToolRegistry, TurnStatus,
    };

    struct BlockingFirstModel {
        block_first: AtomicBool,
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl ChatModel for BlockingFirstModel {
        async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
            if self.block_first.swap(false, Ordering::SeqCst) {
                self.started.notify_one();
                self.release.notified().await;
            }
            let response = ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("ok".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            };
            Ok(Box::pin(stream::iter(vec![
                Ok(ModelStreamEvent::TextDelta("ok".to_owned())),
                Ok(ModelStreamEvent::End(response)),
            ])))
        }
    }

    fn test_summary(id: &str) -> SessionSummary {
        let now = Timestamp::now();
        SessionSummary {
            id: SessionId::new(id).expect("session id"),
            preset_id: PresetId::default(),
            workspace_root: PathBuf::from("."),
            extra_roots: Vec::new(),
            system_prompt_override: None,
            title: None,
            status: SessionStatus::Active,
            turn_status: TurnStatus::Idle,
            model: ModelRef::new(
                ProviderId::new("openai").expect("provider"),
                ModelId::new("gpt-test").expect("model"),
            ),
            created_at: now,
            updated_at: now,
        }
    }

    async fn wait_until(predicate: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !predicate() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("condition did not become true before timeout");
    }

    #[test]
    fn turn_ids_use_time_prefixed_format_and_are_unique() {
        let ids = (0..64)
            .map(|_| allocate_turn_id().expect("turn id"))
            .collect::<Vec<_>>();
        for id in &ids {
            let raw = id.as_str();
            assert!(raw.len() <= 64, "turn id too long: {raw}");
            let mut segments = raw.split('-');
            assert_eq!(segments.next(), Some("turn"));
            let nanos = segments.next().expect("timestamp segment");
            let suffix = segments.next().expect("suffix segment");
            assert!(segments.next().is_none(), "unexpected segment in {raw}");
            assert!(
                !nanos.is_empty() && nanos.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "nanos segment is not hex: {raw}"
            );
            assert!(
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "suffix segment is not hex: {raw}"
            );
        }
        let unique = ids.iter().cloned().collect::<BTreeSet<_>>();
        assert_eq!(unique.len(), ids.len());
    }

    #[tokio::test]
    async fn actor_exits_when_idle_and_rehydrates_on_next_submit() {
        let model = Arc::new(BlockingFirstModel {
            block_first: AtomicBool::new(false),
            started: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        });
        let agent = Agent::new(
            Arc::new(AgentContext {
                model,
                tools: Arc::new(ToolRegistry::new()),
                system_prompt: None,
                model_options: ModelOptions::default(),
            }),
            Arc::new(ReActExecutor::default()),
        );
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let runtime = SessionRuntime::new(agent, store, EventHub::default());
        let session_id = SessionId::new("idle-exit").expect("session id");
        runtime
            .create_session(test_summary("idle-exit"))
            .await
            .expect("create");
        assert_eq!(runtime.active_actor_count(), 0);

        runtime
            .submit(&session_id, Message::user("first"), None)
            .await
            .expect("submit first");
        wait_until(|| runtime.active_actor_count() == 0).await;

        let after_first = runtime
            .load_session(&session_id)
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(after_first.summary.turn_status, TurnStatus::Completed);
        assert_eq!(after_first.messages.len(), 2);

        runtime
            .submit(&session_id, Message::user("second"), None)
            .await
            .expect("submit second");
        wait_until(|| runtime.active_actor_count() == 0).await;

        let after_second = runtime
            .load_session(&session_id)
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(after_second.summary.turn_status, TurnStatus::Completed);
        assert_eq!(after_second.messages.len(), 4);
    }

    #[tokio::test]
    async fn inbox_rejects_submissions_beyond_max_len_with_busy() {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let model = Arc::new(BlockingFirstModel {
            block_first: AtomicBool::new(true),
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        });
        let agent = Agent::new(
            Arc::new(AgentContext {
                model,
                tools: Arc::new(ToolRegistry::new()),
                system_prompt: None,
                model_options: ModelOptions::default(),
            }),
            Arc::new(ReActExecutor::default()),
        );
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let runtime = SessionRuntime::new(agent, store, EventHub::default()).with_max_inbox_len(2);
        let session_id = SessionId::new("bounded-inbox").expect("session id");
        runtime
            .create_session(test_summary("bounded-inbox"))
            .await
            .expect("create");

        // Turn 1 becomes active and blocks inside the model stream.
        runtime
            .submit(&session_id, Message::user("t1"), None)
            .await
            .expect("submit t1");
        started.notified().await;

        // Turns 2 and 3 fill the bounded inbox (capacity 2).
        runtime
            .submit(&session_id, Message::user("t2"), None)
            .await
            .expect("submit t2");
        runtime
            .submit(&session_id, Message::user("t3"), None)
            .await
            .expect("submit t3");

        // Turn 4 exceeds `max_inbox_len` and is rejected immediately with Busy.
        let rejected = runtime
            .submit(&session_id, Message::user("t4"), None)
            .await
            .expect_err("fourth turn must be rejected when inbox is full");
        assert!(matches!(rejected, SessionRuntimeError::Busy(_)));

        // Release turn 1; all three accepted turns complete and the actor exits.
        release.notify_one();
        wait_until(|| runtime.active_actor_count() == 0).await;

        let final_record = runtime
            .load_session(&session_id)
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(final_record.summary.turn_status, TurnStatus::Completed);
        assert_eq!(final_record.messages.len(), 6);
    }

    #[tokio::test]
    async fn concurrent_update_session_preserves_independent_fields() {
        let model = Arc::new(BlockingFirstModel {
            block_first: AtomicBool::new(false),
            started: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        });
        let agent = Agent::new(
            Arc::new(AgentContext {
                model,
                tools: Arc::new(ToolRegistry::new()),
                system_prompt: None,
                model_options: ModelOptions::default(),
            }),
            Arc::new(ReActExecutor::default()),
        );
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let runtime = Arc::new(SessionRuntime::new(agent, store, EventHub::default()));
        let session_id = SessionId::new("concurrent-update").expect("session id");
        runtime
            .create_session(test_summary("concurrent-update"))
            .await
            .expect("create");

        let r1 = Arc::clone(&runtime);
        let r2 = Arc::clone(&runtime);
        let id1 = session_id.clone();
        let id2 = session_id.clone();

        let (res1, res2) = tokio::join!(
            tokio::spawn(async move {
                r1.update_session(
                    &id1,
                    SessionUpdate {
                        title: Some(Some("Renamed Title".to_owned())),
                        ..SessionUpdate::default()
                    },
                )
                .await
            }),
            tokio::spawn(async move {
                r2.update_session(
                    &id2,
                    SessionUpdate {
                        system_prompt_override: Some(Some("Be concise.".to_owned())),
                        ..SessionUpdate::default()
                    },
                )
                .await
            }),
        );

        res1.expect("task 1").expect("title update");
        res2.expect("task 2").expect("prompt update");

        let final_record = runtime
            .load_session(&session_id)
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(final_record.summary.title.as_deref(), Some("Renamed Title"));
        assert_eq!(
            final_record.summary.system_prompt_override.as_deref(),
            Some("Be concise.")
        );
    }

    #[tokio::test]
    async fn concurrent_regenerate_serializes_and_rejects_second_while_running() {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let model = Arc::new(BlockingFirstModel {
            block_first: AtomicBool::new(false),
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        });
        let agent = Agent::new(
            Arc::new(AgentContext {
                model: Arc::clone(&model) as Arc<dyn ChatModel>,
                tools: Arc::new(ToolRegistry::new()),
                system_prompt: None,
                model_options: ModelOptions::default(),
            }),
            Arc::new(ReActExecutor::default()),
        );
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let runtime = Arc::new(SessionRuntime::new(agent, store, EventHub::default()));
        let session_id = SessionId::new("concurrent-regen").expect("session id");
        runtime
            .create_session(test_summary("concurrent-regen"))
            .await
            .expect("create");

        runtime
            .submit(&session_id, Message::user("hello"), None)
            .await
            .expect("initial submit");
        wait_until(|| runtime.active_actor_count() == 0).await;

        // Block the regenerated turn so the second concurrent regenerate must see Busy.
        model.block_first.store(true, Ordering::SeqCst);

        let r1 = Arc::clone(&runtime);
        let r2 = Arc::clone(&runtime);
        let id1 = session_id.clone();
        let id2 = session_id.clone();

        let (res1, res2) = tokio::join!(
            tokio::spawn(async move { r1.regenerate(&id1, None).await }),
            tokio::spawn(async move { r2.regenerate(&id2, None).await }),
        );
        let outcomes = [res1.expect("task 1"), res2.expect("task 2")];
        let ok_count = outcomes.iter().filter(|r| r.is_ok()).count();
        let busy_count = outcomes
            .iter()
            .filter(|r| matches!(r, Err(SessionRuntimeError::Busy(_))))
            .count();
        assert_eq!(ok_count, 1, "exactly one regenerate must succeed");
        assert_eq!(busy_count, 1, "second regenerate must be rejected as Busy");

        started.notified().await;
        release.notify_one();
        wait_until(|| runtime.active_actor_count() == 0).await;

        let final_record = runtime
            .load_session(&session_id)
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(final_record.summary.turn_status, TurnStatus::Completed);
        assert_eq!(final_record.messages.len(), 2);
    }

    #[tokio::test]
    async fn concurrent_delete_and_submit_leaves_no_orphan_actor() {
        let model = Arc::new(BlockingFirstModel {
            block_first: AtomicBool::new(false),
            started: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        });
        let agent = Agent::new(
            Arc::new(AgentContext {
                model,
                tools: Arc::new(ToolRegistry::new()),
                system_prompt: None,
                model_options: ModelOptions::default(),
            }),
            Arc::new(ReActExecutor::default()),
        );
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let runtime = Arc::new(SessionRuntime::new(agent, store, EventHub::default()));

        for idx in 0..8 {
            let raw = format!("delete-race-{idx}");
            let session_id = SessionId::new(&raw).expect("session id");
            runtime
                .create_session(test_summary(&raw))
                .await
                .expect("create");

            let r_del = Arc::clone(&runtime);
            let r_sub = Arc::clone(&runtime);
            let id_del = session_id.clone();
            let id_sub = session_id.clone();

            let (del_res, sub_res) = tokio::join!(
                tokio::spawn(async move { r_del.delete_session(&id_del).await }),
                tokio::spawn(
                    async move { r_sub.submit(&id_sub, Message::user("race"), None).await }
                ),
            );
            del_res.expect("delete task").expect("delete succeeds");
            let _ = sub_res.expect("submit task");

            wait_until(|| runtime.active_actor_count() == 0).await;
            assert!(
                runtime
                    .load_session(&session_id)
                    .await
                    .expect("load")
                    .is_none(),
                "deleted session must stay removed"
            );
        }
    }
}
