//! Cloneable session handle and actor command channel types.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use crate::compaction::{CompactionConfig, ConversationCompactor};
use crate::presets::PresetRegistry;
use crate::provider::ProviderConfigStore;
use crate::title::TitleGenerator;
use crate::{
    ApprovalBroker, Message, ModelRef, SessionId, SessionStore, TurnId, WorkspacePolicyStore,
};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::super::event_hub::EventHub;
use super::super::runtime::{CompactionOutcome, SessionRuntimeError, SharedActorRegistry};
use super::ActorState;

const COMMAND_BUFFER: usize = 64;

/// Failure returned when synchronously enqueuing a command onto a session actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::sessions) enum EnqueueError {
    Full,
    Closed,
}

impl<T> From<TrySendError<T>> for EnqueueError {
    fn from(error: TrySendError<T>) -> Self {
        match error {
            TrySendError::Full(_) => Self::Full,
            TrySendError::Closed(_) => Self::Closed,
        }
    }
}

/// Configuration bundle used to spawn one per-session actor.
pub(in crate::sessions) struct ActorSpawnConfig {
    pub(in crate::sessions) session_id: SessionId,
    pub(in crate::sessions) generation: u64,
    pub(in crate::sessions) registry: SharedActorRegistry,
    pub(in crate::sessions) presets: Arc<PresetRegistry>,
    pub(in crate::sessions) store: Arc<dyn SessionStore>,
    pub(in crate::sessions) hub: EventHub,
    pub(in crate::sessions) providers: Option<Arc<ProviderConfigStore>>,
    pub(in crate::sessions) workspace_policy: Arc<WorkspacePolicyStore>,
    pub(in crate::sessions) approval_broker: Option<Arc<ApprovalBroker>>,
    pub(in crate::sessions) compactor: Option<Arc<dyn ConversationCompactor>>,
    pub(in crate::sessions) title_generator: Option<Arc<dyn TitleGenerator>>,
    pub(in crate::sessions) compaction: CompactionConfig,
    pub(in crate::sessions) todo_config: crate::TodoConfig,
    pub(in crate::sessions) turn_timeout: Option<Duration>,
    pub(in crate::sessions) max_inbox_len: usize,
}

/// Cloneable handle used by [`SessionRuntime`](super::super::runtime::SessionRuntime)
/// to talk to one session actor.
#[derive(Clone)]
pub(in crate::sessions) struct SessionHandle {
    tx: mpsc::Sender<ActorCommand>,
    compaction_cancel: Arc<StdMutex<Option<CancellationToken>>>,
}

impl SessionHandle {
    /// Spawns a dedicated actor task for one session.
    pub(in crate::sessions) fn spawn(config: ActorSpawnConfig) -> Self {
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        let compaction_cancel = Arc::new(StdMutex::new(None));
        let actor = ActorState {
            session_id: config.session_id,
            generation: config.generation,
            registry: config.registry,
            presets: config.presets,
            store: config.store,
            hub: config.hub,
            providers: config.providers,
            workspace_policy: config.workspace_policy,
            approval_broker: config.approval_broker,
            compactor: config.compactor,
            title_generator: config.title_generator,
            compaction: config.compaction,
            todo_config: config.todo_config,
            turn_timeout: config.turn_timeout,
            max_inbox_len: config.max_inbox_len,
            compaction_cancel: Arc::clone(&compaction_cancel),
            inbox: VecDeque::new(),
            active: None,
            event_rx: None,
            pending_tool_calls: BTreeMap::new(),
            partial_text: String::new(),
            partial_reasoning: String::new(),
        };
        tokio::spawn(actor.run(rx));
        Self {
            tx,
            compaction_cancel,
        }
    }

    pub(in crate::sessions) fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Cancels a compaction currently running in this session's actor, if any.
    pub(in crate::sessions) fn cancel_compaction(&self) {
        let guard = self
            .compaction_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(token) = guard.as_ref() {
            token.cancel();
        }
    }

    pub(in crate::sessions) fn try_enqueue_submit(
        &self,
        turn_id: TurnId,
        user_message: Message,
        model: ModelRef,
        reasoning_effort: Option<crate::ReasoningEffort>,
    ) -> Result<oneshot::Receiver<Result<TurnId, SessionRuntimeError>>, EnqueueError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx.try_send(ActorCommand::Submit {
            turn: Box::new(QueuedTurn {
                turn_id,
                user_message,
                model,
                reasoning_effort,
            }),
            reply: reply_tx,
        })?;
        Ok(reply_rx)
    }

    pub(in crate::sessions) fn try_enqueue_compact(
        &self,
    ) -> Result<oneshot::Receiver<Result<CompactionOutcome, SessionRuntimeError>>, EnqueueError>
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .try_send(ActorCommand::Compact { reply: reply_tx })?;
        Ok(reply_rx)
    }

    pub(in crate::sessions) async fn stop(&self) -> Result<Vec<TurnId>, SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Stop { reply: reply_tx })
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?;
        reply_rx
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?
    }

    pub(in crate::sessions) async fn withdraw_queued(
        &self,
        turn_id: TurnId,
    ) -> Result<bool, SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::WithdrawQueued {
                turn_id,
                reply: reply_tx,
            })
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?;
        reply_rx
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?
    }

    pub(in crate::sessions) async fn shutdown(&self) {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(ActorCommand::Shutdown { reply: reply_tx })
            .await
            .is_ok()
        {
            let _ = reply_rx.await;
        }
    }
}

pub(super) enum ActorCommand {
    Submit {
        turn: Box<QueuedTurn>,
        reply: oneshot::Sender<Result<TurnId, SessionRuntimeError>>,
    },
    Stop {
        reply: oneshot::Sender<Result<Vec<TurnId>, SessionRuntimeError>>,
    },
    WithdrawQueued {
        turn_id: TurnId,
        reply: oneshot::Sender<Result<bool, SessionRuntimeError>>,
    },
    Compact {
        reply: oneshot::Sender<Result<CompactionOutcome, SessionRuntimeError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

pub(super) struct QueuedTurn {
    pub(super) turn_id: TurnId,
    pub(super) user_message: Message,
    pub(super) model: ModelRef,
    pub(super) reasoning_effort: Option<crate::ReasoningEffort>,
}
