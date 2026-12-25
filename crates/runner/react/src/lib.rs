//! Default removable `ReAct` (`Session -> Turn -> Step`) [`AgentRunner`] plugin.
//!
//! Resolves capabilities dynamically from the calling agent's [`Scope`] so child scopes can
//! override models, tools, goal trackers, effect guards, control inboxes, or workspaces
//! without modifying global state.

mod events;
mod plugin;

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_kernel::{BoxFuture, InterceptOutcome};
use harness_protocol::{
    AfterModelHook, AfterToolHook, AgentContext, AgentRunner, BeforeModelHook, BeforeToolHook,
    ChatMessage, ChatRequest, ConcurrencyClass, ContextAssembler, ContextSection,
    ContextSectionKind, EventLogStore, FinishReason, GoalContinuationDecision, GoalMonitor,
    GuardedToolExecutor, HarnessEvent, MessageOrigin, MessageRole, ModelDelta, ModelProvider,
    ModelResponse, ProtocolError, SessionInbox, StateStore, StepId, TokenUsage, Tool, ToolCallId,
    ToolCallRequest, ToolCapability, ToolExecContext, ToolInvocation, ToolMutability, ToolOutput,
    ToolProgressSignal, ToolRegistry, ToolResultContext, ToolStatus, TurnInput, TurnOutcome,
    TurnSummary, WorkspaceView, event_kind, now_unix_ms, record_audit,
};

use events::{
    BusOutputSink, EventTracker, accumulate_usage, ensure_session_indexed, update_session_head,
};
use plugin::FallbackWorkspace;
pub use plugin::ReactRunnerPlugin;
use serde::Deserialize;
use tokio_stream::StreamExt;

/// Canonical plugin identifier for the default `ReAct` runner.
pub const PLUGIN_ID: &str = "runner.react";

const fn default_max_steps_per_turn() -> u32 {
    32
}

/// Configuration table deserialized for `runner.react`.
#[derive(Debug, Clone, Deserialize)]
pub struct ReactRunnerConfig {
    /// Optional named capability slot (`None` or `"default"` registers the default runner).
    #[serde(default)]
    pub slot: Option<String>,
    /// Maximum model/tool loop iterations permitted in a single turn.
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
    /// Optional additional system instructions injected as a `StaticSystem` context section.
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Optional weighted token budget for one turn using actual provider usage:
    /// `uncached_prompt + cached_prompt/10 + 4*completion`. On reaching it the runner makes
    /// one forced terminal `submit_final_report` tool call instead of new exploration.
    #[serde(default)]
    pub token_budget: Option<u64>,
}

impl Default for ReactRunnerConfig {
    fn default() -> Self {
        Self {
            slot: None,
            max_steps_per_turn: default_max_steps_per_turn(),
            system_prompt: None,
            token_budget: None,
        }
    }
}

/// Default `ReAct` implementation of [`AgentRunner`].
#[derive(Debug, Clone)]
pub struct ReactRunner {
    config: ReactRunnerConfig,
}

impl ReactRunner {
    /// Creates a new `ReAct` runner with the supplied configuration.
    #[must_use]
    pub const fn new(config: ReactRunnerConfig) -> Self {
        Self { config }
    }
}

async fn apply_capability_snapshot(
    agent: &AgentContext,
    store: Option<&dyn StateStore>,
) -> Result<(), ProtocolError> {
    let Some(store) = store else {
        return Ok(());
    };
    let current = agent.scope.resolve::<ToolCapability>();
    if let Some(persisted) = ToolCapability::load_snapshot(store, agent.session_id).await? {
        let effective = current.as_ref().map_or(persisted.clone(), |current| {
            ToolCapability::from_filter(current.filter().intersect(persisted.filter()))
        });
        if effective != persisted {
            effective.save_snapshot(store, agent.session_id).await?;
        }
        if let Some(registry) = agent.scope.resolve::<dyn ToolRegistry>() {
            agent
                .scope
                .provide_local::<dyn ToolRegistry>(registry.filtered(effective.filter().clone()))
                .map_err(ProtocolError::from)?;
        }
        agent
            .scope
            .provide_local::<ToolCapability>(Arc::new(effective))
            .map_err(ProtocolError::from)?;
        return Ok(());
    }
    let current = current.unwrap_or_else(|| Arc::new(ToolCapability::unrestricted()));
    current.save_snapshot(store, agent.session_id).await
}

impl AgentRunner for ReactRunner {
    fn runner_kind(&self) -> &'static str {
        "react"
    }

    fn run_turn<'a>(
        &'a self,
        agent: &'a AgentContext,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<TurnOutcome, ProtocolError>> {
        Box::pin(async move {
            let model = agent.scope.require::<dyn ModelProvider>()?;
            let event_log = agent.scope.resolve::<dyn EventLogStore>();
            let state_store = agent.scope.resolve::<dyn StateStore>();
            apply_capability_snapshot(agent, state_store.as_deref()).await?;
            let mut tracker = EventTracker::load(agent, event_log).await?;
            let mut history = tracker.take_initial_history();

            ensure_session_indexed(state_store.as_deref(), agent.session_id, &input.prompt).await?;

            tracker
                .record_durable(HarnessEvent::TurnStarted {
                    turn_id: input.turn_id,
                    prompt: input.prompt.clone(),
                })
                .await?;

            let user_msg = ChatMessage::user_with_images(input.prompt.clone(), input.images);
            tracker
                .record_durable(HarnessEvent::MessageRecorded {
                    turn_id: input.turn_id,
                    step_id: None,
                    message: user_msg.clone(),
                })
                .await?;
            history.push(user_msg);

            let outcome = self
                .execute_steps(
                    agent,
                    model.as_ref(),
                    input.turn_id,
                    &mut history,
                    &mut tracker,
                )
                .await?;

            let summary = match &outcome {
                TurnOutcome::Completed(s)
                | TurnOutcome::Cancelled { partial: s }
                | TurnOutcome::MaxStepsReached { partial: s } => s.clone(),
                _ => TurnSummary {
                    final_text: String::new(),
                    steps_executed: 0,
                    usage: TokenUsage::default(),
                },
            };

            tracker
                .record_durable(HarnessEvent::TurnFinished {
                    turn_id: input.turn_id,
                    summary,
                })
                .await?;

            update_session_head(
                state_store.as_deref(),
                agent.session_id,
                tracker.last_event_id(),
            )
            .await?;

            Ok(outcome)
        })
    }
}

struct StepResources {
    context_assembler: Option<Arc<dyn ContextAssembler>>,
    tool_registry: Option<Arc<dyn ToolRegistry>>,
    goal_tracker: Option<Arc<dyn GoalMonitor>>,
    inbox: Option<Arc<SessionInbox>>,
    workspace: Arc<dyn WorkspaceView>,
}

impl StepResources {
    fn from_scope(scope: &harness_kernel::Scope) -> Self {
        Self {
            context_assembler: scope.resolve::<dyn ContextAssembler>(),
            tool_registry: scope.resolve::<dyn ToolRegistry>(),
            goal_tracker: scope.resolve::<dyn GoalMonitor>(),
            inbox: scope.resolve::<SessionInbox>(),
            workspace: scope
                .resolve::<dyn WorkspaceView>()
                .unwrap_or_else(|| Arc::new(FallbackWorkspace::current_dir())),
        }
    }
}

async fn run_tool_step(
    agent: &AgentContext,
    res: &StepResources,
    ids: (harness_protocol::TurnId, StepId),
    calls: &[ToolCallRequest],
    history: &mut Vec<ChatMessage>,
    tracker: &mut EventTracker,
) -> Result<(), ProtocolError> {
    let (turn_id, step_id) = ids;
    let (tool_messages, progress_signals) = execute_tool_calls(
        agent,
        calls,
        res.tool_registry.as_deref(),
        Arc::clone(&res.workspace),
        tracker,
    )
    .await?;
    if let Some(ref gt) = res.goal_tracker {
        gt.record_tool_step(&progress_signals, agent.session_id, Some(turn_id));
    }
    for tool_msg in tool_messages {
        record_and_push_message(tracker, history, turn_id, step_id, tool_msg).await?;
    }
    Ok(())
}

async fn record_and_push_message(
    tracker: &mut EventTracker,
    history: &mut Vec<ChatMessage>,
    turn_id: harness_protocol::TurnId,
    step_id: StepId,
    message: ChatMessage,
) -> Result<(), ProtocolError> {
    tracker
        .record_durable(HarnessEvent::MessageRecorded {
            turn_id,
            step_id: Some(step_id),
            message: message.clone(),
        })
        .await?;
    history.push(message);
    Ok(())
}

impl ReactRunner {
    async fn run_model_step_with_recovery(
        &self,
        agent: &AgentContext,
        model: &dyn ModelProvider,
        res: &StepResources,
        step: (harness_protocol::TurnId, StepId, Option<TokenUsage>, bool),
        history: &mut Vec<ChatMessage>,
        tracker: &mut EventTracker,
    ) -> Result<ModelResponse, ProtocolError> {
        let (turn_id, step_id, last_usage, wrap_up) = step;
        let tools = step_tools(wrap_up, res.tool_registry.as_ref());
        let sections = self.build_sections(agent, res.goal_tracker.as_deref());
        let request = assemble_step_request(
            agent,
            res.context_assembler.as_deref(),
            sections.clone(),
            history,
            tools.clone(),
            last_usage,
            wrap_up,
        )
        .await?;
        match run_model_step_with_fallback(
            agent, model, request, wrap_up, turn_id, step_id, tracker,
        )
        .await
        {
            Ok(resp) => Ok(resp),
            Err(err) if err.is_context_limit() || err.is_payload_too_large() => {
                let retry_req = recover_from_context_error(
                    agent,
                    res.context_assembler.as_deref(),
                    sections,
                    history,
                    tools,
                    wrap_up,
                )
                .await?;
                run_model_step_with_fallback(
                    agent, model, retry_req, wrap_up, turn_id, step_id, tracker,
                )
                .await
            }
            Err(err) => Err(err),
        }
    }

    async fn execute_steps(
        &self,
        agent: &AgentContext,
        model: &dyn ModelProvider,
        turn_id: harness_protocol::TurnId,
        history: &mut Vec<ChatMessage>,
        tracker: &mut EventTracker,
    ) -> Result<TurnOutcome, ProtocolError> {
        let res = StepResources::from_scope(&agent.scope);
        let cancel = agent.scope.cancel_token();
        let mut total_usage = TokenUsage::default();
        let mut last_usage: Option<TokenUsage> = None;
        let mut steps_executed = 0_u32;
        let mut final_text = String::new();
        let mut cancelled = false;
        let mut completed_naturally = false;

        for _ in 0..self.config.max_steps_per_turn.max(1) {
            if cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            let step_id = StepId::new();
            steps_executed = steps_executed.saturating_add(1);
            if let Some(ref session_inbox) = res.inbox {
                drain_control_inbox(agent, session_inbox, turn_id, step_id, history, tracker)
                    .await?;
            }
            let wrap_up = should_wrap_up(self.config.token_budget, &total_usage);
            let response = self
                .run_model_step_with_recovery(
                    agent,
                    model,
                    &res,
                    (turn_id, step_id, last_usage, wrap_up),
                    history,
                    tracker,
                )
                .await?;
            accumulate_usage(&mut total_usage, response.usage);
            if response.usage.prompt_tokens > 0 {
                last_usage = Some(response.usage);
            }
            if !response.message.content.is_empty() {
                final_text.clone_from(&response.message.content);
            }
            record_and_push_message(tracker, history, turn_id, step_id, response.message.clone())
                .await?;
            if response.finish_reason == FinishReason::Cancelled || cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            if wrap_up {
                if let Some(report) =
                    record_wrap_up_ack(tracker, history, turn_id, step_id, &response.message)
                        .await?
                {
                    final_text = report;
                }
                completed_naturally = true;
                break;
            }
            if response.message.tool_calls.is_empty() {
                if let Some(ref gt) = res.goal_tracker
                    && let GoalContinuationDecision::Continue { reminder } = gt
                        .evaluate_completion(agent.session_id, turn_id, &final_text)
                        .await?
                {
                    let cont = ChatMessage::continuation(reminder);
                    record_and_push_message(tracker, history, turn_id, step_id, cont).await?;
                    continue;
                }
                completed_naturally = true;
                break;
            }
            run_tool_step(
                agent,
                &res,
                (turn_id, step_id),
                &response.message.tool_calls,
                history,
                tracker,
            )
            .await?;
        }

        let summary = TurnSummary {
            final_text,
            steps_executed,
            usage: total_usage,
        };
        if cancelled {
            Ok(TurnOutcome::Cancelled { partial: summary })
        } else if completed_naturally {
            Ok(TurnOutcome::Completed(summary))
        } else {
            Ok(TurnOutcome::MaxStepsReached { partial: summary })
        }
    }

    fn build_sections(
        &self,
        agent: &AgentContext,
        goal_tracker: Option<&dyn GoalMonitor>,
    ) -> Vec<ContextSection> {
        let mut sections = Vec::new();
        if let Some(prompt) = &self.config.system_prompt
            && !prompt.trim().is_empty()
        {
            sections.push(ContextSection {
                kind: ContextSectionKind::StaticSystem,
                label: "runner.system".into(),
                content: prompt.clone(),
            });
        }
        if !agent.role.trim().is_empty() && agent.role != "assistant" {
            sections.push(ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: "agent.role".into(),
                content: format!("Active agent role: {}", agent.role),
            });
        }
        if let Some(gt) = goal_tracker {
            sections.push(ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: "goal.progress".into(),
                content: gt.render_dynamic_state(),
            });
        }
        sections
    }
}

async fn drain_control_inbox(
    agent: &AgentContext,
    inbox: &SessionInbox,
    turn_id: harness_protocol::TurnId,
    step_id: StepId,
    history: &mut Vec<ChatMessage>,
    tracker: &mut EventTracker,
) -> Result<(), ProtocolError> {
    let drained = inbox.drain_ready(now_unix_ms(), 8);
    for ctrl in drained {
        record_audit(
            event_kind::CONTROL_INJECTED,
            Some(agent.session_id),
            Some(agent.agent_id),
            Some(agent.scope.id()),
            serde_json::json!({
                "control_id": ctrl.id,
                "source": ctrl.source,
                "priority": ctrl.priority,
            }),
        );
        let msg = ChatMessage::control(ctrl.content);
        tracker
            .record_durable(HarnessEvent::MessageRecorded {
                turn_id,
                step_id: Some(step_id),
                message: msg.clone(),
            })
            .await?;
        history.push(msg);
    }
    Ok(())
}

async fn assemble_step_request(
    agent: &AgentContext,
    assembler: Option<&dyn ContextAssembler>,
    sections: Vec<ContextSection>,
    history: &mut Vec<ChatMessage>,
    tools: Vec<harness_protocol::ToolSpec>,
    last_usage: Option<TokenUsage>,
    wrap_up: bool,
) -> Result<ChatRequest, ProtocolError> {
    let mut request = if let Some(asm) = assembler {
        let (req, _budget) = asm
            .assemble_with_usage(
                agent.session_id,
                sections,
                history.clone(),
                tools,
                last_usage,
            )
            .await?;
        *history = req.messages.iter().skip(1).cloned().collect();
        req
    } else {
        build_fallback_request(sections, history.clone(), tools)
    };
    request.tool_choice = wrap_up.then(forced_terminal_tool_choice);
    Ok(request)
}

fn fallback_emergency_truncate(history: &mut [ChatMessage], max_tool_bytes: usize) -> usize {
    let cap = max_tool_bytes.max(256);
    let mut truncated = 0usize;
    for msg in history.iter_mut() {
        if msg.role == MessageRole::Tool && msg.content.len() > cap {
            let mut end = cap;
            while end > 0 && !msg.content.is_char_boundary(end) {
                end -= 1;
            }
            msg.content.truncate(end);
            msg.content
                .push_str("\n...[truncated during emergency compaction]");
            truncated += 1;
        }
    }
    truncated
}

async fn recover_from_context_error(
    agent: &AgentContext,
    assembler: Option<&dyn ContextAssembler>,
    sections: Vec<ContextSection>,
    history: &mut Vec<ChatMessage>,
    tools: Vec<harness_protocol::ToolSpec>,
    wrap_up: bool,
) -> Result<ChatRequest, ProtocolError> {
    let folded = if let Some(assembler) = assembler {
        assembler.emergency_compact(history, 2, 1_024)
    } else {
        fallback_emergency_truncate(history, 1_024)
    };
    record_audit(
        event_kind::CONTEXT_RECOVERED,
        Some(agent.session_id),
        Some(agent.agent_id),
        Some(agent.scope.id()),
        serde_json::json!({
            "folded_messages": folded,
            "remaining_messages": history.len(),
        }),
    );
    assemble_step_request(agent, assembler, sections, history, tools, None, wrap_up).await
}

async fn record_wrap_up_ack(
    tracker: &mut EventTracker,
    history: &mut Vec<ChatMessage>,
    turn_id: harness_protocol::TurnId,
    step_id: StepId,
    message: &ChatMessage,
) -> Result<Option<String>, ProtocolError> {
    let Some(call) = message
        .tool_calls
        .iter()
        .find(|call| call.name == "submit_final_report")
    else {
        return Ok(None);
    };
    let ack = ChatMessage::tool_result(call.id.clone(), r#"{"accepted":true}"#);
    tracker
        .record_durable(HarnessEvent::MessageRecorded {
            turn_id,
            step_id: Some(step_id),
            message: ack.clone(),
        })
        .await?;
    history.push(ack);
    Ok(Some(
        serde_json::to_string(&call.arguments).unwrap_or_default(),
    ))
}

fn step_tools(
    wrap_up: bool,
    tool_registry: Option<&Arc<dyn ToolRegistry>>,
) -> Vec<harness_protocol::ToolSpec> {
    if wrap_up {
        vec![terminal_report_tool_spec()]
    } else {
        tool_registry.map_or_else(Vec::new, |reg| reg.specs())
    }
}

fn is_retryable_stream_error(err: &ProtocolError) -> bool {
    let ProtocolError::Model {
        message,
        retryable: true,
    } = err
    else {
        return false;
    };
    message.contains("error reading model stream")
        || message.contains("non-utf8 SSE line")
        || message.contains("malformed model SSE JSON")
        || message.contains("stream ended without a finish reason")
}

fn is_tool_choice_rejection(err: &ProtocolError) -> bool {
    let ProtocolError::Model { message, .. } = err else {
        return false;
    };
    let lower = message.to_ascii_lowercase();
    lower.contains("tool_choice") || lower.contains("tool choice")
}

fn should_wrap_up(token_budget: Option<u64>, usage: &TokenUsage) -> bool {
    token_budget.is_some_and(|budget| effective_tokens(usage) >= budget)
}

fn effective_tokens(usage: &TokenUsage) -> u64 {
    let cached = usage.cached_prompt_tokens.min(usage.prompt_tokens);
    let uncached = usage.prompt_tokens.saturating_sub(cached);
    uncached
        .saturating_add(cached / 10)
        .saturating_add(usage.completion_tokens.saturating_mul(4))
}

fn forced_terminal_tool_choice() -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": { "name": "submit_final_report" }
    })
}

fn terminal_report_tool_spec() -> harness_protocol::ToolSpec {
    harness_protocol::ToolSpec {
        name: "submit_final_report".into(),
        description: "Token budget reached. Submit the final structured report for this task \
            using the same JSON object contract required by the original task (fact / \
            complete / intents / abandon / noop). No further exploration is allowed."
            .into(),
        input_schema: serde_json::json!({"type": "object"}),
        mutability: harness_protocol::ToolMutability::ReadOnly,
        concurrency: harness_protocol::ConcurrencyClass::Serial,
    }
}

async fn run_model_step_with_fallback(
    agent: &AgentContext,
    model: &dyn ModelProvider,
    mut request: ChatRequest,
    _wrap_up: bool,
    turn_id: harness_protocol::TurnId,
    step_id: StepId,
    tracker: &EventTracker,
) -> Result<ModelResponse, ProtocolError> {
    let cancel = agent.scope.cancel_token();
    let max_stream_attempts = 3_u32;
    let mut stream_attempts = 0_u32;
    loop {
        match run_model_step(agent, model, request.clone(), turn_id, step_id, tracker).await {
            Ok(response) => return Ok(response),
            Err(err) if is_tool_choice_rejection(&err) && request.tool_choice.is_some() => {
                tracing::warn!(
                    error = %err,
                    "forced tool_choice rejected; retrying wrap-up without tool_choice"
                );
                request.tool_choice = None;
            }
            Err(err)
                if is_retryable_stream_error(&err) && stream_attempts + 1 < max_stream_attempts =>
            {
                let delay_ms = 250_u64 << stream_attempts;
                stream_attempts += 1;
                tracing::warn!(
                    attempt = stream_attempts,
                    delay_ms,
                    error = %err,
                    "model stream failed; retrying whole step"
                );
                tokio::select! {
                    () = cancel.cancelled() => return Err(ProtocolError::Cancelled),
                    () = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {}
                }
            }
            Err(err) => return Err(err),
        }
    }
}

async fn run_model_step(
    agent: &AgentContext,
    model: &dyn ModelProvider,
    request: ChatRequest,
    turn_id: harness_protocol::TurnId,
    step_id: StepId,
    tracker: &EventTracker,
) -> Result<ModelResponse, ProtocolError> {
    let intercepted = agent
        .scope
        .interceptors()
        .run::<BeforeModelHook>(request)
        .await?;

    let raw_response = match intercepted {
        InterceptOutcome::ShortCircuit(short_circuited) => short_circuited,
        InterceptOutcome::Continue(req) => {
            stream_from_provider(agent, model, req, turn_id, step_id, tracker).await?
        }
    };

    match agent
        .scope
        .interceptors()
        .run::<AfterModelHook>(raw_response)
        .await?
    {
        InterceptOutcome::Continue(final_resp) => Ok(final_resp),
        InterceptOutcome::ShortCircuit(()) => Err(ProtocolError::Context {
            message: "AfterModelHook unexpectedly short-circuited".into(),
        }),
    }
}

fn audit_model_event(agent: &AgentContext, kind: &str, data: serde_json::Value) {
    harness_protocol::audit::record_audit(
        kind,
        Some(agent.session_id),
        Some(agent.agent_id),
        Some(agent.scope.id()),
        data,
    );
}

fn audit_tool_blocked(agent: &AgentContext, invocation: &ToolInvocation, output: &ToolOutput) {
    harness_protocol::audit::record_audit(
        "tool.blocked",
        Some(agent.session_id),
        Some(agent.agent_id),
        Some(agent.scope.id()),
        serde_json::json!({
            "call_id": format!("{:?}", invocation.call_id),
            "tool": invocation.tool,
            "arguments": invocation.arguments,
            "reason": output.content,
            "status": format!("{:?}", output.status),
        }),
    );
}

fn message_prefix_hash(messages: &[ChatMessage]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(messages)
        .unwrap_or_default()
        .hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn assemble_tool_calls(
    mut partial_calls: BTreeMap<ToolCallId, (String, String)>,
    call_order: Vec<ToolCallId>,
) -> Vec<ToolCallRequest> {
    let mut tool_calls = Vec::with_capacity(call_order.len());
    for call_id in call_order {
        if let Some((name, raw_args)) = partial_calls.remove(&call_id) {
            let arguments = if raw_args.trim().is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&raw_args)
                    .unwrap_or_else(|_| serde_json::json!({ "_raw": raw_args }))
            };
            tool_calls.push(ToolCallRequest {
                id: call_id,
                name,
                arguments,
            });
        }
    }
    tool_calls
}

fn invalid_tool_arguments_message(arguments: &serde_json::Value) -> Option<String> {
    let object = arguments.as_object()?;
    if object.len() != 1 {
        return None;
    }
    let raw = object.get("_raw")?.as_str()?;
    let preview: String = raw.chars().take(240).collect();
    let suffix = if raw.chars().count() > 240 { "…" } else { "" };
    Some(format!(
        "model emitted invalid JSON for tool arguments (raw fragment: `{preview}{suffix}`); \
         re-emit the tool call with one valid JSON object"
    ))
}

async fn stream_from_provider(
    agent: &AgentContext,
    model: &dyn ModelProvider,
    request: ChatRequest,
    turn_id: harness_protocol::TurnId,
    step_id: StepId,
    tracker: &EventTracker,
) -> Result<ModelResponse, ProtocolError> {
    let cancel = agent.scope.cancel_token();
    let started_at = std::time::Instant::now();
    let prefix_hash = message_prefix_hash(&request.messages);
    let model_summary = serde_json::json!({
        "provider": model.id(),
        "model": request.model.clone(),
        "messages": request.messages.len(),
        "tool_specs": request.tools.len(),
        "prefix_hash": prefix_hash,
    });
    audit_model_event(agent, "model.call.started", model_summary);
    let mut stream = match model.stream_chat(request, cancel).await {
        Ok(stream) => stream,
        Err(err) => {
            audit_model_event(
                agent,
                "model.call.failed",
                serde_json::json!({"provider": model.id(), "error": err.to_string()}),
            );
            return Err(err);
        }
    };

    let mut content = String::new();
    let mut reasoning = String::new();
    let mut usage = TokenUsage::default();
    let mut finish_reason = FinishReason::Stop;
    let mut partial_calls: BTreeMap<ToolCallId, (String, String)> = BTreeMap::new();
    let mut call_order: Vec<ToolCallId> = Vec::new();
    let mut ttft_ms = None;

    while let Some(item) = stream.next().await {
        let delta = item?;
        if ttft_ms.is_none() {
            ttft_ms = Some(started_at.elapsed().as_millis());
        }
        tracker.emit_ephemeral(HarnessEvent::ModelDelta {
            turn_id,
            step_id,
            delta: delta.clone(),
        });

        match delta {
            ModelDelta::ReasoningText { text } => reasoning.push_str(&text),
            ModelDelta::ContentText { text } => content.push_str(&text),
            ModelDelta::ToolCallStart { id, name } => {
                partial_calls.entry(id.clone()).or_insert_with(|| {
                    call_order.push(id);
                    (name, String::new())
                });
            }
            ModelDelta::ToolCallArgsDelta { id, delta: args } => {
                let entry = partial_calls.entry(id.clone()).or_insert_with(|| {
                    call_order.push(id);
                    (String::new(), String::new())
                });
                entry.1.push_str(&args);
            }
            ModelDelta::Usage(step_usage) => usage = step_usage,
            ModelDelta::Finish { reason } => finish_reason = reason,
            _ => {}
        }
    }

    let tool_calls = assemble_tool_calls(partial_calls, call_order);

    audit_model_event(
        agent,
        "model.call.finished",
        serde_json::json!({
            "provider": model.id(),
            "finish_reason": format!("{finish_reason:?}"),
            "usage": &usage,
            "content_chars": content.len(),
            "reasoning_chars": reasoning.len(),
            "tool_calls": tool_calls.len(),
            "prefix_hash": prefix_hash,
            "ttft_ms": ttft_ms,
            "total_stream_ms": started_at.elapsed().as_millis(),
            "cached_percent": usage.cached_prompt_tokens.saturating_mul(100) / usage.prompt_tokens.max(1),
        }),
    );
    let message = ChatMessage {
        role: MessageRole::Assistant,
        origin: MessageOrigin::User,
        content,
        images: Vec::new(),
        reasoning: (!reasoning.is_empty()).then_some(reasoning),
        tool_calls,
        tool_call_id: None,
        artifact_path: None,
    };

    Ok(ModelResponse {
        message,
        usage,
        finish_reason,
    })
}

async fn execute_tool_calls(
    agent: &AgentContext,
    calls: &[ToolCallRequest],
    registry: Option<&dyn ToolRegistry>,
    workspace: Arc<dyn WorkspaceView>,
    tracker: &mut EventTracker,
) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
    let all_parallel = calls.len() > 1
        && registry.is_some_and(|reg| {
            calls.iter().all(|call| {
                reg.get(&call.name)
                    .is_some_and(|tool| tool.spec().concurrency == ConcurrencyClass::Parallel)
            })
        });
    if all_parallel && let Some(reg) = registry {
        return execute_parallel_tool_calls(agent, calls, reg, &workspace, tracker).await;
    }
    let mut results = Vec::with_capacity(calls.len());
    let mut progress_signals = Vec::new();

    for call in calls {
        let resolved_tool = registry.and_then(|reg| reg.get(&call.name));
        let mutability = resolved_tool
            .as_ref()
            .map_or(ToolMutability::ReadOnly, |tool| tool.spec().mutability);

        let invocation = ToolInvocation {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
            session_id: agent.session_id,
            agent_id: agent.agent_id,
            mutability,
        };

        let raw_output = match agent
            .scope
            .interceptors()
            .run::<BeforeToolHook>(invocation.clone())
            .await?
        {
            InterceptOutcome::ShortCircuit(output) => {
                audit_tool_blocked(agent, &invocation, &output);
                output
            }
            InterceptOutcome::Continue(inv) => {
                tracker
                    .record_durable(HarnessEvent::ToolCallStarted {
                        call_id: inv.call_id.clone(),
                        tool: inv.tool.clone(),
                        arguments: inv.arguments.clone(),
                    })
                    .await?;

                let output =
                    execute_single_tool(agent, resolved_tool, inv.clone(), &workspace).await;

                tracker
                    .record_durable(HarnessEvent::ToolCallFinished {
                        call_id: inv.call_id,
                        status: output.status,
                        artifact_path: output
                            .artifact_path
                            .as_ref()
                            .map(|p| p.display().to_string()),
                    })
                    .await?;

                output
            }
        };

        let final_output = match agent
            .scope
            .interceptors()
            .run::<AfterToolHook>(ToolResultContext {
                invocation,
                output: raw_output,
            })
            .await?
        {
            InterceptOutcome::Continue(ctx) => ctx.output,
            InterceptOutcome::ShortCircuit(out) => out,
        };

        progress_signals.extend(final_output.progress_updates);
        results.push(ChatMessage::tool_result_with_artifact(
            call.id.clone(),
            final_output.content,
            final_output.artifact_path,
        ));
    }

    Ok((results, progress_signals))
}

async fn execute_single_tool(
    agent: &AgentContext,
    resolved_tool: Option<Arc<dyn Tool>>,
    inv: ToolInvocation,
    workspace: &Arc<dyn WorkspaceView>,
) -> ToolOutput {
    if let Some(message) = invalid_tool_arguments_message(&inv.arguments) {
        return ToolOutput::error(message);
    }
    let Some(tool) = resolved_tool else {
        return ToolOutput::error(format!("tool `{}` is not mounted in this scope", inv.tool));
    };
    let sink = Arc::new(BusOutputSink {
        agent: agent.clone(),
        call_id: inv.call_id.clone(),
    });
    let effect_guard = agent.scope.resolve::<dyn GuardedToolExecutor>();
    let exec_ctx = ToolExecContext {
        session_id: agent.session_id,
        agent_id: agent.agent_id,
        workspace: Arc::clone(workspace),
        cancel: agent.scope.cancel_token(),
        output_sink: Some(sink),
        interceptors: Some(agent.scope.interceptors()),
        tool_registry: agent.scope.resolve::<dyn ToolRegistry>(),
        tool_executor: effect_guard
            .as_ref()
            .map(|guard| Arc::clone(guard) as Arc<dyn harness_protocol::GuardedToolExecutor>),
    };
    let res = if let Some(guard) = effect_guard {
        guard.execute_guarded(tool.as_ref(), inv, exec_ctx).await
    } else {
        tool.execute(inv, exec_ctx).await
    };
    match res {
        Ok(out) => out,
        Err(ProtocolError::Cancelled) => ToolOutput {
            status: ToolStatus::Cancelled,
            content: "tool execution cancelled".into(),
            artifact_path: None,
            progress_updates: Vec::new(),
        },
        Err(err) => ToolOutput::error(err.to_string()),
    }
}

async fn prepare_parallel_tool_calls(
    agent: &AgentContext,
    calls: &[ToolCallRequest],
    registry: &dyn ToolRegistry,
    tracker: &mut EventTracker,
) -> Result<Vec<PreparedToolCall>, ProtocolError> {
    let mut prepared: Vec<PreparedToolCall> = Vec::with_capacity(calls.len());
    for call in calls {
        let Some(tool) = registry.get(&call.name) else {
            return Err(ProtocolError::Tool {
                tool: call.name.clone(),
                call_id: Some(call.id.clone()),
                message: "tool is not mounted in this scope".into(),
            });
        };
        let invocation = ToolInvocation {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
            session_id: agent.session_id,
            agent_id: agent.agent_id,
            mutability: tool.spec().mutability,
        };
        match agent
            .scope
            .interceptors()
            .run::<BeforeToolHook>(invocation.clone())
            .await?
        {
            InterceptOutcome::ShortCircuit(output) => {
                audit_tool_blocked(agent, &invocation, &output);
                prepared.push((invocation, tool, Some(output), false));
            }
            InterceptOutcome::Continue(inv) => {
                tracker
                    .record_durable(HarnessEvent::ToolCallStarted {
                        call_id: inv.call_id.clone(),
                        tool: inv.tool.clone(),
                        arguments: inv.arguments.clone(),
                    })
                    .await?;
                prepared.push((inv, tool, None, true));
            }
        }
    }
    Ok(prepared)
}

fn build_tool_execution_future(
    agent: &AgentContext,
    workspace: &Arc<dyn WorkspaceView>,
    effect_guard: Option<Arc<dyn GuardedToolExecutor>>,
    prepared: &PreparedToolCall,
) -> BoxFuture<'static, ToolOutput> {
    let (invocation, tool, preout, started) = prepared;
    if !*started {
        let output = preout
            .clone()
            .unwrap_or_else(|| ToolOutput::error("blocked"));
        return Box::pin(async move { output });
    }
    let invocation = invocation.clone();
    let invalid_arguments = invalid_tool_arguments_message(&invocation.arguments);
    let tool = Arc::clone(tool);
    let workspace = Arc::clone(workspace);
    let sink = Arc::new(BusOutputSink {
        agent: agent.clone(),
        call_id: invocation.call_id.clone(),
    });
    let cancel = agent.scope.cancel_token();
    let interceptors = Some(agent.scope.interceptors());
    let tool_registry = agent.scope.resolve::<dyn ToolRegistry>();
    let tool_executor = effect_guard.clone();
    let session_id = agent.session_id;
    let agent_id = agent.agent_id;
    Box::pin(async move {
        if let Some(message) = invalid_arguments {
            return ToolOutput::error(message);
        }
        let ctx = ToolExecContext {
            session_id,
            agent_id,
            workspace,
            cancel,
            output_sink: Some(sink),
            interceptors,
            tool_registry,
            tool_executor,
        };
        let res = if let Some(g) = effect_guard {
            g.execute_guarded(tool.as_ref(), invocation, ctx).await
        } else {
            tool.execute(invocation, ctx).await
        };
        match res {
            Ok(out) => out,
            Err(ProtocolError::Cancelled) => ToolOutput {
                status: ToolStatus::Cancelled,
                content: "tool execution cancelled".into(),
                artifact_path: None,
                progress_updates: Vec::new(),
            },
            Err(err) => ToolOutput::error(err.to_string()),
        }
    })
}

async fn execute_parallel_tool_calls(
    agent: &AgentContext,
    calls: &[ToolCallRequest],
    registry: &dyn ToolRegistry,
    workspace: &Arc<dyn WorkspaceView>,
    tracker: &mut EventTracker,
) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
    let effect_guard = agent.scope.resolve::<dyn GuardedToolExecutor>();
    let prepared = prepare_parallel_tool_calls(agent, calls, registry, tracker).await?;
    let futures: Vec<BoxFuture<'static, ToolOutput>> = prepared
        .iter()
        .map(|item| build_tool_execution_future(agent, workspace, effect_guard.clone(), item))
        .collect();
    let outputs = futures_util::future::join_all(futures).await;
    finish_parallel_tool_calls(agent, prepared, outputs, tracker).await
}

type PreparedToolCall = (ToolInvocation, Arc<dyn Tool>, Option<ToolOutput>, bool);

async fn finish_parallel_tool_calls(
    agent: &AgentContext,
    prepared: Vec<PreparedToolCall>,
    outputs: Vec<ToolOutput>,
    tracker: &mut EventTracker,
) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
    let mut results = Vec::with_capacity(prepared.len());
    let mut progress_signals = Vec::new();
    for ((invocation, _tool, _preout, started), raw_output) in prepared.into_iter().zip(outputs) {
        if started {
            tracker
                .record_durable(HarnessEvent::ToolCallFinished {
                    call_id: invocation.call_id.clone(),
                    status: raw_output.status,
                    artifact_path: raw_output
                        .artifact_path
                        .as_ref()
                        .map(|path| path.display().to_string()),
                })
                .await?;
        }
        let final_output = match agent
            .scope
            .interceptors()
            .run::<AfterToolHook>(ToolResultContext {
                invocation: invocation.clone(),
                output: raw_output,
            })
            .await?
        {
            InterceptOutcome::Continue(ctx) => ctx.output,
            InterceptOutcome::ShortCircuit(out) => out,
        };
        progress_signals.extend(final_output.progress_updates);
        results.push(ChatMessage::tool_result_with_artifact(
            invocation.call_id,
            final_output.content,
            final_output.artifact_path,
        ));
    }
    Ok((results, progress_signals))
}

fn build_fallback_request(
    sections: Vec<ContextSection>,
    history: Vec<ChatMessage>,
    tools: Vec<harness_protocol::ToolSpec>,
) -> ChatRequest {
    let mut messages = Vec::with_capacity(history.len() + 1);
    if !sections.is_empty() {
        let sys = sections
            .into_iter()
            .map(|s| s.content)
            .collect::<Vec<_>>()
            .join("\n\n");
        messages.push(ChatMessage::system(sys));
    }
    messages.extend(history);
    ChatRequest {
        model: None,
        messages,
        tools,
        tool_choice: None,
        max_tokens: None,
        temperature: None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use harness_context::ContextPlugin;
    use harness_kernel::{Kernel, PluginCatalog, ProfileDocument, ReloadMode};
    use harness_protocol::{AgentId, EventEnvelope, SessionId, TurnId};
    use harness_provider::DemoModelPlugin;
    use harness_storage_jsonl::JsonlStoragePlugin;
    use harness_storage_sqlite::SqliteStoragePlugin;

    use super::*;

    async fn boot_test_kernel(tmp: &Path) -> Kernel {
        let mut catalog = PluginCatalog::new();
        catalog
            .register_fn(JsonlStoragePlugin::plugin_id(), || {
                Box::new(JsonlStoragePlugin)
            })
            .expect("reg jsonl");
        catalog
            .register_fn(SqliteStoragePlugin::plugin_id(), || {
                Box::new(SqliteStoragePlugin)
            })
            .expect("reg sqlite");
        catalog
            .register_fn(ContextPlugin::plugin_id(), || Box::new(ContextPlugin))
            .expect("reg context");
        catalog
            .register_fn(DemoModelPlugin::plugin_id(), || Box::new(DemoModelPlugin))
            .expect("reg demo");
        catalog
            .register_fn(ReactRunnerPlugin::plugin_id(), || {
                Box::new(ReactRunnerPlugin)
            })
            .expect("reg react");

        let kernel = Kernel::new(catalog);
        let sessions = tmp.join("sessions").to_string_lossy().replace('\\', "/");
        let state_db = tmp.join("state.db").to_string_lossy().replace('\\', "/");
        let profile = ProfileDocument::from_toml_str(&format!(
            r#"
[plugins."storage.jsonl"]
enabled = true
data_dir = "{sessions}"

[plugins."storage.sqlite"]
enabled = true
db_path = "{state_db}"

[plugins."context.default"]
enabled = true

[plugins."provider.demo"]
enabled = true
chunk_delay_ms = 0

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 8
"#
        ))
        .expect("parse profile");

        kernel
            .reconcile(profile, ReloadMode::Immediate)
            .await
            .expect("boot kernel");
        kernel
    }

    #[tokio::test]
    async fn multi_turn_conversation_persists_to_jsonl_and_sqlite_and_streams_events() {
        let tmp = std::env::temp_dir().join(format!("harness-react-{}", SessionId::new()));
        let kernel = boot_test_kernel(&tmp).await;

        let root = kernel.root_scope();
        let runner = root.require::<dyn AgentRunner>().expect("resolve runner");
        let session_id = SessionId::new();
        let agent_id = AgentId::new();
        let mut bus_sub = kernel.bus().subscribe::<EventEnvelope>();

        for (turn_idx, prompt) in [(1, "你好，测试第一轮"), (2, "继续第二轮对话")] {
            let turn_scope = root.fork(format!("turn:{turn_idx}")).expect("fork");
            let ctx = AgentContext {
                session_id,
                agent_id,
                role: "assistant".into(),
                scope: turn_scope.clone(),
            };
            let out = runner
                .run_turn(
                    &ctx,
                    TurnInput {
                        turn_id: TurnId::new(),
                        prompt: prompt.into(),
                        images: Vec::new(),
                        metadata: BTreeMap::new(),
                    },
                )
                .await
                .expect("run turn");
            turn_scope.dispose().await;

            match out {
                TurnOutcome::Completed(summary) => {
                    assert!(
                        summary
                            .final_text
                            .contains(&format!("第 {turn_idx} 轮对话"))
                    );
                    assert_eq!(summary.steps_executed, 1);
                }
                other => panic!("unexpected turn outcome: {other:?}"),
            }
        }

        let event_log = root.require::<dyn EventLogStore>().expect("event log");
        let persisted = event_log
            .read_session(session_id)
            .await
            .expect("read jsonl");
        assert_eq!(persisted.len(), 8);
        for window in persisted.windows(2) {
            assert_eq!(window[1].parent_id, Some(window[0].event_id));
        }

        let state_store = root.require::<dyn StateStore>().expect("state store");
        let meta = state_store
            .get_session(session_id)
            .await
            .expect("get session")
            .expect("session indexed");
        assert_eq!(meta.title, "你好，测试第一轮");
        assert_eq!(meta.head_event_id, Some(persisted[7].event_id));

        let mut saw_reasoning = false;
        let mut saw_content = false;
        while let Ok(Some(env)) = bus_sub.try_recv() {
            if let HarnessEvent::ModelDelta { delta, .. } = &env.payload {
                match delta {
                    ModelDelta::ReasoningText { .. } => saw_reasoning = true,
                    ModelDelta::ContentText { .. } => saw_content = true,
                    _ => {}
                }
            }
        }
        assert!(saw_reasoning && saw_content);

        kernel.shutdown(ReloadMode::Immediate).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn invalid_json_tool_arguments_produce_a_clear_error_message() {
        let broken = serde_json::json!({"_raw": "{\"path\": "});
        let message = invalid_tool_arguments_message(&broken).expect("invalid marker");
        assert!(message.contains("invalid JSON"), "{message}");
        assert!(message.contains("valid JSON object"), "{message}");
        assert!(invalid_tool_arguments_message(&serde_json::json!({"path": "x"})).is_none());
    }
}
