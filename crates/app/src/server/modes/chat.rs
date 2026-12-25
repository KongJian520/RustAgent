//! Direct multi-turn `ReAct` chat mode driver (`ChatDriver`).

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ImageAttachment, SessionInbox, TurnId, TurnInput,
    TurnOutcome, WorkspaceAccess, WorkspaceView, now_unix_ms,
};
use harness_tools_local::LocalWorkspace;
use tracing::Instrument;

use super::super::driver::{SessionDriver, SessionHandle, WorkbenchContext};
use super::super::files::extract_image_attachments;
use super::super::types::{
    ChatMessageRecord, ChatRole, CoreSseEvent, SessionStatus, SteerIntent, UploadedFileItem,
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
        ctx: WorkbenchContext,
        session: SessionHandle,
        _url: String,
        prompt: String,
        defer_start: bool,
    ) {
        if !defer_start {
            spawn_chat_turn(ctx, &session, prompt, Vec::new());
        }
    }

    fn on_start(&self, ctx: WorkbenchContext, session: SessionHandle, attachments_notice: String) {
        let snap = session.read_snapshot();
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
        let images = extract_image_attachments(session.workspace_dir(), &snap.uploads);
        spawn_chat_turn(ctx, &session, full_prompt, images);
    }

    fn on_inbox(
        &self,
        ctx: WorkbenchContext,
        session: SessionHandle,
        _intent: SteerIntent,
        _raw_content: String,
        effective_content: String,
        attachments: Vec<UploadedFileItem>,
    ) {
        let images = extract_image_attachments(session.workspace_dir(), &attachments);
        spawn_chat_turn(ctx, &session, effective_content, images);
    }
}

fn spawn_chat_turn(
    ctx: WorkbenchContext,
    session: &SessionHandle,
    prompt: String,
    images: Vec<ImageAttachment>,
) {
    let _ = session.abort_active_task();
    let cancel = session.reset_cancel();
    let span = tracing::info_span!("chat_turn", session_id = %session.public_id());
    let session_task = session.clone();
    let handle = tokio::spawn(
        async move {
            tracing::info!("starting ReAct chat turn");
            let Some(runner) = ctx.root_scope().resolve::<dyn AgentRunner>() else {
                session_task.clear_task_handle();
                session_task
                    .finish_with_error("runner.react plugin is not enabled in current profile");
                return;
            };
            let Ok(child_scope) = ctx
                .root_scope()
                .fork(format!("web-chat-{}", session_task.public_id()))
            else {
                session_task.clear_task_handle();
                session_task.finish_with_error("failed to fork kernel scope for chat turn");
                return;
            };
            let _ = child_scope.provide_local::<SessionInbox>(session_task.inbox());
            match LocalWorkspace::new(session_task.workspace_dir(), WorkspaceAccess::ReadWrite) {
                Ok(ws) => {
                    let _ = child_scope.provide_local::<dyn WorkspaceView>(Arc::new(ws));
                }
                Err(err) => {
                    tracing::warn!(
                        session_id = %session_task.public_id(),
                        path = %session_task.workspace_dir().display(),
                        error = %err,
                        "failed to initialize isolated chat workspace"
                    );
                }
            }
            let scope_cancel = child_scope.cancel_token();
            session_task.set_scope_cancel(scope_cancel.clone());

            let agent = AgentContext {
                session_id: session_task.session_id(),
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

            session_task.update_snapshot(|s| s.status = SessionStatus::Running);
            session_task.emit(CoreSseEvent::SessionStatus {
                session_id: session_task.public_id().to_owned(),
                status: SessionStatus::Running,
            });

            let result = tokio::select! {
                () = cancel.cancelled() => {
                    scope_cancel.cancel();
                    session_task.clear_task_handle();
                    tracing::warn!("chat turn cancelled");
                    return;
                }
                res = runner.run_turn(&agent, input) => res,
            };

            session_task.clear_task_handle();

            finalize_chat_turn(&session_task, result);
        }
        .instrument(span),
    );
    session.set_task_handle(handle);
}

fn finalize_chat_turn(
    session_task: &SessionHandle,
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
            session_task.update_snapshot(|s| {
                s.status = SessionStatus::Done;
                s.progress = 100;
                if !final_text.is_empty()
                    && s.messages
                        .last()
                        .is_none_or(|m| m.role != ChatRole::Assistant || m.text.is_empty())
                {
                    s.messages.push(ChatMessageRecord::assistant_text(
                        format!("a-{}", now_unix_ms()),
                        None,
                        final_text.clone(),
                    ));
                }
            });
            session_task.emit(CoreSseEvent::SessionStatus {
                session_id: session_task.public_id().to_owned(),
                status: SessionStatus::Done,
            });
        }
        Err(err) => session_task.finish_with_error(&err.to_string()),
    }
}
