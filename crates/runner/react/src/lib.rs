//! Default removable `ReAct` (`Session -> Turn -> Step`) [`AgentRunner`] plugin.
//!
//! Resolves capabilities dynamically from the calling agent's [`Scope`] so child scopes can
//! override models, tools, or workspaces without modifying global state.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, InterceptOutcome, KernelError, Plugin, PluginId, PluginManifest, Scope, SlotName,
};
use harness_protocol::{
    AfterModelHook, AfterToolHook, AgentContext, AgentRunner, BeforeModelHook, BeforeToolHook,
    ChatMessage, ChatRequest, ConcurrencyClass, ContextAssembler, ContextSection,
    ContextSectionKind, EventEnvelope, EventId, EventLogStore, FinishReason, HarnessEvent,
    MessageRole, ModelDelta, ModelProvider, ModelResponse, OutputSink, OutputStream, ProtocolError,
    SessionMeta, StateStore, StepId, TokenUsage, Tool, ToolCallId, ToolCallRequest,
    ToolExecContext, ToolInvocation, ToolMutability, ToolOutput, ToolRegistry, ToolResultContext,
    ToolStatus, TurnInput, TurnOutcome, TurnSummary, WorkspaceAccess, WorkspaceView, capability,
    now_unix_ms,
};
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
            let mut tracker = EventTracker::load(agent, event_log).await?;
            let mut history = tracker.take_initial_history();

            ensure_session_indexed(state_store.as_deref(), agent.session_id, &input.prompt).await?;

            tracker
                .record_durable(HarnessEvent::TurnStarted {
                    turn_id: input.turn_id,
                    prompt: input.prompt.clone(),
                })
                .await?;

            let user_msg = ChatMessage::user(input.prompt.clone());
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

impl ReactRunner {
    async fn execute_steps(
        &self,
        agent: &AgentContext,
        model: &dyn ModelProvider,
        turn_id: harness_protocol::TurnId,
        history: &mut Vec<ChatMessage>,
        tracker: &mut EventTracker,
    ) -> Result<TurnOutcome, ProtocolError> {
        let context_assembler = agent.scope.resolve::<dyn ContextAssembler>();
        let tool_registry = agent.scope.resolve::<dyn ToolRegistry>();
        let workspace = agent
            .scope
            .resolve::<dyn WorkspaceView>()
            .unwrap_or_else(|| Arc::new(FallbackWorkspace::current_dir()));
        let cancel = agent.scope.cancel_token();

        let mut total_usage = TokenUsage::default();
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

            let wrap_up = should_wrap_up(self.config.token_budget, &total_usage);
            let tools = step_tools(wrap_up, tool_registry.as_ref());
            let sections = self.build_sections(agent);

            let mut request = if let Some(assembler) = &context_assembler {
                let (req, _budget) = assembler
                    .assemble(agent.session_id, sections, history.clone(), tools)
                    .await?;
                // The assembler may have compacted/masked history (dropping the leading
                // system message). Persist that result back into the runner's history so
                // the next step builds on the compacted version instead of retriggering
                // compaction (which would also invalidate the prompt-cache prefix every step).
                *history = req.messages.iter().skip(1).cloned().collect();
                req
            } else {
                build_fallback_request(sections, history.clone(), tools)
            };
            request.tool_choice = wrap_up.then(forced_terminal_tool_choice);

            let response = run_model_step_with_fallback(
                agent, model, request, wrap_up, turn_id, step_id, tracker,
            )
            .await?;

            accumulate_usage(&mut total_usage, response.usage);
            if !response.message.content.is_empty() {
                final_text.clone_from(&response.message.content);
            }

            tracker
                .record_durable(HarnessEvent::MessageRecorded {
                    turn_id,
                    step_id: Some(step_id),
                    message: response.message.clone(),
                })
                .await?;
            history.push(response.message.clone());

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
                completed_naturally = true;
                break;
            }

            let tool_messages = execute_tool_calls(
                agent,
                &response.message.tool_calls,
                tool_registry.as_deref(),
                Arc::clone(&workspace),
                tracker,
            )
            .await?;

            for tool_msg in tool_messages {
                tracker
                    .record_durable(HarnessEvent::MessageRecorded {
                        turn_id,
                        step_id: Some(step_id),
                        message: tool_msg.clone(),
                    })
                    .await?;
                history.push(tool_msg);
            }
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
    fn build_sections(&self, agent: &AgentContext) -> Vec<ContextSection> {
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
        sections
    }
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
    // Provider retries cover pre-stream transport/429/5xx failures. Here we retry only
    // retryable stream-decoding failures (never both layers for the same failure).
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
    audit_model_event(agent, "model.call.started", model_summary.clone());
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
        content,
        reasoning: (!reasoning.is_empty()).then_some(reasoning),
        tool_calls,
        tool_call_id: None,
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
) -> Result<Vec<ChatMessage>, ProtocolError> {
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

                let output = if let Some(tool) = resolved_tool {
                    let sink = Arc::new(BusOutputSink {
                        agent: agent.clone(),
                        call_id: inv.call_id.clone(),
                    });
                    let exec_ctx = ToolExecContext {
                        session_id: agent.session_id,
                        agent_id: agent.agent_id,
                        workspace: Arc::clone(&workspace),
                        cancel: agent.scope.cancel_token(),
                        output_sink: Some(sink),
                    };
                    match tool.execute(inv.clone(), exec_ctx).await {
                        Ok(out) => out,
                        Err(ProtocolError::Cancelled) => ToolOutput {
                            status: ToolStatus::Cancelled,
                            content: "tool execution cancelled".into(),
                            artifact_path: None,
                        },
                        Err(err) => ToolOutput::error(err.to_string()),
                    }
                } else {
                    ToolOutput::error(format!("tool `{}` is not mounted in this scope", inv.tool))
                };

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

        results.push(ChatMessage::tool_result(
            call.id.clone(),
            final_output.content,
        ));
    }

    Ok(results)
}

async fn execute_parallel_tool_calls(
    agent: &AgentContext,
    calls: &[ToolCallRequest],
    registry: &dyn ToolRegistry,
    workspace: &Arc<dyn WorkspaceView>,
    tracker: &mut EventTracker,
) -> Result<Vec<ChatMessage>, ProtocolError> {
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
    let futures: Vec<BoxFuture<'static, ToolOutput>> = prepared
        .iter()
        .map(|(invocation, tool, preout, started)| {
            if !*started {
                let output = preout
                    .clone()
                    .unwrap_or_else(|| ToolOutput::error("blocked"));
                return Box::pin(async move { output }) as BoxFuture<'static, ToolOutput>;
            }
            let invocation = invocation.clone();
            let tool = Arc::clone(tool);
            let workspace = Arc::clone(workspace);
            let sink = Arc::new(BusOutputSink {
                agent: agent.clone(),
                call_id: invocation.call_id.clone(),
            });
            let cancel = agent.scope.cancel_token();
            let session_id = agent.session_id;
            let agent_id = agent.agent_id;
            Box::pin(async move {
                let ctx = ToolExecContext {
                    session_id,
                    agent_id,
                    workspace,
                    cancel,
                    output_sink: Some(sink),
                };
                match tool.execute(invocation, ctx).await {
                    Ok(out) => out,
                    Err(ProtocolError::Cancelled) => ToolOutput {
                        status: ToolStatus::Cancelled,
                        content: "tool execution cancelled".into(),
                        artifact_path: None,
                    },
                    Err(err) => ToolOutput::error(err.to_string()),
                }
            }) as BoxFuture<'static, ToolOutput>
        })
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
) -> Result<Vec<ChatMessage>, ProtocolError> {
    let mut results = Vec::with_capacity(prepared.len());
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
        results.push(ChatMessage::tool_result(
            invocation.call_id,
            final_output.content,
        ));
    }
    Ok(results)
}

struct BusOutputSink {
    agent: AgentContext,
    call_id: ToolCallId,
}

impl OutputSink for BusOutputSink {
    fn emit(&self, stream: OutputStream, chunk: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.agent.scope.bus().publish(EventEnvelope {
                event_id: EventId::new(),
                parent_id: None,
                seq: 0,
                timestamp_ms: now_unix_ms(),
                session_id: Some(self.agent.session_id),
                agent_id: Some(self.agent.agent_id),
                scope_id: self.agent.scope.id(),
                payload: HarnessEvent::ToolOutputChunk {
                    call_id: self.call_id.clone(),
                    stream,
                    chunk,
                },
            });
        })
    }
}

struct EventTracker {
    agent: AgentContext,
    event_log: Option<Arc<dyn EventLogStore>>,
    last_event_id: Option<EventId>,
    next_seq: u64,
    initial_history: Vec<ChatMessage>,
}

impl EventTracker {
    async fn load(
        agent: &AgentContext,
        event_log: Option<Arc<dyn EventLogStore>>,
    ) -> Result<Self, ProtocolError> {
        let mut last_event_id = None;
        let mut next_seq = 1_u64;
        let mut initial_history = Vec::new();

        if let Some(store) = &event_log {
            let existing = store.read_session(agent.session_id).await?;
            for record in existing {
                last_event_id = Some(record.event_id);
                next_seq = next_seq.max(record.seq.saturating_add(1));
                if let HarnessEvent::MessageRecorded { message, .. } = record.payload {
                    initial_history.push(message);
                }
            }
        }

        Ok(Self {
            agent: agent.clone(),
            event_log,
            last_event_id,
            next_seq,
            initial_history,
        })
    }

    fn take_initial_history(&mut self) -> Vec<ChatMessage> {
        std::mem::take(&mut self.initial_history)
    }

    fn last_event_id(&self) -> Option<EventId> {
        self.last_event_id
    }

    async fn record_durable(&mut self, payload: HarnessEvent) -> Result<EventId, ProtocolError> {
        let event_id = EventId::new();
        let envelope = EventEnvelope {
            event_id,
            parent_id: self.last_event_id,
            seq: self.next_seq,
            timestamp_ms: now_unix_ms(),
            session_id: Some(self.agent.session_id),
            agent_id: Some(self.agent.agent_id),
            scope_id: self.agent.scope.id(),
            payload,
        };
        if let Some(store) = &self.event_log {
            store.append(&envelope).await?;
        }
        harness_protocol::audit::record_audit_envelope(&envelope);
        self.agent.scope.bus().publish(envelope);
        self.last_event_id = Some(event_id);
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(event_id)
    }

    fn emit_ephemeral(&self, payload: HarnessEvent) {
        self.agent.scope.bus().publish(EventEnvelope {
            event_id: EventId::new(),
            parent_id: self.last_event_id,
            seq: 0,
            timestamp_ms: now_unix_ms(),
            session_id: Some(self.agent.session_id),
            agent_id: Some(self.agent.agent_id),
            scope_id: self.agent.scope.id(),
            payload,
        });
    }
}

async fn ensure_session_indexed(
    state_store: Option<&dyn StateStore>,
    session_id: harness_protocol::SessionId,
    prompt: &str,
) -> Result<(), ProtocolError> {
    let Some(store) = state_store else {
        return Ok(());
    };
    let now = now_unix_ms();
    match store.get_session(session_id).await? {
        Some(mut existing) => {
            if existing.title == "New Session" || existing.title.trim().is_empty() {
                existing.title = derive_session_title(prompt);
            }
            existing.updated_at_ms = now;
            store.upsert_session(&existing).await?;
        }
        None => {
            store
                .upsert_session(&SessionMeta {
                    session_id,
                    title: derive_session_title(prompt),
                    head_event_id: None,
                    created_at_ms: now,
                    updated_at_ms: now,
                })
                .await?;
        }
    }
    Ok(())
}

async fn update_session_head(
    state_store: Option<&dyn StateStore>,
    session_id: harness_protocol::SessionId,
    head_event_id: Option<EventId>,
) -> Result<(), ProtocolError> {
    let Some(store) = state_store else {
        return Ok(());
    };
    if let Some(mut meta) = store.get_session(session_id).await? {
        meta.head_event_id = head_event_id;
        meta.updated_at_ms = now_unix_ms();
        store.upsert_session(&meta).await?;
    }
    Ok(())
}

fn derive_session_title(prompt: &str) -> String {
    let first_line = prompt.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return "New Session".into();
    }
    let truncated: String = first_line.chars().take(48).collect();
    if first_line.chars().count() > 48 {
        format!("{truncated}…")
    } else {
        truncated
    }
}

fn accumulate_usage(total: &mut TokenUsage, step: TokenUsage) {
    total.prompt_tokens = total.prompt_tokens.saturating_add(step.prompt_tokens);
    total.cached_prompt_tokens = total
        .cached_prompt_tokens
        .saturating_add(step.cached_prompt_tokens);
    total.completion_tokens = total
        .completion_tokens
        .saturating_add(step.completion_tokens);
    total.reasoning_tokens = total.reasoning_tokens.saturating_add(step.reasoning_tokens);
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

struct FallbackWorkspace {
    root: PathBuf,
}

impl FallbackWorkspace {
    fn current_dir() -> Self {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self { root }
    }
}

impl WorkspaceView for FallbackWorkspace {
    fn root(&self) -> &Path {
        &self.root
    }

    fn access(&self) -> WorkspaceAccess {
        WorkspaceAccess::ReadOnly
    }

    fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.root.join(candidate)
        };
        let mut normalized = PathBuf::new();
        for component in joined.components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    normalized.pop();
                }
                other => normalized.push(other.as_os_str()),
            }
        }
        if !normalized.starts_with(&self.root) {
            return Err(ProtocolError::WorkspaceBoundary {
                path: candidate.display().to_string(),
            });
        }
        Ok(normalized)
    }
}

fn parse_optional_slot(raw: Option<&str>) -> Result<Option<SlotName>, KernelError> {
    match raw {
        None | Some("" | "default") => Ok(None),
        Some(custom) => Ok(Some(SlotName::try_new(custom)?)),
    }
}

/// Kernel plugin mounting [`ReactRunner`] under [`capability::AGENT_RUNNER`].
#[derive(Debug, Default)]
pub struct ReactRunnerPlugin;

impl ReactRunnerPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for ReactRunnerPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let cfg: ReactRunnerConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        let slot = parse_optional_slot(cfg.slot.as_deref())?;
        let cap = match slot {
            Some(name) => capability::named(capability::AGENT_RUNNER, name),
            None => capability::key(capability::AGENT_RUNNER),
        };
        Ok(PluginManifest::new(id)
            .provides(cap)
            .requires(capability::key(capability::MODEL_PROVIDER))
            .optional(capability::key(capability::EVENT_LOG_STORE))
            .optional(capability::key(capability::STATE_STORE))
            .optional(capability::key(capability::CONTEXT_ASSEMBLER))
            .optional(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: ReactRunnerConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id,
                        source,
                    })?;
            let slot = parse_optional_slot(cfg.slot.as_deref())?;
            tracing::info!(
                max_steps_per_turn = cfg.max_steps_per_turn,
                slot = ?slot,
                "mounted runner.react"
            );
            let runner = Arc::new(ReactRunner::new(cfg));
            match slot {
                Some(name) => scope.provide_named::<dyn AgentRunner>(name, runner)?,
                None => scope.provide::<dyn AgentRunner>(runner)?,
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use harness_context::ContextPlugin;
    use harness_kernel::{Kernel, PluginCatalog, ProfileDocument, ReloadMode};
    use harness_protocol::{AgentId, SessionId, TurnId};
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
        let profile = ProfileDocument::from_toml_str(&format!(
            r#"
[plugins."storage.jsonl"]
enabled = true
data_dir = "{}"

[plugins."storage.sqlite"]
enabled = true
db_path = "{}"

[plugins."context.default"]
enabled = true

[plugins."provider.demo"]
enabled = true
chunk_delay_ms = 0

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 8
"#,
            tmp.join("sessions").display(),
            tmp.join("state.db").display()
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
}
