//! Single-step model invocation, interceptor hooks, SSE delta assembly, and stream retry.

use std::collections::BTreeMap;

use harness_kernel::InterceptOutcome;
use harness_protocol::{
    AfterModelHook, AgentContext, BeforeModelHook, ChatMessage, ChatRequest, FinishReason,
    MessageOrigin, MessageRole, ModelDelta, ModelProvider, ModelResponse, ProtocolError, StepId,
    TokenUsage, ToolCallId, ToolCallRequest, TurnId,
};
use tokio_stream::StreamExt;

use crate::events::EventTracker;

pub(crate) struct ModelStepper<'a> {
    agent: &'a AgentContext,
    model: &'a dyn ModelProvider,
    turn_id: TurnId,
    step_id: StepId,
    tracker: &'a EventTracker,
}

impl<'a> ModelStepper<'a> {
    pub(crate) const fn new(
        agent: &'a AgentContext,
        model: &'a dyn ModelProvider,
        turn_id: TurnId,
        step_id: StepId,
        tracker: &'a EventTracker,
    ) -> Self {
        Self {
            agent,
            model,
            turn_id,
            step_id,
            tracker,
        }
    }

    pub(crate) async fn run_with_fallback(
        &self,
        mut request: ChatRequest,
    ) -> Result<ModelResponse, ProtocolError> {
        let cancel = self.agent.scope.cancel_token();
        let max_stream_attempts = 3_u32;
        let mut stream_attempts = 0_u32;
        loop {
            match self.run_once(request.clone()).await {
                Ok(response) => return Ok(response),
                Err(err)
                    if Self::is_tool_choice_rejection(&err) && request.tool_choice.is_some() =>
                {
                    tracing::warn!(
                        error = %err,
                        "forced tool_choice rejected; retrying wrap-up without tool_choice"
                    );
                    request.tool_choice = None;
                }
                Err(err)
                    if Self::is_retryable_stream_error(&err)
                        && stream_attempts + 1 < max_stream_attempts =>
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

    async fn run_once(&self, request: ChatRequest) -> Result<ModelResponse, ProtocolError> {
        let intercepted = self
            .agent
            .scope
            .interceptors()
            .run::<BeforeModelHook>(request)
            .await?;

        let raw_response = match intercepted {
            InterceptOutcome::ShortCircuit(short_circuited) => short_circuited,
            InterceptOutcome::Continue(req) => self.stream_from_provider(req).await?,
        };

        match self
            .agent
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

    async fn stream_from_provider(
        &self,
        request: ChatRequest,
    ) -> Result<ModelResponse, ProtocolError> {
        let cancel = self.agent.scope.cancel_token();
        let started_at = std::time::Instant::now();
        let prefix_hash = Self::message_prefix_hash(&request.messages);
        let model_summary = serde_json::json!({
            "provider": self.model.id(),
            "model": request.model.clone(),
            "messages": request.messages.len(),
            "tool_specs": request.tools.len(),
            "prefix_hash": prefix_hash,
        });
        self.audit_event("model.call.started", model_summary);
        let mut stream = match self.model.stream_chat(request, cancel).await {
            Ok(stream) => stream,
            Err(err) => {
                self.audit_event(
                    "model.call.failed",
                    serde_json::json!({"provider": self.model.id(), "error": err.to_string()}),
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
            self.tracker
                .emit_ephemeral(harness_protocol::HarnessEvent::ModelDelta {
                    turn_id: self.turn_id,
                    step_id: self.step_id,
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

        let tool_calls = Self::assemble_tool_calls(partial_calls, call_order);

        self.audit_event(
            "model.call.finished",
            serde_json::json!({
                "provider": self.model.id(),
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

    fn audit_event(&self, kind: &str, data: serde_json::Value) {
        harness_protocol::audit::record_audit(
            kind,
            Some(self.agent.session_id),
            Some(self.agent.agent_id),
            Some(self.agent.scope.id()),
            data,
        );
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
}
