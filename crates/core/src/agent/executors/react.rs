//! `ReAct` execution strategy.

use std::num::NonZeroUsize;
use std::sync::Arc;

use futures::StreamExt as _;
use futures::future::BoxFuture;

use crate::agent::{
    AgentContext, AgentError, AgentEvent, AgentEventSender, AgentExecutor, AgentInput, TurnOutcome,
    TurnScope, TurnSummary,
};
use crate::model::{Message, ModelRequest, ModelStreamEvent, TokenUsage};
use crate::tool::ToolStatus;

/// Default maximum number of model calls in a `ReAct` turn.
pub const DEFAULT_MAX_STEPS: usize = 32;

/// `ReAct` strategy: alternate model decisions with tool execution.
pub struct ReActExecutor {
    max_steps: NonZeroUsize,
}

impl Default for ReActExecutor {
    fn default() -> Self {
        Self {
            max_steps: NonZeroUsize::new(DEFAULT_MAX_STEPS)
                .expect("DEFAULT_MAX_STEPS must be non-zero"),
        }
    }
}

impl ReActExecutor {
    /// Creates a `ReAct` executor with a non-zero step limit.
    #[must_use]
    pub const fn new(max_steps: NonZeroUsize) -> Self {
        Self { max_steps }
    }

    async fn execute_inner(
        &self,
        context: Arc<AgentContext>,
        scope: TurnScope,
        input: AgentInput,
    ) -> Result<TurnOutcome, AgentError> {
        let events = input.events;
        let max_steps = self.max_steps.get();
        let mut request = ModelRequest {
            model: input.model,
            system: context.system_prompt.as_deref().map(str::to_owned),
            messages: input.messages,
            tools: context.tools.specs(),
            options: context.model_options.clone(),
        };
        let mut usage = TokenUsage::default();
        let mut final_text = String::new();

        for step in 1..=max_steps {
            let mut stream = tokio::select! {
                biased;
                error = scope.cancelled_or_expired() => return Err(error),
                result = context.model.stream(request.clone()) => result?,
            };
            let mut response = None;
            loop {
                let event = tokio::select! {
                    biased;
                    error = scope.cancelled_or_expired() => return Err(error),
                    event = stream.next() => event,
                };
                let Some(event) = event else {
                    break;
                };
                match event? {
                    ModelStreamEvent::TextDelta(delta) => {
                        emit_event(events.as_ref(), AgentEvent::TextDelta { step, delta }).await?;
                    }
                    ModelStreamEvent::ReasoningDelta(delta) => {
                        emit_event(events.as_ref(), AgentEvent::ReasoningDelta { step, delta })
                            .await?;
                    }
                    ModelStreamEvent::End(model_response) => {
                        response = Some(model_response);
                    }
                    ModelStreamEvent::Start
                    | ModelStreamEvent::ToolCallDelta(_)
                    | ModelStreamEvent::ProviderStateDelta(_)
                    | ModelStreamEvent::Heartbeat => {}
                }
            }
            let response = response.ok_or_else(|| {
                AgentError::InvalidStream("stream ended without an End event".to_owned())
            })?;

            if let Some(step_usage) = response.usage {
                usage.accumulate(step_usage);
                emit_event(
                    events.as_ref(),
                    AgentEvent::ModelUsageRecorded {
                        step,
                        model: request.model.clone(),
                        usage: step_usage,
                    },
                )
                .await?;
            }
            let mut message = response.message;
            message.usage = response.usage;
            let round_text = message.text();
            if !round_text.is_empty() {
                final_text = round_text;
            }

            let tool_calls = message.tool_calls();
            emit_event(
                events.as_ref(),
                AgentEvent::MessageProduced {
                    message: message.clone(),
                },
            )
            .await?;
            if tool_calls.is_empty() {
                return Ok(TurnOutcome::Completed(TurnSummary {
                    final_text,
                    steps_executed: step,
                    usage,
                }));
            }

            request.messages.push(message);
            execute_tool_calls(
                &context,
                &scope,
                events.as_ref(),
                step,
                &tool_calls,
                &mut request.messages,
            )
            .await?;
        }

        Ok(TurnOutcome::MaxStepsReached {
            partial: TurnSummary {
                final_text,
                steps_executed: max_steps,
                usage,
            },
        })
    }
}

async fn execute_tool_calls(
    context: &AgentContext,
    scope: &TurnScope,
    events: Option<&AgentEventSender>,
    step: usize,
    tool_calls: &[crate::model::ToolCall],
    messages: &mut Vec<Message>,
) -> Result<(), AgentError> {
    for call in tool_calls {
        let tool = context
            .tools
            .get(&call.name)
            .ok_or_else(|| AgentError::UnknownTool {
                name: call.name.clone(),
            })?;
        emit_event(
            events,
            AgentEvent::ToolCallStarted {
                step,
                call: call.clone(),
            },
        )
        .await?;
        let output = tokio::select! {
            biased;
            error = scope.cancelled_or_expired() => return Err(error),
            output = tool.call(call.arguments.clone()) => output,
        };
        let is_error = output.status == ToolStatus::Error;
        emit_event(
            events,
            AgentEvent::ToolCallFinished {
                step,
                call_id: call.call_id.clone(),
                content: output.content.clone(),
                is_error,
            },
        )
        .await?;
        let tool_message = Message::tool_result(call, output.content, is_error);
        emit_event(
            events,
            AgentEvent::MessageProduced {
                message: tool_message.clone(),
            },
        )
        .await?;
        messages.push(tool_message);
    }
    Ok(())
}

async fn emit_event(
    sender: Option<&AgentEventSender>,
    event: AgentEvent,
) -> Result<(), AgentError> {
    if let Some(sender) = sender {
        sender.send(event).await?;
    }
    Ok(())
}

impl AgentExecutor for ReActExecutor {
    fn execute(
        &self,
        context: Arc<AgentContext>,
        scope: TurnScope,
        input: AgentInput,
    ) -> BoxFuture<'_, Result<TurnOutcome, AgentError>> {
        Box::pin(async move { self.execute_inner(context, scope, input).await })
    }
}
