//! Cloneable session handle and actor command channel types.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use harness_core::compaction::ConversationCompactor;
use harness_core::provider::ProviderConfigStore;
use harness_core::{Message, ModelRef, SessionId, SessionStore, TurnId};
use tokio::sync::{mpsc, oneshot};

use super::super::event_hub::EventHub;
use super::super::runtime::{CompactionOutcome, SessionRuntimeError};
use super::ActorState;
use crate::config::CompactionConfig;
use crate::presets::PresetRegistry;

const COMMAND_BUFFER: usize = 64;

/// Cloneable handle used by [`SessionRuntime`](super::super::runtime::SessionRuntime)
/// to talk to one session actor.
#[derive(Clone)]
pub(in crate::sessions) struct SessionHandle {
    tx: mpsc::Sender<ActorCommand>,
}

impl SessionHandle {
    /// Spawns a dedicated actor task for one session.
    pub(in crate::sessions) fn spawn(
        session_id: SessionId,
        presets: Arc<PresetRegistry>,
        store: Arc<dyn SessionStore>,
        hub: EventHub,
        providers: Option<Arc<ProviderConfigStore>>,
        compactor: Option<Arc<dyn ConversationCompactor>>,
        compaction: CompactionConfig,
    ) -> Self {
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        let actor = ActorState {
            session_id,
            presets,
            store,
            hub,
            providers,
            compactor,
            compaction,
            inbox: VecDeque::new(),
            active: None,
            event_rx: None,
            pending_tool_calls: BTreeMap::new(),
        };
        tokio::spawn(actor.run(rx));
        Self { tx }
    }

    pub(in crate::sessions) fn is_closed(&self) -> bool {
        self.tx.is_closed()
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
