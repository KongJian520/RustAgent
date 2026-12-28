//! `ReAct` execution strategy.

use std::num::NonZeroUsize;
use std::sync::Arc;

use futures::StreamExt as _;
use futures::future::BoxFuture;

use crate::agent::{
    AgentContext, AgentError, AgentEvent, AgentEventSender, AgentExecutor, AgentInput,
    ContextBudget, TokenCalibrator, TrimOutcome, TurnOutcome, TurnScope, TurnSummary,
    prepare_model_request,
};
use crate::model::{Message, ModelRequest, ModelStreamEvent, TokenUsage};
use crate::tools::ToolStatus;

/// Default maximum number of model calls in a `ReAct` turn.
pub const DEFAULT_MAX_STEPS: usize = 32;

/// `ReAct` strategy: alternate model decisions with tool execution.
pub struct ReActExecutor {
    max_steps: NonZeroUsize,
    calibrator: TokenCalibrator,
}

impl Default for ReActExecutor {
    fn default() -> Self {
        Self {
            max_steps: NonZeroUsize::new(DEFAULT_MAX_STEPS)
                .expect("DEFAULT_MAX_STEPS must be non-zero"),
            calibrator: TokenCalibrator::new(),
        }
    }
}

impl ReActExecutor {
    /// Creates a `ReAct` executor with a non-zero step limit.
    #[must_use]
    pub fn new(max_steps: NonZeroUsize) -> Self {
        Self {
            max_steps,
            calibrator: TokenCalibrator::new(),
        }
    }

    /// Returns the per-model token estimator calibrator updated from observed
    /// provider usage.
    #[must_use]
    pub const fn calibrator(&self) -> &TokenCalibrator {
        &self.calibrator
    }

    fn prepare_step_request(
        &self,
        request: &mut ModelRequest,
        context_budget: Option<&ContextBudget>,
        step: usize,
    ) -> Result<(ModelRequest, TrimOutcome), AgentError> {
        let calibration_factor = self.calibrator.factor_for(&request.model);
        let (step_request, trim_outcome) =
            prepare_model_request(request, context_budget, calibration_factor)?;
        if trim_outcome.trimmed {
            tracing::info!(
                provider_id = %request.model.provider_id,
                model_id = %request.model.model_id,
                step,
                dropped_turns = trim_outcome.dropped_turns,
                dropped_messages = trim_outcome.dropped_messages,
                estimated_input_tokens = trim_outcome.estimated_input_tokens,
                usable_input_budget = trim_outcome.usable_input_budget,
                "trimmed older conversation turns to fit context budget"
            );
            // Keep the trimmed prefix in this turn's working buffer so
            // subsequent tool steps preserve a stable prompt-cache prefix.
            request.messages.clone_from(&step_request.messages);
        }
        Ok((step_request, trim_outcome))
    }

    async fn execute_inner(
        &self,
        context: Arc<AgentContext>,
        scope: TurnScope,
        input: AgentInput,
    ) -> Result<TurnOutcome, AgentError> {
        let events = input.events;
        let context_budget = input.context_budget;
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
            let (step_request, trim_outcome) =
                self.prepare_step_request(&mut request, context_budget.as_ref(), step)?;

            let response =
                Self::collect_step_response(&context, &scope, events.as_ref(), step, step_request)
                    .await?;

            if let Some(step_usage) = response.usage {
                self.calibrator.record(
                    &request.model,
                    trim_outcome.raw_estimated_input_tokens,
                    step_usage.prompt_tokens,
                );
                usage.accumulate(step_usage);
                Self::emit_event(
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
            Self::emit_event(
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
            Self::execute_tool_calls(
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

    async fn collect_step_response(
        context: &AgentContext,
        scope: &TurnScope,
        events: Option<&AgentEventSender>,
        step: usize,
        step_request: ModelRequest,
    ) -> Result<crate::model::ModelResponse, AgentError> {
        let mut stream = tokio::select! {
            biased;
            error = scope.cancelled_or_expired() => return Err(error),
            result = context.model.stream(step_request) => result?,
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
                    Self::emit_event(events, AgentEvent::TextDelta { step, delta }).await?;
                }
                ModelStreamEvent::ReasoningDelta(delta) => {
                    Self::emit_event(events, AgentEvent::ReasoningDelta { step, delta }).await?;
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
        response.ok_or_else(|| {
            AgentError::InvalidStream("stream ended without an End event".to_owned())
        })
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
            Self::emit_event(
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
            Self::emit_event(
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
            Self::emit_event(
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
