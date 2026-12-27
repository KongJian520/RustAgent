//! `ReAct` execution strategy.

use std::num::NonZeroUsize;
use std::sync::Arc;

use futures::StreamExt as _;
use futures::future::BoxFuture;

use crate::agent::{
    AgentContext, AgentError, AgentExecutor, AgentInput, TurnOutcome, TurnScope, TurnSummary,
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
                if let ModelStreamEvent::End(model_response) = event? {
                    response = Some(model_response);
                }
            }
            let response = response.ok_or_else(|| {
                AgentError::InvalidStream("stream ended without an End event".to_owned())
            })?;

            usage.accumulate(response.usage);
            let message = response.message;
            let round_text = message.text();
            if !round_text.is_empty() {
                final_text = round_text;
            }

            let tool_calls = message.tool_calls();
            if tool_calls.is_empty() {
                return Ok(TurnOutcome::Completed(TurnSummary {
                    final_text,
                    steps_executed: step,
                    usage,
                }));
            }

            request.messages.push(message);
            for call in &tool_calls {
                let tool =
                    context
                        .tools
                        .get(&call.name)
                        .ok_or_else(|| AgentError::UnknownTool {
                            name: call.name.clone(),
                        })?;
                let output = tokio::select! {
                    biased;
                    error = scope.cancelled_or_expired() => return Err(error),
                    output = tool.call(call.arguments.clone()) => output,
                };
                let is_error = output.status == ToolStatus::Error;
                request
                    .messages
                    .push(Message::tool_result(call, output.content, is_error));
            }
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
