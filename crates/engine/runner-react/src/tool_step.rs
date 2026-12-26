//! Serial and parallel tool call execution with `BeforeToolHook`/`AfterToolHook` interception.

use std::sync::Arc;
use std::time::Instant;

use harness_kernel::{BoxFuture, InterceptOutcome};
use harness_protocol::{
    AfterToolHook, AgentContext, BeforeToolHook, ChatMessage, ConcurrencyClass,
    GuardedToolExecutor, HarnessEvent, ProtocolError, Tool, ToolCallRequest, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolProgressSignal, ToolRegistry,
    ToolResultContext, ToolStatus, WorkspaceView,
};

use crate::events::{BusOutputSink, EventTracker};

type PreparedToolCall = (ToolInvocation, Arc<dyn Tool>, Option<ToolOutput>, bool);

pub(crate) struct ToolDispatcher<'a> {
    agent: &'a AgentContext,
    registry: Option<&'a dyn ToolRegistry>,
    workspace: &'a Arc<dyn WorkspaceView>,
    tracker: &'a mut EventTracker,
}

impl<'a> ToolDispatcher<'a> {
    pub(crate) const fn new(
        agent: &'a AgentContext,
        registry: Option<&'a dyn ToolRegistry>,
        workspace: &'a Arc<dyn WorkspaceView>,
        tracker: &'a mut EventTracker,
    ) -> Self {
        Self {
            agent,
            registry,
            workspace,
            tracker,
        }
    }

    pub(crate) async fn execute(
        &mut self,
        calls: &[ToolCallRequest],
    ) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
        let all_parallel = calls.len() > 1
            && self.registry.is_some_and(|reg| {
                calls.iter().all(|call| {
                    reg.get(&call.name)
                        .is_some_and(|tool| tool.spec().concurrency == ConcurrencyClass::Parallel)
                })
            });
        if all_parallel && let Some(reg) = self.registry {
            return self.execute_parallel(calls, reg).await;
        }
        self.execute_serial(calls).await
    }

    pub(crate) fn invalid_arguments_message(arguments: &serde_json::Value) -> Option<String> {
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

    async fn execute_serial(
        &mut self,
        calls: &[ToolCallRequest],
    ) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
        let mut results = Vec::with_capacity(calls.len());
        let mut progress_signals = Vec::new();

        for call in calls {
            let resolved_tool = self.registry.and_then(|reg| reg.get(&call.name));
            let mutability = resolved_tool
                .as_ref()
                .map_or(ToolMutability::ReadOnly, |tool| tool.spec().mutability);

            let invocation = ToolInvocation {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                arguments: call.arguments.clone(),
                session_id: self.agent.session_id,
                agent_id: self.agent.agent_id,
                mutability,
            };

            let (effective_invocation, raw_output) = match self
                .agent
                .scope
                .interceptors()
                .run::<BeforeToolHook>(invocation.clone())
                .await?
            {
                InterceptOutcome::ShortCircuit(output) => {
                    self.audit_blocked(&invocation, &output);
                    (invocation, output)
                }
                InterceptOutcome::Continue(inv) => {
                    self.tracker
                        .record_durable(HarnessEvent::ToolCallStarted {
                            call_id: inv.call_id.clone(),
                            tool: inv.tool.clone(),
                            arguments: inv.arguments.clone(),
                        })
                        .await?;

                    let started_at = Instant::now();
                    let output = self.execute_single(resolved_tool, inv.clone()).await;
                    let elapsed_ms =
                        u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                    Self::log_tool_outcome(&inv.tool, &output, elapsed_ms);

                    self.tracker
                        .record_durable(HarnessEvent::ToolCallFinished {
                            call_id: inv.call_id.clone(),
                            status: output.status,
                            artifact_path: output
                                .artifact_path
                                .as_ref()
                                .map(|p| p.display().to_string()),
                        })
                        .await?;

                    (inv, output)
                }
            };

            let final_output = match self
                .agent
                .scope
                .interceptors()
                .run::<AfterToolHook>(ToolResultContext {
                    invocation: effective_invocation,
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

    async fn execute_single(
        &self,
        resolved_tool: Option<Arc<dyn Tool>>,
        inv: ToolInvocation,
    ) -> ToolOutput {
        if let Some(message) = Self::invalid_arguments_message(&inv.arguments) {
            return ToolOutput::error(message);
        }
        let Some(tool) = resolved_tool else {
            return ToolOutput::error(format!("tool `{}` is not mounted in this scope", inv.tool));
        };
        let sink = Arc::new(BusOutputSink {
            agent: self.agent.clone(),
            call_id: inv.call_id.clone(),
        });
        let effect_guard = self.agent.scope.resolve::<dyn GuardedToolExecutor>();
        let exec_ctx = ToolExecContext {
            session_id: self.agent.session_id,
            agent_id: self.agent.agent_id,
            workspace: Arc::clone(self.workspace),
            cancel: self.agent.scope.cancel_token(),
            output_sink: Some(sink),
            interceptors: Some(self.agent.scope.interceptors()),
            tool_registry: self.agent.scope.resolve::<dyn ToolRegistry>(),
            tool_executor: effect_guard.clone(),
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

    async fn execute_parallel(
        &mut self,
        calls: &[ToolCallRequest],
        registry: &dyn ToolRegistry,
    ) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
        let effect_guard = self.agent.scope.resolve::<dyn GuardedToolExecutor>();
        let prepared = self.prepare_parallel(calls, registry).await?;
        let futures: Vec<BoxFuture<'static, ToolOutput>> = prepared
            .iter()
            .map(|item| self.build_execution_future(effect_guard.clone(), item))
            .collect();
        let outputs = futures_util::future::join_all(futures).await;
        self.finish_parallel(prepared, outputs).await
    }

    async fn prepare_parallel(
        &mut self,
        calls: &[ToolCallRequest],
        registry: &dyn ToolRegistry,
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
                session_id: self.agent.session_id,
                agent_id: self.agent.agent_id,
                mutability: tool.spec().mutability,
            };
            match self
                .agent
                .scope
                .interceptors()
                .run::<BeforeToolHook>(invocation.clone())
                .await?
            {
                InterceptOutcome::ShortCircuit(output) => {
                    self.audit_blocked(&invocation, &output);
                    prepared.push((invocation, tool, Some(output), false));
                }
                InterceptOutcome::Continue(inv) => {
                    self.tracker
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

    fn build_execution_future(
        &self,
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
        let invalid_arguments = Self::invalid_arguments_message(&invocation.arguments);
        let tool = Arc::clone(tool);
        let workspace = Arc::clone(self.workspace);
        let sink = Arc::new(BusOutputSink {
            agent: self.agent.clone(),
            call_id: invocation.call_id.clone(),
        });
        let cancel = self.agent.scope.cancel_token();
        let interceptors = Some(self.agent.scope.interceptors());
        let tool_registry = self.agent.scope.resolve::<dyn ToolRegistry>();
        let tool_executor = effect_guard.clone();
        let session_id = self.agent.session_id;
        let agent_id = self.agent.agent_id;
        Box::pin(async move {
            let started_at = Instant::now();
            let tool_name = invocation.tool.clone();
            let output = if let Some(message) = invalid_arguments {
                ToolOutput::error(message)
            } else {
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
            };
            let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            Self::log_tool_outcome(&tool_name, &output, elapsed_ms);
            output
        })
    }

    async fn finish_parallel(
        &mut self,
        prepared: Vec<PreparedToolCall>,
        outputs: Vec<ToolOutput>,
    ) -> Result<(Vec<ChatMessage>, Vec<ToolProgressSignal>), ProtocolError> {
        let mut results = Vec::with_capacity(prepared.len());
        let mut progress_signals = Vec::new();
        for ((invocation, _tool, _preout, started), raw_output) in prepared.into_iter().zip(outputs)
        {
            if started {
                self.tracker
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
            let final_output = match self
                .agent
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

    fn audit_blocked(&self, invocation: &ToolInvocation, output: &ToolOutput) {
        tracing::warn!(
            tool = %invocation.tool,
            status = ?output.status,
            reason = %Self::compact_preview(&output.content, 180),
            "tool call blocked"
        );
        harness_protocol::audit::record_audit(
            "tool.blocked",
            Some(self.agent.session_id),
            Some(self.agent.agent_id),
            Some(self.agent.scope.id()),
            serde_json::json!({
                "call_id": format!("{:?}", invocation.call_id),
                "tool": invocation.tool,
                "arguments": invocation.arguments,
                "reason": output.content,
                "status": format!("{:?}", output.status),
            }),
        );
    }

    fn log_tool_outcome(tool: &str, output: &ToolOutput, elapsed_ms: u64) {
        let non_zero_exit = output
            .content
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("exit_code:"))
            .map(str::trim)
            .is_some_and(|code| code != "0");

        if output.status != ToolStatus::Success || non_zero_exit {
            tracing::warn!(
                tool = %tool,
                status = ?output.status,
                elapsed_ms,
                detail = %Self::compact_preview(&output.content, 180),
                "tool call failed"
            );
        } else {
            tracing::debug!(
                tool = %tool,
                elapsed_ms,
                bytes = output.content.len(),
                artifact = output.artifact_path.is_some(),
                "tool call finished"
            );
        }
    }

    fn compact_preview(text: &str, max_chars: usize) -> String {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut iter = collapsed.chars();
        let head: String = iter.by_ref().take(max_chars).collect();
        if iter.next().is_some() {
            format!("{head}...")
        } else {
            head
        }
    }
}
