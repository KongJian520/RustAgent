//! Cloneable session handle and actor command channel types.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use crate::compaction::{CompactionConfig, ConversationCompactor};
use crate::presets::PresetRegistry;
use crate::provider::ProviderConfigStore;
use crate::title::TitleGenerator;
use crate::{Message, ModelRef, SessionId, SessionStore, TurnId, WorkspacePolicyStore};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::super::event_hub::EventHub;
use super::super::runtime::{CompactionOutcome, SessionRuntimeError};
use super::ActorState;

const COMMAND_BUFFER: usize = 64;

/// Cloneable handle used by [`SessionRuntime`](super::super::runtime::SessionRuntime)
/// to talk to one session actor.
#[derive(Clone)]
pub(in crate::sessions) struct SessionHandle {
    tx: mpsc::Sender<ActorCommand>,
    compaction_cancel: Arc<StdMutex<Option<CancellationToken>>>,
}

impl SessionHandle {
    /// Spawns a dedicated actor task for one session.
    #[expect(
        clippy::too_many_arguments,
        reason = "actor spawn wires one session's shared runtime dependencies"
    )]
    pub(in crate::sessions) fn spawn(
        session_id: SessionId,
        presets: Arc<PresetRegistry>,
        store: Arc<dyn SessionStore>,
        hub: EventHub,
        providers: Option<Arc<ProviderConfigStore>>,
        workspace_policy: Arc<WorkspacePolicyStore>,
        compactor: Option<Arc<dyn ConversationCompactor>>,
        title_generator: Option<Arc<dyn TitleGenerator>>,
        compaction: CompactionConfig,
        turn_timeout: Option<Duration>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        let compaction_cancel = Arc::new(StdMutex::new(None));
        let actor = ActorState {
            session_id,
            presets,
            store,
            hub,
            providers,
            workspace_policy,
            compactor,
            title_generator,
            compaction,
            turn_timeout,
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

    pub(in crate::sessions) async fn submit(
        &self,
        turn_id: TurnId,
        user_message: Message,
        model: ModelRef,
    ) -> Result<TurnId, SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Submit {
                turn: Box::new(QueuedTurn {
                    turn_id,
                    user_message,
                    model,
                }),
                reply: reply_tx,
            })
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?;
        reply_rx
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?
    }

    pub(in crate::sessions) async fn compact(
        &self,
    ) -> Result<CompactionOutcome, SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Compact { reply: reply_tx })
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?;
        reply_rx
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?
    }

    pub(in crate::sessions) async fn stop(&self) -> Result<(), SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Stop { reply: reply_tx })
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
        reply: oneshot::Sender<Result<(), SessionRuntimeError>>,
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
}
