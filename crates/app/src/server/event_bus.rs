//! Kernel `EventBus` to per-session SSE stream bridge and message/tool aggregation.

use std::sync::Arc;

use harness_kernel::{BusRecvError, Kernel};
use harness_protocol::{
    EventEnvelope, HarnessEvent, MessageRole, ModelDelta, SessionId, ToolRegistry, ToolStatus,
    now_unix_ms,
};

use super::driver::ModeRegistry;
use super::runtime::{AppState, SessionRuntime, time_label};
use super::types::{
    AuditItem, ChatMessageRecord, MessagePartRecord, ServerSseEvent, ToolCallItem, WorkbenchSession,
};

pub(crate) fn spawn_event_bus_bridge(state: AppState) {
    let mut rx = state.kernel.root_scope().bus().subscribe::<EventEnvelope>();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(envelope) => {
                    let runtime = resolve_target_session(&state, envelope.session_id);
                    let Some(rt) = runtime else {
                        continue;
                    };
                    forward_envelope_to_session(&state.kernel, &state.modes, &rt, &envelope);
                }
                Err(BusRecvError::Lagged { skipped }) => {
                    tracing::warn!(skipped, "event bus bridge lagged behind kernel events");
                }
                Err(_) => break,
            }
        }
    });
}

pub(crate) fn resolve_target_session(
    state: &AppState,
    session_id: Option<SessionId>,
) -> Option<Arc<SessionRuntime>> {
    let sessions = state
        .sessions
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(sid) = session_id {
        let map = state
            .by_session_id
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(public_id) = map.get(&sid)
            && let Some(rt) = sessions.get(public_id)
        {
            return Some(Arc::clone(rt));
        }
    }
    // Child workers spawned inside BlackboardOrchestrator use ephemeral SessionIds;
    // route their live streaming deltas & tool events to the currently active Solve session.
    let active_solve = state
        .active_solve_session
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()?;
    sessions.get(&active_solve).cloned()
}

fn forward_envelope_to_session(
    kernel: &Kernel,
    modes: &ModeRegistry,
    rt: &SessionRuntime,
    envelope: &EventEnvelope,
) {
    let public_id = rt.public_id.clone();
    match &envelope.payload {
        HarnessEvent::ModelDelta { turn_id, delta, .. } => {
            let msg_id = format!("msg-{turn_id}");
            match delta {
                ModelDelta::ContentText { text } => {
                    rt.update_snapshot(|s| append_delta(s, &msg_id, text, false));
                    rt.emit(ServerSseEvent::TokenDelta {
                        session_id: public_id,
                        message_id: msg_id,
                        delta: text.clone(),
                        channel: "text",
                    });
                }
                ModelDelta::ReasoningText { text } => {
                    rt.update_snapshot(|s| append_delta(s, &msg_id, text, true));
                    rt.emit(ServerSseEvent::TokenDelta {
                        session_id: public_id,
                        message_id: msg_id,
                        delta: text.clone(),
                        channel: "reasoning",
                    });
                }
                _ => {}
            }
        }
        HarnessEvent::ToolCallStarted {
            call_id,
            tool,
            arguments,
        } => handle_tool_call_started(kernel, rt, envelope, call_id, tool, arguments),
        HarnessEvent::ToolOutputChunk { call_id, chunk, .. } => {
            let call_id_str = call_id.to_string();
            let msg_id = find_msg_id_for_call(rt, &call_id_str)
                .unwrap_or_else(|| latest_assistant_msg_id(rt));
            let mut updated_tool: Option<ToolCallItem> = None;
            rt.update_snapshot(|s| {
                if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
                    && let Some(tool) = msg.tools.iter_mut().find(|t| t.id == call_id_str)
                {
                    let out = tool.output.get_or_insert_with(String::new);
                    out.push_str(chunk);
                    updated_tool = Some(tool.clone());
                }
            });
            if let Some(tool) = updated_tool {
                rt.emit(ServerSseEvent::ToolLifecycle {
                    session_id: public_id,
                    message_id: msg_id,
                    tool,
                });
            }
        }
        HarnessEvent::ToolCallFinished {
            call_id,
            status,
            artifact_path,
        } => handle_tool_call_finished(rt, call_id, *status, artifact_path.as_ref()),
        HarnessEvent::MessageRecorded { message, .. } => {
            handle_message_recorded(modes, rt, message);
        }
        HarnessEvent::TurnFinished { turn_id, summary } => {
            let msg_id = format!("msg-{turn_id}");
            rt.update_snapshot(|s| {
                if !s.messages.iter().any(|m| m.id == msg_id) && !summary.final_text.is_empty() {
                    s.messages.push(ChatMessageRecord {
                        id: msg_id.clone(),
                        role: "assistant".to_owned(),
                        tag: None,
                        text: summary.final_text.clone(),
                        reasoning: None,
                        reasoning_duration: None,
                        tools: Vec::new(),
                        parts: vec![MessagePartRecord::Text {
                            text: summary.final_text.clone(),
                        }],
                        attachments: Vec::new(),
                        created_at_ms: now_unix_ms(),
                    });
                }
                s.step = s.step.saturating_add(1);
            });
            if !summary.final_text.is_empty() {
                let mode_id = rt.read_snapshot().mode.as_driver_id();
                if let Some(driver) = modes.get(mode_id) {
                    driver.on_output_text(rt, &summary.final_text, "assistant");
                }
            }
            push_audit(
                rt,
                "TurnFinished",
                format!(
                    "steps={} tokens={}",
                    summary.steps_executed, summary.usage.completion_tokens
                ),
            );
        }
        _ => {}
    }
}

fn summarize_tool_args(tool: &str, args: &serde_json::Value) -> String {
    let raw = if let Some(obj) = args.as_object() {
        obj.get("flag")
            .or_else(|| obj.get("program"))
            .or_else(|| obj.get("command"))
            .or_else(|| obj.get("cmd"))
            .or_else(|| obj.get("script"))
            .or_else(|| obj.get("url"))
            .or_else(|| obj.get("path"))
            .or_else(|| obj.get("file_path"))
            .or_else(|| obj.get("query"))
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || {
                    obj.iter()
                        .filter(|(k, _)| k.as_str() != "args")
                        .take(2)
                        .map(|(k, v)| match v {
                            serde_json::Value::String(s) => format!("{k}={s}"),
                            other => format!("{k}={other}"),
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                },
                |s| {
                    if let Some(method) = obj.get("method").and_then(serde_json::Value::as_str) {
                        format!("{method} {s}")
                    } else {
                        s.to_owned()
                    }
                },
            )
    } else {
        String::new()
    };
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return tool.to_owned();
    }
    let truncated: String = single_line.chars().take(88).collect();
    if single_line.chars().count() > 88 {
        format!("{truncated}…")
    } else {
        truncated
    }
}

fn find_msg_id_for_call(rt: &SessionRuntime, call_id: &str) -> Option<String> {
    let guard = rt
        .snapshot
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .messages
        .iter()
        .rev()
        .find(|m| m.tools.iter().any(|t| t.id == call_id))
        .map(|m| m.id.clone())
}

fn latest_assistant_msg_id(rt: &SessionRuntime) -> String {
    let guard = rt
        .snapshot
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map_or_else(|| format!("msg-{}", now_unix_ms()), |m| m.id.clone())
}

fn append_delta(sess: &mut WorkbenchSession, msg_id: &str, delta: &str, is_reasoning: bool) {
    if let Some(msg) = sess.messages.iter_mut().find(|m| m.id == msg_id) {
        if is_reasoning {
            msg.reasoning
                .get_or_insert_with(String::new)
                .push_str(delta);
            if let Some(MessagePartRecord::Reasoning { text }) = msg.parts.last_mut() {
                text.push_str(delta);
            } else if !delta.is_empty() {
                msg.parts.push(MessagePartRecord::Reasoning {
                    text: delta.to_owned(),
                });
            }
        } else {
            msg.text.push_str(delta);
            if let Some(MessagePartRecord::Text { text }) = msg.parts.last_mut() {
                text.push_str(delta);
            } else if !delta.is_empty() {
                msg.parts.push(MessagePartRecord::Text {
                    text: delta.to_owned(),
                });
            }
        }
    } else {
        let parts = if delta.is_empty() {
            Vec::new()
        } else if is_reasoning {
            vec![MessagePartRecord::Reasoning {
                text: delta.to_owned(),
            }]
        } else {
            vec![MessagePartRecord::Text {
                text: delta.to_owned(),
            }]
        };
        sess.messages.push(ChatMessageRecord {
            id: msg_id.to_owned(),
            role: "assistant".to_owned(),
            tag: None,
            text: if is_reasoning {
                String::new()
            } else {
                delta.to_owned()
            },
            reasoning: if is_reasoning {
                Some(delta.to_owned())
            } else {
                None
            },
            reasoning_duration: None,
            tools: Vec::new(),
            parts,
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        });
    }
}

fn upsert_tool(sess: &mut WorkbenchSession, msg_id: &str, item: ToolCallItem) {
    let call_id = item.id.clone();
    if let Some(msg) = sess.messages.iter_mut().find(|m| m.id == msg_id) {
        if let Some(existing) = msg.tools.iter_mut().find(|t| t.id == call_id) {
            *existing = item;
        } else {
            msg.tools.push(item);
            msg.parts.push(MessagePartRecord::Tool { call_id });
        }
    } else {
        sess.messages.push(ChatMessageRecord {
            id: msg_id.to_owned(),
            role: "assistant".to_owned(),
            tag: None,
            text: String::new(),
            reasoning: None,
            reasoning_duration: None,
            tools: vec![item],
            parts: vec![MessagePartRecord::Tool { call_id }],
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        });
    }
}

pub(crate) fn push_audit(rt: &SessionRuntime, event: &str, detail: String) {
    let entry = AuditItem {
        time: time_label(),
        event: event.to_owned(),
        detail,
    };
    rt.update_snapshot(|s| s.audit.insert(0, entry.clone()));
    rt.emit(ServerSseEvent::AuditEvent {
        session_id: rt.public_id.clone(),
        entry,
    });
}

fn handle_tool_call_started(
    kernel: &Kernel,
    rt: &SessionRuntime,
    envelope: &EventEnvelope,
    call_id: &harness_protocol::ToolCallId,
    tool: &str,
    arguments: &serde_json::Value,
) {
    let public_id = rt.public_id.clone();
    let msg_id = latest_assistant_msg_id(rt);
    let summary = summarize_tool_args(tool, arguments);
    let effect = kernel
        .root_scope()
        .resolve::<dyn ToolRegistry>()
        .and_then(|reg| reg.specs().into_iter().find(|spec| spec.name == tool))
        .map_or_else(
            || "Tool".to_owned(),
            |spec| format!("{:?}", spec.mutability),
        );
    tracing::debug!(
        session_id = %public_id,
        tool = %tool,
        call_id = %call_id,
        effect = %effect,
        summary = %summary,
        "tool call started"
    );
    let item = ToolCallItem {
        id: call_id.to_string(),
        name: tool.to_owned(),
        effect,
        summary,
        args_json: Some(arguments.to_string()),
        output: None,
        artifact_path: None,
        status: "running".to_owned(),
        started_at_ms: Some(now_unix_ms()),
        finished_at_ms: None,
        agent_id: envelope.agent_id.map(|id| id.to_string()),
    };
    rt.update_snapshot(|s| {
        if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
            && !msg.text.is_empty()
            && !msg.text.ends_with('\n')
        {
            msg.text.push_str("\n\n");
        }
        upsert_tool(s, &msg_id, item.clone());
    });
    rt.emit(ServerSseEvent::ToolLifecycle {
        session_id: public_id,
        message_id: msg_id,
        tool: item,
    });
    push_audit(rt, "ToolCallStarted", format!("{tool} ({call_id})"));
}

fn handle_tool_call_finished(
    rt: &SessionRuntime,
    call_id: &harness_protocol::ToolCallId,
    status: ToolStatus,
    artifact_path: Option<&String>,
) {
    let call_id_str = call_id.to_string();
    let msg_id =
        find_msg_id_for_call(rt, &call_id_str).unwrap_or_else(|| latest_assistant_msg_id(rt));
    let status_str = match status {
        ToolStatus::Success => "done",
        _ => "error",
    };
    let mut updated_tool: Option<ToolCallItem> = None;
    rt.update_snapshot(|s| {
        if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
            && let Some(tool) = msg.tools.iter_mut().find(|t| t.id == call_id_str)
        {
            status_str.clone_into(&mut tool.status);
            tool.finished_at_ms = Some(now_unix_ms());
            if let Some(path) = artifact_path {
                tool.artifact_path = Some(path.clone());
            }
            updated_tool = Some(tool.clone());
        }
    });
    if let Some(tool) = updated_tool {
        rt.emit(ServerSseEvent::ToolLifecycle {
            session_id: rt.public_id.clone(),
            message_id: msg_id,
            tool,
        });
    }
    push_audit(rt, "ToolCallFinished", format!("{call_id} -> {status_str}"));
}

fn handle_message_recorded(
    modes: &ModeRegistry,
    rt: &SessionRuntime,
    message: &harness_protocol::ChatMessage,
) {
    if message.role != MessageRole::Tool {
        return;
    }
    let Some(call_id) = &message.tool_call_id else {
        return;
    };
    let call_id_str = call_id.to_string();
    if let Some(msg_id) = find_msg_id_for_call(rt, &call_id_str) {
        let mut updated_tool: Option<ToolCallItem> = None;
        rt.update_snapshot(|s| {
            if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
                && let Some(tool) = msg.tools.iter_mut().find(|t| t.id == call_id_str)
            {
                if !message.content.is_empty() {
                    tool.output = Some(message.content.clone());
                }
                if tool.artifact_path.is_none()
                    && let Some(path) = &message.artifact_path
                {
                    tool.artifact_path = Some(path.display().to_string());
                }
                updated_tool = Some(tool.clone());
            }
        });
        if let Some(tool) = updated_tool {
            rt.emit(ServerSseEvent::ToolLifecycle {
                session_id: rt.public_id.clone(),
                message_id: msg_id,
                tool,
            });
        }
    }
    if !message.content.is_empty() {
        let src_label = format!("tool:{call_id_str}");
        let mode_id = rt.read_snapshot().mode.as_driver_id();
        if let Some(driver) = modes.get(mode_id) {
            driver.on_output_text(rt, &message.content, &src_label);
        }
    }
}
