//! Turn-level `ReAct` step loop, context assembly/recovery, control inbox draining, and wrap-up.

use std::sync::Arc;

use harness_protocol::{
    event_kind, now_unix_ms, record_audit, AgentContext, ChatMessage, ChatRequest,
    ConcurrencyClass, ContextAssembler, ContextSection, ContextSectionKind, FinishReason,
    GoalContinuationDecision, GoalMonitor, HarnessEvent, MessageRole, ModelProvider, ModelResponse,
    ProtocolError, SessionInbox, StepId, TokenUsage, ToolCallRequest, ToolMutability, ToolRegistry,
    ToolSpec, TurnId, TurnOutcome, TurnSummary, WorkspaceView,
};

use crate::events::{accumulate_usage, EventTracker};
use crate::model_step::ModelStepper;
use crate::plugin::FallbackWorkspace;
use crate::tool_step::ToolDispatcher;
use crate::ReactRunnerConfig;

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

pub(crate) struct TurnExecutor<'a> {
    config: &'a ReactRunnerConfig,
    agent: &'a AgentContext,
    model: &'a dyn ModelProvider,
    turn_id: TurnId,
    res: StepResources,
    history: &'a mut Vec<ChatMessage>,
    tracker: &'a mut EventTracker,
}

impl<'a> TurnExecutor<'a> {
    pub(crate) fn new(
        config: &'a ReactRunnerConfig,
        agent: &'a AgentContext,
        model: &'a dyn ModelProvider,
        turn_id: TurnId,
        history: &'a mut Vec<ChatMessage>,
        tracker: &'a mut EventTracker,
    ) -> Self {
        let res = StepResources::from_scope(&agent.scope);
        Self {
            config,
            agent,
            model,
            turn_id,
            res,
            history,
            tracker,
        }
    }

    pub(crate) async fn run(mut self) -> Result<TurnOutcome, ProtocolError> {
        let cancel = self.agent.scope.cancel_token();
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
            self.drain_control_inbox(step_id).await?;

            let wrap_up = self.should_wrap_up(&total_usage);
            let response = self
                .run_model_step_with_recovery(step_id, last_usage, wrap_up)
                .await?;
            accumulate_usage(&mut total_usage, response.usage);
            if response.usage.prompt_tokens > 0 {
                last_usage = Some(response.usage);
            }
            if !response.message.content.is_empty() {
                final_text.clone_from(&response.message.content);
            }
            self.record_and_push_message(step_id, response.message.clone())
                .await?;
            if response.finish_reason == FinishReason::Cancelled || cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            if wrap_up {
                if let Some(report) = self.record_wrap_up_ack(step_id, &response.message).await? {
                    final_text = report;
                }
                completed_naturally = true;
                break;
            }
            if response.message.tool_calls.is_empty() {
                if let Some(gt) = self.res.goal_tracker.clone()
                    && let GoalContinuationDecision::Continue { reminder } = gt
                        .evaluate_completion(self.agent.session_id, self.turn_id, &final_text)
                        .await?
                {
                    let cont = ChatMessage::continuation(reminder);
                    self.record_and_push_message(step_id, cont).await?;
                    continue;
                }
                completed_naturally = true;
                break;
            }
            self.run_tool_step(step_id, &response.message.tool_calls)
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

    async fn run_model_step_with_recovery(
        &mut self,
        step_id: StepId,
        last_usage: Option<TokenUsage>,
        wrap_up: bool,
    ) -> Result<ModelResponse, ProtocolError> {
        let tools = self.step_tools(wrap_up);
        let sections = self.build_sections();
        let request = self
            .assemble_step_request(sections.clone(), tools.clone(), last_usage, wrap_up)
            .await?;
        let attempt =
            ModelStepper::new(self.agent, self.model, self.turn_id, step_id, self.tracker)
                .run_with_fallback(request)
                .await;
        match attempt {
            Ok(resp) => Ok(resp),
            Err(err) if err.is_context_limit() || err.is_payload_too_large() => {
                let retry_req = self
                    .recover_from_context_error(sections, tools, wrap_up)
                    .await?;
                ModelStepper::new(self.agent, self.model, self.turn_id, step_id, self.tracker)
                    .run_with_fallback(retry_req)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn run_tool_step(
        &mut self,
        step_id: StepId,
        calls: &[ToolCallRequest],
    ) -> Result<(), ProtocolError> {
        let (tool_messages, progress_signals) = ToolDispatcher::new(
            self.agent,
            self.res.tool_registry.as_deref(),
            &self.res.workspace,
            self.tracker,
        )
        .execute(calls)
        .await?;
        if let Some(ref gt) = self.res.goal_tracker {
            gt.record_tool_step(&progress_signals, self.agent.session_id, Some(self.turn_id));
        }
        for tool_msg in tool_messages {
            self.record_and_push_message(step_id, tool_msg).await?;
        }
        Ok(())
    }

    async fn drain_control_inbox(&mut self, step_id: StepId) -> Result<(), ProtocolError> {
        let Some(inbox) = self.res.inbox.clone() else {
            return Ok(());
        };
        let drained = inbox.drain_ready(now_unix_ms(), 8);
        for ctrl in drained {
            record_audit(
                event_kind::CONTROL_INJECTED,
                Some(self.agent.session_id),
                Some(self.agent.agent_id),
                Some(self.agent.scope.id()),
                serde_json::json!({
                    "control_id": ctrl.id,
                    "source": ctrl.source,
                    "priority": ctrl.priority,
                }),
            );
            let msg = ChatMessage::control(ctrl.content);
            self.record_and_push_message(step_id, msg).await?;
        }
        Ok(())
    }

    async fn assemble_step_request(
        &mut self,
        sections: Vec<ContextSection>,
        tools: Vec<ToolSpec>,
        last_usage: Option<TokenUsage>,
        wrap_up: bool,
    ) -> Result<ChatRequest, ProtocolError> {
        let mut request = if let Some(asm) = self.res.context_assembler.as_deref() {
            let (req, _budget) = asm
                .assemble_with_usage(
                    self.agent.session_id,
                    sections,
                    self.history.clone(),
                    tools,
                    last_usage,
                )
                .await?;
            *self.history = req.messages.iter().skip(1).cloned().collect();
            req
        } else {
            Self::build_fallback_request(sections, self.history.clone(), tools)
        };
        request.tool_choice = wrap_up.then(Self::forced_terminal_tool_choice);
        Ok(request)
    }

    async fn recover_from_context_error(
        &mut self,
        sections: Vec<ContextSection>,
        tools: Vec<ToolSpec>,
        wrap_up: bool,
    ) -> Result<ChatRequest, ProtocolError> {
        let folded = if let Some(assembler) = self.res.context_assembler.as_deref() {
            assembler.emergency_compact(self.history, 2, 1_024)
        } else {
            Self::fallback_emergency_truncate(self.history, 1_024)
        };
        record_audit(
            event_kind::CONTEXT_RECOVERED,
            Some(self.agent.session_id),
            Some(self.agent.agent_id),
            Some(self.agent.scope.id()),
            serde_json::json!({
                "folded_messages": folded,
                "remaining_messages": self.history.len(),
            }),
        );
        self.assemble_step_request(sections, tools, None, wrap_up)
            .await
    }

    async fn record_wrap_up_ack(
        &mut self,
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
        self.record_and_push_message(step_id, ack).await?;
        Ok(Some(
            serde_json::to_string(&call.arguments).unwrap_or_default(),
        ))
    }

    async fn record_and_push_message(
        &mut self,
        step_id: StepId,
        message: ChatMessage,
    ) -> Result<(), ProtocolError> {
        self.tracker
            .record_durable(HarnessEvent::MessageRecorded {
                turn_id: self.turn_id,
                step_id: Some(step_id),
                message: message.clone(),
            })
            .await?;
        self.history.push(message);
        Ok(())
    }

    fn build_sections(&self) -> Vec<ContextSection> {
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
        if !self.agent.role.trim().is_empty() && self.agent.role != "assistant" {
            sections.push(ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: "agent.role".into(),
                content: format!("Active agent role: {}", self.agent.role),
            });
        }
        if let Some(gt) = self.res.goal_tracker.as_deref() {
            sections.push(ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: "goal.progress".into(),
                content: gt.render_dynamic_state(),
            });
        }
        sections
    }

    fn step_tools(&self, wrap_up: bool) -> Vec<ToolSpec> {
        if wrap_up {
            vec![Self::terminal_report_tool_spec()]
        } else {
            self.res
                .tool_registry
                .as_ref()
                .map_or_else(Vec::new, |reg| reg.specs())
        }
    }

    fn should_wrap_up(&self, usage: &TokenUsage) -> bool {
        self.config
            .token_budget
            .is_some_and(|budget| Self::effective_tokens(usage) >= budget)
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

    fn terminal_report_tool_spec() -> ToolSpec {
        ToolSpec {
            name: "submit_final_report".into(),
            description: "Token budget reached. Submit the final structured report for this task \
                using the same JSON object contract required by the original task (fact / \
                complete / intents / abandon / noop). No further exploration is allowed."
                .into(),
            input_schema: serde_json::json!({"type": "object"}),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Serial,
        }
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

    fn build_fallback_request(
        sections: Vec<ContextSection>,
        history: Vec<ChatMessage>,
        tools: Vec<ToolSpec>,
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
}
