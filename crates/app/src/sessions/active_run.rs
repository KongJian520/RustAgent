//! Single active agent turn owned by a [`SessionActor`](super::actor::SessionActor).

use std::time::Instant;

use harness_core::{
    Agent, AgentError, AgentEvent, AgentEventSender, AgentInput, Message, ModelRef, TurnId,
    TurnOutcome, TurnScope,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const AGENT_EVENT_BUFFER: usize = 128;

/// One running agent turn with cooperative cancellation and an execution handle.
pub(super) struct ActiveRun {
    pub(super) turn_id: TurnId,
    cancel: CancellationToken,
    stream_index: u64,
    task: JoinHandle<Result<TurnOutcome, AgentError>>,
}

impl ActiveRun {
    /// Spawns one turn against `agent` and returns its control handle together
    /// with the receiver for execution events.
    pub(super) fn spawn(
        agent: Agent,
        turn_id: TurnId,
        model: ModelRef,
        messages: Vec<Message>,
        deadline: Option<Instant>,
    ) -> (Self, mpsc::Receiver<AgentEvent>) {
        let cancel = CancellationToken::new();
        let scope = TurnScope {
            cancel: cancel.clone(),
            deadline,
        };
        let (tx, rx) = mpsc::channel(AGENT_EVENT_BUFFER);
        let input = AgentInput::new(messages, model).with_events(AgentEventSender::new(tx));
        let task = tokio::spawn(async move { agent.run(scope, input).await });
        let run = Self {
            turn_id,
            cancel,
            stream_index: 0,
            task,
        };
        (run, rx)
    }

    /// Requests cooperative cancellation of this turn.
    pub(super) fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Allocates the next ephemeral stream delta index for this turn.
    pub(super) fn next_stream_index(&mut self) -> u64 {
        let index = self.stream_index;
        self.stream_index = self.stream_index.saturating_add(1);
        index
    }

    /// Polls or awaits completion of the underlying agent task.
    pub(super) async fn join(&mut self) -> Result<TurnOutcome, AgentError> {
        (&mut self.task)
            .await
            .map_err(|error| AgentError::InvalidStream(format!("agent task panicked: {error}")))?
    }
}
