//! Direct multi-turn `ReAct` chat mode driver (`ChatDriver`).

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ImageAttachment, SessionInbox, TurnId, TurnInput,
    TurnOutcome, WorkspaceAccess, WorkspaceView, now_unix_ms,
};
use harness_tools_local::LocalWorkspace;
use tracing::Instrument;

use super::super::driver::SessionDriver;
use super::super::files::extract_image_attachments;
use super::super::runtime::{AppState, SessionRuntime, finish_with_error};
use super::super::types::{
    ChatMessageRecord, MessagePartRecord, ServerSseEvent, SessionStatus, SteerIntent,
    UploadedFileItem,
};

/// Workbench driver for direct multi-turn `ReAct` chat (`mode = "chat"`).
pub(crate) struct ChatDriver;

impl SessionDriver for ChatDriver {
    fn id(&self) -> &'static str {
        "chat"
    }

    fn initial_message_tag(&self) -> &'static str {
        "直接对话"
    }

    fn on_create(
        &self,
        state: AppState,
        rt: Arc<SessionRuntime>,
        _url: String,
        prompt: String,
        defer_start: bool,
    ) {
        if !defer_start {
            spawn_chat_turn(state, &rt, prompt, Vec::new());
        }
    }

    fn on_start(&self, state: AppState, rt: Arc<SessionRuntime>, attachments_notice: String) {
        let snap = rt.read_snapshot();
        let base_prompt = snap
            .messages
            .first()
            .map(|m| m.text.clone())
            .unwrap_or_default();
        let full_prompt = if attachments_notice.is_empty() {
            base_prompt
        } else if base_prompt.trim().is_empty() {
            attachments_notice
        } else {
            format!("{base_prompt}\n\n{attachments_notice}")
        };
        let images = extract_image_attachments(&rt.workspace_dir, &snap.uploads);
        spawn_chat_turn(state, &rt, full_prompt, images);
    }

    fn on_inbox(
        &self,
        state: AppState,
        rt: Arc<SessionRuntime>,
        _intent: SteerIntent,
        _raw_content: String,
        effective_content: String,
        attachments: Vec<UploadedFileItem>,
    ) {
        let images = extract_image_attachments(&rt.workspace_dir, &attachments);
        spawn_chat_turn(state, &rt, effective_content, images);
    }
}

fn spawn_chat_turn(
    state: AppState,
    rt: &Arc<SessionRuntime>,
    prompt: String,
    images: Vec<ImageAttachment>,
) {
    let _ = rt.abort_active_task();
    let cancel = rt.reset_cancel();
    let span = tracing::info_span!("chat_turn", session_id = %rt.public_id);
    let rt_task = Arc::clone(rt);
    let handle = tokio::spawn(
        async move {
            tracing::info!("starting ReAct chat turn");
            let Some(runner) = state.kernel.root_scope().resolve::<dyn AgentRunner>() else {
                rt_task.clear_task_handle();
                finish_with_error(
                    &rt_task,
                    "runner.react plugin is not enabled in current profile",
                );
                return;
            };
            let Ok(child_scope) = state
                .kernel
                .root_scope()
                .fork(format!("web-chat-{}", rt_task.public_id))
            else {
                rt_task.clear_task_handle();
                finish_with_error(&rt_task, "failed to fork kernel scope for chat turn");
                return;
            };
            let _ = child_scope.provide_local::<SessionInbox>(Arc::clone(&rt_task.inbox));
            match LocalWorkspace::new(&rt_task.workspace_dir, WorkspaceAccess::ReadWrite) {
                Ok(ws) => {
                    let _ = child_scope.provide_local::<dyn WorkspaceView>(Arc::new(ws));
                }
                Err(err) => {
                    tracing::warn!(
                        session_id = %rt_task.public_id,
                        path = %rt_task.workspace_dir.display(),
                        error = %err,
                        "failed to initialize isolated chat workspace"
                    );
                }
            }
            let scope_cancel = child_scope.cancel_token();
            rt_task.set_scope_cancel(scope_cancel.clone());

            let agent = AgentContext {
                session_id: rt_task.session_id,
                agent_id: AgentId::new(),
                role: "workbench-assistant".to_owned(),
                scope: child_scope,
            };
            let input = TurnInput {
                turn_id: TurnId::new(),
                prompt,
                images,
                metadata: BTreeMap::new(),
            };

            rt_task.update_snapshot(|s| s.status = SessionStatus::Running);
            rt_task.emit(ServerSseEvent::SessionStatus {
                session_id: rt_task.public_id.clone(),
                status: SessionStatus::Running,
            });

            let result = tokio::select! {
                () = cancel.cancelled() => {
                    scope_cancel.cancel();
                    rt_task.clear_task_handle();
                    tracing::warn!("chat turn cancelled");
                    return;
                }
                res = runner.run_turn(&agent, input) => res,
            };

            rt_task.clear_task_handle();

            finalize_chat_turn(&rt_task, result);
        }
        .instrument(span),
    );
    rt.set_task_handle(handle);
}

fn finalize_chat_turn(
    rt_task: &SessionRuntime,
    result: Result<TurnOutcome, harness_protocol::ProtocolError>,
) {
    match result {
        Ok(outcome) => {
            let final_text = match outcome {
                TurnOutcome::Completed(s)
                | TurnOutcome::Cancelled { partial: s }
                | TurnOutcome::MaxStepsReached { partial: s } => s.final_text,
                _ => String::new(),
            };
            rt_task.update_snapshot(|s| {
                s.status = SessionStatus::Done;
                s.progress = 100;
                if !final_text.is_empty()
                    && s.messages
                        .last()
                        .is_none_or(|m| m.role != "assistant" || m.text.is_empty())
                {
                    s.messages.push(ChatMessageRecord {
                        id: format!("a-{}", now_unix_ms()),
                        role: "assistant".to_owned(),
                        tag: None,
                        text: final_text.clone(),
                        reasoning: None,
                        reasoning_duration: None,
                        tools: Vec::new(),
                        parts: vec![MessagePartRecord::Text {
                            text: final_text.clone(),
                        }],
                        attachments: Vec::new(),
                        created_at_ms: now_unix_ms(),
                    });
                }
            });
            rt_task.emit(ServerSseEvent::SessionStatus {
                session_id: rt_task.public_id.clone(),
                status: SessionStatus::Done,
            });
        }
        Err(err) => finish_with_error(rt_task, &err.to_string()),
    }
}
