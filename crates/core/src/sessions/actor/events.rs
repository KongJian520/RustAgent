//! Durable persistence of active-turn agent events and incomplete tool-group repair.

use crate::{
    AgentError, AgentEvent, ContentPart, Message, Role, SessionEvent, SessionId, StreamDelta,
    StreamDeltaKind, TurnId, TurnOutcome,
};

use super::super::active_run::ActiveRun;
use super::super::event_hub::EventHub;
use super::super::repair::synthetic_tool_result;
use super::super::runtime::SessionRuntimeError;
use super::ActorState;

impl ActorState {
    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive mapping from agent events to durable and ephemeral session events"
    )]
    pub(super) async fn handle_agent_event(
        &mut self,
        event: AgentEvent,
    ) -> Result<(), SessionRuntimeError> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        let turn_id = active.turn_id.clone();

        match event {
            AgentEvent::TextDelta { step, delta } => {
                self.partial_text.push_str(&delta);
                publish_stream_delta(
                    &self.hub,
                    &self.session_id,
                    active,
                    turn_id,
                    step,
                    StreamDeltaKind::Text(delta),
                );
            }
            AgentEvent::ReasoningDelta { step, delta } => {
                self.partial_reasoning.push_str(&delta);
                publish_stream_delta(
                    &self.hub,
                    &self.session_id,
                    active,
                    turn_id,
                    step,
                    StreamDeltaKind::Reasoning(delta),
                );
            }
            AgentEvent::ToolCallDelta { step, call } => {
                publish_stream_delta(
                    &self.hub,
                    &self.session_id,
                    active,
                    turn_id,
                    step,
                    StreamDeltaKind::ToolCall(call),
                );
            }
            AgentEvent::ToolCallStarted { step, call } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::ToolCallStarted {
                            turn_id,
                            step,
                            call,
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
            AgentEvent::ToolCallFinished {
                step,
                call_id,
                content,
                is_error,
            } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::ToolCallFinished {
                            turn_id,
                            step,
                            call_id,
                            content,
                            is_error,
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
            AgentEvent::MessageProduced { mut message } => {
                message.turn_id = Some(turn_id.clone());
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::MessageAdded {
                            turn_id,
                            message: message.clone(),
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
                // The finalized message supersedes any streamed deltas; clearing
                // here prevents a later cancellation from persisting a duplicate.
                self.partial_text.clear();
                self.partial_reasoning.clear();
                self.track_tool_calls(&message);
            }
            AgentEvent::ModelUsageRecorded { model, usage, .. } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::ModelUsageRecorded {
                            turn_id,
                            model,
                            usage,
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
        }
        Ok(())
    }

    pub(super) async fn finish_active(&mut self) -> Result<(), SessionRuntimeError> {
        let Some(mut active) = self.active.take() else {
            return Ok(());
        };
        let turn_id = active.turn_id.clone();
        let outcome = active.join().await;
        let completed = outcome.is_ok();
        let title_reply = match &outcome {
            Ok(TurnOutcome::Completed(summary)) => Some(summary.final_text.clone()),
            Ok(TurnOutcome::MaxStepsReached { partial }) => Some(partial.final_text.clone()),
            Err(_) => None,
        };
        if outcome.is_err() {
            self.persist_partial_assistant(&turn_id).await?;
        }
        let terminal_event = match outcome {
            Ok(outcome) => SessionEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                outcome,
            },
            Err(AgentError::Cancelled) => SessionEvent::TurnCancelled {
                turn_id: turn_id.clone(),
            },
            Err(error) => SessionEvent::TurnFailed {
                turn_id: turn_id.clone(),
                error: error.to_string(),
            },
        };
        if !self.pending_tool_calls.is_empty() {
            if completed {
                tracing::warn!(
                    session_id = %self.session_id,
                    turn_id = %turn_id,
                    pending = self.pending_tool_calls.len(),
                    "turn completed with unresolved tool calls; synthesizing error results"
                );
            }
            self.repair_pending_tool_calls(&turn_id).await?;
        }
        let envelope = self
            .store
            .append_event(&self.session_id, terminal_event)
            .await?;
        self.hub.publish_durable(envelope);
        if let Some(assistant_reply) = title_reply {
            self.maybe_generate_title(&assistant_reply).await;
        }
        Ok(())
    }

    /// Persists streamed text/reasoning as an assistant message when a turn
    /// ends abnormally before the model finalized its message.
    ///
    /// Buffers are cleared whenever `MessageProduced` is durably recorded, so
    /// turns that already committed their assistant message (for example while
    /// executing tools) never produce a duplicate partial message here.
    async fn persist_partial_assistant(
        &mut self,
        turn_id: &TurnId,
    ) -> Result<(), SessionRuntimeError> {
        let has_reasoning = !self.partial_reasoning.trim().is_empty();
        let has_text = !self.partial_text.trim().is_empty();
        if !has_reasoning && !has_text {
            self.partial_text.clear();
            self.partial_reasoning.clear();
            return Ok(());
        }
        let mut parts = Vec::with_capacity(2);
        if has_reasoning {
            parts.push(ContentPart::Reasoning(std::mem::take(
                &mut self.partial_reasoning,
            )));
        }
        if has_text {
            parts.push(ContentPart::Text(std::mem::take(&mut self.partial_text)));
        }
        self.partial_text.clear();
        self.partial_reasoning.clear();
        let mut message = Message::assistant(parts);
        message.turn_id = Some(turn_id.clone());
        let envelope = self
            .store
            .append_event(
                &self.session_id,
                SessionEvent::MessageAdded {
                    turn_id: turn_id.clone(),
                    message,
                },
            )
            .await?;
        self.hub.publish_durable(envelope);
        Ok(())
    }

    /// Tracks durable assistant tool calls and removes them as matching tool
    /// results are persisted, so incomplete groups can be repaired before a
    /// non-completed turn ends.
    fn track_tool_calls(&mut self, message: &Message) {
        for part in &message.parts {
            match part {
                ContentPart::ToolCall(call) if message.role == Role::Assistant => {
                    self.pending_tool_calls
                        .insert(call.call_id.clone(), call.clone());
                }
                ContentPart::ToolResult { call_id, .. } => {
                    self.pending_tool_calls.remove(call_id);
                }
                _ => {}
            }
        }
    }

    /// Persists synthetic error tool results for every tool call still pending
    /// in the closing turn.
    ///
    /// Persistence failures abort the terminal event so the turn stays
    /// `running` and startup recovery can retry the repair instead of
    /// committing an incomplete history.
    async fn repair_pending_tool_calls(
        &mut self,
        turn_id: &TurnId,
    ) -> Result<(), SessionRuntimeError> {
        let pending = std::mem::take(&mut self.pending_tool_calls);
        for (call_id, call) in pending {
            let mut message = synthetic_tool_result(&call);
            message.turn_id = Some(turn_id.clone());
            let envelope = self
                .store
                .append_event(
                    &self.session_id,
                    SessionEvent::MessageAdded {
                        turn_id: turn_id.clone(),
                        message,
                    },
                )
                .await
                .inspect_err(|error| {
                    tracing::error!(
                        session_id = %self.session_id,
                        turn_id = %turn_id,
                        call_id = %call_id,
                        error = %error,
                        "failed to persist synthetic tool result for incomplete tool call"
                    );
                })?;
            self.hub.publish_durable(envelope);
        }
        Ok(())
    }

    pub(super) async fn cancel_active_and_drain(&mut self) {
        if let Some(active) = &self.active {
            active.cancel();
        }
        // Drop the receiver so the agent fails fast via AgentEventSender::send.
        self.event_rx = None;
        if let Err(error) = self.finish_active().await {
            tracing::error!(
                session_id = %self.session_id,
                error = %error,
                "failed to persist terminal event while cancelling active turn"
            );
        }
    }
}

/// Publishes one ephemeral live delta while keeping durable sequencing untouched.
fn publish_stream_delta(
    hub: &EventHub,
    session_id: &SessionId,
    active: &mut ActiveRun,
    turn_id: TurnId,
    step: usize,
    kind: StreamDeltaKind,
) {
    let stream_index = active.next_stream_index();
    hub.publish_delta(StreamDelta {
        session_id: session_id.clone(),
        turn_id,
        stream_index,
        step,
        kind,
    });
}
