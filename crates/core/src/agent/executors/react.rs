//! `ReAct` execution strategy.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::future::BoxFuture;

use crate::agent::todo::{InternalPrompt, TodoExecutionPolicy, TodoRuntimeState, classify_exit};
use crate::agent::{
    AgentContext, AgentError, AgentEvent, AgentEventSender, AgentExecutor, AgentInput,
    ContextBudget, TokenCalibrator, TrimOutcome, TurnOutcome, TurnScope, TurnSummary,
    prepare_model_request,
};
use crate::model::{FinishReason, Message, ModelError, ModelRequest, ModelStreamEvent, TokenUsage};
use crate::tools::{
    SUBAGENT_TOOL_NAME, TODO_WRITE_TOOL_NAME, TodoSink, ToolContext, ToolOutput, ToolStatus,
};

/// Default maximum number of model calls in a `ReAct` turn.
pub const DEFAULT_MAX_STEPS: usize = 32;
/// Maximum number of attempts to open a model stream on transient errors.
const MAX_STREAM_ATTEMPTS: usize = 3;
/// Base backoff between stream-open retries.
const STREAM_RETRY_BASE_DELAY: Duration = Duration::from_millis(200);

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

    fn completed_outcome(
        final_text: String,
        steps_executed: usize,
        usage: TokenUsage,
    ) -> TurnOutcome {
        TurnOutcome::Completed(TurnSummary {
            final_text,
            steps_executed,
            usage,
        })
    }

    fn max_steps_outcome(
        final_text: String,
        steps_executed: usize,
        usage: TokenUsage,
    ) -> TurnOutcome {
        TurnOutcome::MaxStepsReached {
            partial: TurnSummary {
                final_text,
                steps_executed,
                usage,
            },
        }
    }

    fn check_finish_reason(reason: Option<FinishReason>) -> Result<(), AgentError> {
        if let Some(reason) = reason
            && matches!(
                reason,
                FinishReason::MaxTokens | FinishReason::ContentFilter
            )
        {
            return Err(AgentError::IncompleteResponse(reason.to_string()));
        }
        Ok(())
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
            options: Self::turn_model_options(&context.model_options, input.reasoning_effort),
        };
        let mut usage = TokenUsage::default();
        let mut final_text = String::new();
        let mut todo_tracker = TodoTracker::init(input.tool_context.todo_sink.clone()).await;

        for step in 1..=max_steps {
            let (mut step_request, trim_outcome) =
                self.prepare_step_request(&mut request, input.context_budget.as_ref(), step)?;
            if let Some(tracker) = &mut todo_tracker {
                tracker.apply_stale_reminder(&mut step_request);
            }

            let response = Self::collect_step_response(
                &context,
                &scope,
                input.events.as_ref(),
                step,
                step_request,
            )
            .await?;

            if let Some(step_usage) = response.usage {
                let raw_est = trim_outcome.raw_estimated_input_tokens;
                self.record_step_usage(
                    &request.model,
                    raw_est,
                    step,
                    step_usage,
                    &mut usage,
                    input.events.as_ref(),
                )
                .await?;
            }
            let mut message = response.message;
            message.usage = response.usage;
            let round_text = message.text();
            if !round_text.is_empty() {
                final_text.clone_from(&round_text);
            }

            let tool_calls = message.tool_calls();
            let produced = AgentEvent::MessageProduced {
                message: message.clone(),
            };
            Self::emit_event(input.events.as_ref(), produced).await?;
            Self::check_finish_reason(response.finish_reason)?;
            if tool_calls.is_empty() {
                if Self::should_auto_continue(
                    step,
                    max_steps,
                    &mut todo_tracker,
                    &round_text,
                    &scope,
                    &message,
                    &mut request.messages,
                )
                .await
                {
                    continue;
                }
                return Ok(Self::completed_outcome(final_text, step, usage));
            }
            if step == max_steps {
                // Stop before running tools so no unrequested side effects happen.
                return Ok(Self::max_steps_outcome(final_text, step, usage));
            }

            request.messages.push(message);
            let batch = Self::execute_tool_calls(
                &context,
                &input.tool_context,
                input.tool_auth.as_ref(),
                &scope,
                input.events.as_ref(),
                step,
                &tool_calls,
                &mut request.messages,
            )
            .await?;
            if let Some(tracker) = &mut todo_tracker {
                tracker.after_tools(&batch).await;
            }
        }

        Ok(Self::max_steps_outcome(final_text, max_steps, usage))
    }

    async fn should_auto_continue(
        step: usize,
        max_steps: usize,
        todo_tracker: &mut Option<TodoTracker>,
        round_text: &str,
        scope: &TurnScope,
        message: &Message,
        request_messages: &mut Vec<Message>,
    ) -> bool {
        if step >= max_steps {
            return false;
        }
        let Some(tracker) = todo_tracker else {
            return false;
        };
        let Some(prompt) = tracker
            .maybe_continue(round_text, scope.cancel.is_cancelled())
            .await
        else {
            return false;
        };
        // Inject internal continuation strictly into the working buffer so it
        // never becomes a durable user bubble.
        request_messages.push(message.clone());
        request_messages.push(Message::user(prompt.as_str()));
        true
    }

    async fn record_step_usage(
        &self,
        model: &crate::ModelRef,
        raw_estimated_input_tokens: u64,
        step: usize,
        step_usage: TokenUsage,
        total_usage: &mut TokenUsage,
        events: Option<&AgentEventSender>,
    ) -> Result<(), AgentError> {
        self.calibrator
            .record(model, raw_estimated_input_tokens, step_usage.prompt_tokens);
        total_usage.accumulate(step_usage);
        Self::emit_event(
            events,
            AgentEvent::ModelUsageRecorded {
                step,
                model: model.clone(),
                usage: step_usage,
            },
        )
        .await
    }

    async fn collect_step_response(
        context: &AgentContext,
        scope: &TurnScope,
        events: Option<&AgentEventSender>,
        step: usize,
        step_request: ModelRequest,
    ) -> Result<crate::model::ModelResponse, AgentError> {
        let mut stream = {
            let mut attempt = 1;
            loop {
                let result = tokio::select! {
                    biased;
                    error = scope.cancelled_or_expired() => return Err(error),
                    result = context.model.stream(step_request.clone()) => result,
                };
                match result {
                    Ok(stream) => break stream,
                    Err(error) if Self::is_retryable(&error) && attempt < MAX_STREAM_ATTEMPTS => {
                        let delay = STREAM_RETRY_BASE_DELAY * u32::try_from(attempt).unwrap_or(1);
                        tracing::warn!(
                            step,
                            attempt,
                            error = %error,
                            "transient model stream error; retrying after backoff"
                        );
                        tokio::select! {
                            biased;
                            error = scope.cancelled_or_expired() => return Err(error),
                            () = tokio::time::sleep(delay) => {}
                        }
                        attempt += 1;
                    }
                    Err(error) => return Err(AgentError::Model(error)),
                }
            }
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
                ModelStreamEvent::ToolCallDelta(call) => {
                    Self::emit_event(events, AgentEvent::ToolCallDelta { step, call }).await?;
                }
                ModelStreamEvent::End(model_response) => {
                    response = Some(model_response);
                }
                ModelStreamEvent::Start
                | ModelStreamEvent::ProviderStateDelta(_)
                | ModelStreamEvent::Heartbeat => {}
            }
        }
        response.ok_or_else(|| {
            AgentError::InvalidStream("stream ended without an End event".to_owned())
        })
    }

    fn turn_model_options(
        base: &crate::ModelOptions,
        reasoning_effort: Option<crate::ReasoningEffort>,
    ) -> crate::ModelOptions {
        let mut options = base.clone();
        if let Some(effort) = reasoning_effort {
            options.reasoning_effort = Some(effort);
        }
        options
    }

    fn is_retryable(error: &ModelError) -> bool {
        matches!(
            error,
            ModelError::RateLimited
                | ModelError::Timeout
                | ModelError::Transport
                | ModelError::Upstream
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper threads execution context, optional auth, scope, events, and message buffer"
    )]
    async fn execute_tool_calls(
        context: &AgentContext,
        tool_context: &ToolContext,
        tool_auth: Option<&crate::agent::input::ToolExecutionAuth>,
        scope: &TurnScope,
        events: Option<&AgentEventSender>,
        step: usize,
        tool_calls: &[crate::model::ToolCall],
        messages: &mut Vec<Message>,
    ) -> Result<ToolBatchOutcome, AgentError> {
        let mut batch = ToolBatchOutcome::default();
        let run_parallel_subagents = tool_calls.len() > 1
            && tool_calls
                .iter()
                .all(|call| call.name == SUBAGENT_TOOL_NAME);

        if run_parallel_subagents {
            for call in tool_calls {
                Self::emit_event(
                    events,
                    AgentEvent::ToolCallStarted {
                        step,
                        call: call.clone(),
                    },
                )
                .await?;
            }
            let results =
                futures::future::join_all(tool_calls.iter().map(|call| {
                    Self::run_single_tool(context, tool_context, tool_auth, scope, call)
                }))
                .await;
            for (call, result) in tool_calls.iter().zip(results) {
                let (output, denied_by_user) = result?;
                Self::finalize_tool_call(
                    call,
                    output,
                    denied_by_user,
                    step,
                    events,
                    messages,
                    &mut batch,
                )
                .await?;
            }
            return Ok(batch);
        }

        for call in tool_calls {
            Self::emit_event(
                events,
                AgentEvent::ToolCallStarted {
                    step,
                    call: call.clone(),
                },
            )
            .await?;
            let (output, denied_by_user) =
                Self::run_single_tool(context, tool_context, tool_auth, scope, call).await?;
            Self::finalize_tool_call(
                call,
                output,
                denied_by_user,
                step,
                events,
                messages,
                &mut batch,
            )
            .await?;
        }
        Ok(batch)
    }

    async fn finalize_tool_call(
        call: &crate::model::ToolCall,
        output: ToolOutput,
        denied_by_user: bool,
        step: usize,
        events: Option<&AgentEventSender>,
        messages: &mut Vec<Message>,
        batch: &mut ToolBatchOutcome,
    ) -> Result<(), AgentError> {
        let is_error = output.status == ToolStatus::Error;
        batch.had_user_denial |= denied_by_user;
        if call.name == TODO_WRITE_TOOL_NAME {
            batch.called_todo_write = true;
        } else {
            batch.non_todo_calls += 1;
        }
        let signature = format!("{}:{}", call.name, call.arguments);
        batch.outcomes.push((signature, is_error));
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
        let tool_message = if output.images.is_empty() {
            Message::tool_result(call, output.content, is_error)
        } else {
            Message::tool_result_with_images(call, output.content, is_error, output.images)
        };
        Self::emit_event(
            events,
            AgentEvent::MessageProduced {
                message: tool_message.clone(),
            },
        )
        .await?;
        messages.push(tool_message);
        Ok(())
    }

    async fn run_single_tool(
        context: &AgentContext,
        tool_context: &ToolContext,
        tool_auth: Option<&crate::agent::input::ToolExecutionAuth>,
        scope: &TurnScope,
        call: &crate::model::ToolCall,
    ) -> Result<(ToolOutput, bool), AgentError> {
        let Some(tool) = context.tools.get(&call.name) else {
            return Ok((
                ToolOutput::error(format!("unknown tool `{}`", call.name)),
                false,
            ));
        };

        let Some(auth) = tool_auth else {
            let output = tokio::select! {
                biased;
                error = scope.cancelled_or_expired() => return Err(error),
                output = tool.call(tool_context, call.arguments.clone()) => output,
            };
            return Ok((output, false));
        };

        let effective_name = effective_permission_tool_name(call);
        let auth_result = auth
            .authorizer
            .authorize(
                crate::tool_policy::ApprovalRequest {
                    session_id: auth.session_id.clone(),
                    turn_id: auth.turn_id.clone(),
                    call_id: call.call_id.clone(),
                    tool_name: effective_name,
                    arguments: call.arguments.clone(),
                },
                scope.cancel.clone(),
            )
            .await;

        let (decision, matched_rule) = match auth_result {
            Ok(crate::tool_policy::AuthorizationOutcome::Allowed {
                decision,
                matched_rule,
            }) => (decision, matched_rule),
            Ok(crate::tool_policy::AuthorizationOutcome::Denied {
                decision,
                matched_rule,
                message,
            }) => {
                let denied_by_user = decision == crate::tool_policy::ToolAuditDecision::UserDenied;
                Self::record_tool_audit(
                    auth,
                    call,
                    decision,
                    matched_rule,
                    crate::tool_policy::ToolAuditOutcome::Denied,
                    0,
                )
                .await;
                return Ok((ToolOutput::error(message), denied_by_user));
            }
            Err(error) => {
                Self::record_tool_audit(
                    auth,
                    call,
                    crate::tool_policy::ToolAuditDecision::Cancelled,
                    None,
                    crate::tool_policy::ToolAuditOutcome::Cancelled,
                    0,
                )
                .await;
                return Err(error);
            }
        };

        let started = std::time::Instant::now();
        let output = tokio::select! {
            biased;
            error = scope.cancelled_or_expired() => {
                let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Self::record_tool_audit(
                    auth,
                    call,
                    decision,
                    matched_rule,
                    crate::tool_policy::ToolAuditOutcome::Cancelled,
                    elapsed,
                )
                .await;
                return Err(error);
            }
            output = tool.call(tool_context, call.arguments.clone()) => output,
        };
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = match output.status {
            ToolStatus::Success => crate::tool_policy::ToolAuditOutcome::Success,
            ToolStatus::Error => crate::tool_policy::ToolAuditOutcome::Error,
        };
        Self::record_tool_audit(auth, call, decision, matched_rule, outcome, elapsed).await;
        Ok((output, false))
    }

    async fn record_tool_audit(
        auth: &crate::agent::input::ToolExecutionAuth,
        call: &crate::model::ToolCall,
        decision: crate::tool_policy::ToolAuditDecision,
        matched_rule: Option<String>,
        outcome: crate::tool_policy::ToolAuditOutcome,
        duration_ms: u64,
    ) {
        let effective_name = effective_permission_tool_name(call);
        auth.authorizer
            .record_audit(crate::tool_policy::NewToolAuditEntry {
                timestamp: jiff::Timestamp::now().to_string(),
                session_id: auth.session_id.as_str().to_owned(),
                turn_id: auth.turn_id.as_str().to_owned(),
                call_id: call.call_id.clone(),
                tool_name: effective_name.clone(),
                tool_source: crate::tool_policy::classify_tool_source(&effective_name),
                arguments_summary: crate::tool_policy::summarize_arguments(&call.arguments),
                decision,
                matched_rule,
                outcome,
                duration_ms,
            })
            .await;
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

/// Resolves the canonical permission and audit tool name for a tool call.
///
/// `mcp_call` is mapped to `mcp__<server_id>__<tool_name>` so approval scopes
/// (`allow_once`, `allow_session`, `allow_global`, wildcards) and audit records
/// are always granular per MCP server and tool.
fn effective_permission_tool_name(call: &crate::model::ToolCall) -> String {
    if call.name == crate::mcp::MCP_CALL_TOOL_NAME
        && let Some(server_id) = call
            .arguments
            .get("server_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && let Some(tool_name) = call
            .arguments
            .get("tool_name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return format!("mcp__{server_id}__{tool_name}");
    }
    call.name.clone()
}

#[derive(Default)]
struct ToolBatchOutcome {
    had_user_denial: bool,
    called_todo_write: bool,
    non_todo_calls: usize,
    outcomes: Vec<(String, bool)>,
}

struct TodoTracker {
    sink: Arc<dyn TodoSink>,
    policy: TodoExecutionPolicy,
    state: TodoRuntimeState,
    pending_stale_reminder: Option<InternalPrompt>,
    had_user_denial: bool,
}

impl TodoTracker {
    async fn init(sink: Option<Arc<dyn TodoSink>>) -> Option<Self> {
        let sink = sink?;
        let policy = TodoExecutionPolicy::new(sink.config().clone());
        let initial_revision = sink.current_todos().await.map_or(0, |todos| todos.revision);
        let state = TodoRuntimeState::new(sink.turn_id(), initial_revision);
        Some(Self {
            sink,
            policy,
            state,
            pending_stale_reminder: None,
            had_user_denial: false,
        })
    }

    fn apply_stale_reminder(&mut self, step_request: &mut ModelRequest) {
        if let Some(prompt) = self.pending_stale_reminder.take() {
            step_request.messages.push(Message::user(prompt.as_str()));
        }
    }

    async fn after_tools(&mut self, batch: &ToolBatchOutcome) {
        self.had_user_denial |= batch.had_user_denial;
        for (signature, is_error) in &batch.outcomes {
            self.state.record_tool_outcome(signature, *is_error);
        }
        let Some(todos) = self.sink.current_todos().await else {
            return;
        };
        if batch.called_todo_write && todos.revision > self.state.last_meaningful_revision {
            self.state.record_meaningful_update(todos.revision);
        }
        for _ in 0..batch.non_todo_calls {
            self.state.record_tool_call();
        }
        if let Some(reminder) = self.policy.stale_reminder(&self.state, &todos) {
            self.pending_stale_reminder = Some(reminder);
            self.state.record_stale_reminder_sent();
        }
    }

    async fn maybe_continue(
        &mut self,
        round_text: &str,
        scope_cancelled: bool,
    ) -> Option<InternalPrompt> {
        let todos = self.sink.current_todos().await?;
        let exit = classify_exit(round_text, scope_cancelled, false, self.had_user_denial);
        if !self.policy.should_continue(exit, &self.state, &todos) {
            return None;
        }
        let prompt = self.policy.continuation_prompt(&todos)?;
        self.state.record_continuation_sent(todos.revision);
        Some(prompt)
    }
}
