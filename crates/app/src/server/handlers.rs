//! Generic session lifecycle HTTP & SSE handlers delegating execution to [`ModeRegistry`].

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use harness_protocol::{
    ControlMessage, ControlPriority, ControlSource, SessionId, SessionInbox, now_unix_ms,
};
use tokio::sync::broadcast;
use tokio_stream::Stream;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_util::sync::CancellationToken;

use super::driver::{SessionHandle, WorkbenchContext};
use super::event_bus::push_audit;
use super::files::format_attachments_notice;
use super::runtime::{AppState, SessionRuntime, time_label};
use super::types::{
    AuditItem, BoardSnapshot, ChatMessageRecord, ControlRequest, CoreSseEvent,
    CreateSessionRequest, FactItem, InboxItem, InboxRequest, SessionStatus, SteerIntent,
    ToolCallItem, WorkbenchSession,
};

pub(crate) async fn list_sessions(State(state): State<AppState>) -> Json<Vec<WorkbenchSession>> {
    let sessions = state
        .sessions
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out: Vec<WorkbenchSession> = sessions.values().map(|rt| rt.read_snapshot()).collect();
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Json(out)
}

pub(crate) async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Json<WorkbenchSession> {
    let session_id = SessionId::new();
    let public_id = session_id.to_string();
    let prompt = req.prompt.trim().to_owned();
    let url = req.url.trim().to_owned();
    let driver = state.modes.get(req.mode.as_driver_id());
    let initial_tag = driver
        .as_ref()
        .map_or("会话", |d| d.initial_message_tag())
        .to_owned();
    let initial = build_initial_session(&public_id, req.mode, &prompt, &url, initial_tag);

    let (tx, _rx) = broadcast::channel(256);
    let session_dir = state.state_dir.join(&public_id);
    let session_path = session_dir.join("session.json");
    let workspace_dir = session_dir.join("workspace");
    let _ = std::fs::create_dir_all(&workspace_dir);
    SessionRuntime::persist_snapshot_locked(&session_path, &initial);
    let rt = Arc::new(SessionRuntime {
        session_id,
        public_id: public_id.clone(),
        session_path,
        workspace_dir,
        snapshot: RwLock::new(initial.clone()),
        inbox: Arc::new(SessionInbox::default()),
        tx,
        cancel: RwLock::new(CancellationToken::new()),
        task_handle: RwLock::new(None),
        active_scope_cancel: RwLock::new(None),
    });

    {
        let mut sessions = state
            .sessions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.insert(public_id.clone(), Arc::clone(&rt));
    }
    {
        let mut idx = state
            .by_session_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        idx.insert(session_id, public_id);
    }

    if let Some(drv) = driver {
        let ctx = WorkbenchContext::new(state);
        let handle = SessionHandle::new(rt);
        drv.on_create(ctx, handle, url, prompt, req.defer_start);
    }

    Json(initial)
}

pub(crate) async fn delete_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    let removed = {
        let mut sessions = state
            .sessions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.remove(&id)
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let mode_id = removed.read_snapshot().mode.as_driver_id().to_owned();
    let _ = removed.abort_active_task();
    if let Some(driver) = state.modes.get(&mode_id) {
        let ctx = WorkbenchContext::new(state.clone());
        driver.on_deactivate(&ctx, &id);
    }
    {
        let mut idx = state
            .by_session_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        idx.remove(&removed.session_id);
    }

    let dir = state.state_dir.join(&id);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }

    tracing::info!(session_id = %id, "deleted workbench session and persisted artifacts");
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn stream_session_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let rx = rt.tx.subscribe();
    let live_stream = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(evt) => {
            let payload = serde_json::to_string(&evt).unwrap_or_default();
            Some(Ok::<Event, Infallible>(Event::default().data(payload)))
        }
        Err(_) => None,
    });

    Ok(Sse::new(live_stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    ))
}

pub(crate) async fn post_session_inbox(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<InboxRequest>,
) -> Result<StatusCode, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let priority = match req.intent {
        SteerIntent::Dispatch => ControlPriority::High,
        SteerIntent::Hint | SteerIntent::Progress => ControlPriority::Normal,
    };
    let effective_content = if req.attachments.is_empty() {
        req.content.clone()
    } else {
        let notice = format_attachments_notice(&req.attachments);
        if req.content.trim().is_empty() {
            notice
        } else {
            format!("{}\n\n{notice}", req.content)
        }
    };
    let msg = ControlMessage::new(
        ControlSource::User,
        priority,
        effective_content.clone(),
        now_unix_ms(),
    );
    rt.inbox.enqueue(msg);

    tracing::info!(
        session_id = %id,
        intent = ?req.intent,
        attachments = req.attachments.len(),
        "enqueued session inbox steering"
    );
    let item = InboxItem {
        id: format!("inb-{}", now_unix_ms()),
        text: req.content.clone(),
        intent: req.intent,
        consumed: false,
    };
    let tag = match req.intent {
        SteerIntent::Hint => "线索注入 · SessionInbox",
        SteerIntent::Dispatch => "派发步骤 · Dispatch",
        SteerIntent::Progress => "询问进度",
    };
    rt.update_snapshot(|s| {
        s.inbox.insert(0, item.clone());
        s.messages.push(ChatMessageRecord::user(
            format!("u-{}", now_unix_ms()),
            Some(tag.to_owned()),
            req.content.clone(),
            req.attachments.clone(),
        ));
    });
    rt.emit(CoreSseEvent::InboxAck {
        session_id: rt.public_id.clone(),
        item,
    });
    push_audit(
        &rt,
        "InboxEnqueued",
        format!("{:?}: {}", req.intent, req.content),
    );

    let mode_id = rt.read_snapshot().mode.as_driver_id().to_owned();
    if let Some(driver) = state.modes.get(&mode_id) {
        let ctx = WorkbenchContext::new(state);
        let handle = SessionHandle::new(rt);
        driver.on_inbox(
            ctx,
            handle,
            req.intent,
            req.content,
            effective_content,
            req.attachments,
        );
    }

    Ok(StatusCode::ACCEPTED)
}

pub(crate) async fn control_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ControlRequest>,
) -> Result<StatusCode, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let mode_id = rt.read_snapshot().mode.as_driver_id().to_owned();
    let driver = state.modes.get(&mode_id);
    tracing::info!(session_id = %id, action = %req.action, "received session control action");
    match req.action.as_str() {
        "pause" => {
            rt.current_cancel().cancel();
            if let Some(drv) = &driver {
                let ctx = WorkbenchContext::new(state.clone());
                drv.on_deactivate(&ctx, &rt.public_id);
            }
            rt.update_snapshot(|s| s.status = SessionStatus::Paused);
            rt.emit(CoreSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Paused,
            });
            push_audit(&rt, "Control", req.action);
            Ok(StatusCode::OK)
        }
        "stop" | "abort" => {
            force_stop_session(&state, &rt, driver.as_deref());
            Ok(StatusCode::OK)
        }
        "start" => {
            let snap = rt.read_snapshot();
            let notice = format_attachments_notice(&snap.uploads);
            if !snap.uploads.is_empty() {
                rt.update_snapshot(|s| {
                    if let Some(first) = s.messages.first_mut() {
                        first.attachments.clone_from(&s.uploads);
                    }
                });
            }
            if let Some(drv) = driver {
                let ctx = WorkbenchContext::new(state);
                let handle = SessionHandle::new(Arc::clone(&rt));
                drv.on_start(ctx, handle, notice);
            }
            push_audit(&rt, "Control", "start".to_owned());
            Ok(StatusCode::OK)
        }
        "resume" => {
            let _ = rt.reset_cancel();
            rt.update_snapshot(|s| s.status = SessionStatus::Running);
            rt.emit(CoreSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Running,
            });
            if let Some(drv) = driver {
                let ctx = WorkbenchContext::new(state);
                let handle = SessionHandle::new(Arc::clone(&rt));
                drv.on_resume(ctx, handle);
            }
            push_audit(&rt, "Control", req.action);
            Ok(StatusCode::OK)
        }
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

fn build_initial_session(
    public_id: &str,
    mode: super::types::SessionMode,
    prompt: &str,
    url: &str,
    initial_tag: String,
) -> WorkbenchSession {
    let title = if prompt.chars().count() > 24 {
        let prefix: String = prompt.chars().take(24).collect();
        format!("{prefix}…")
    } else if prompt.is_empty() {
        if url.is_empty() {
            "新会话".to_owned()
        } else {
            url.to_owned()
        }
    } else {
        prompt.to_owned()
    };

    let mut initial_facts = Vec::new();
    if !url.is_empty() {
        initial_facts.push(FactItem {
            key: "target.url".to_owned(),
            val: url.to_owned(),
            source: "seed".to_owned(),
            evidence: Vec::new(),
            from_intent: None,
            from_facts: Vec::new(),
            status: "active".to_owned(),
            retired_reason: None,
            superseded_by: None,
            tags: vec!["seed".to_owned()],
            created_at_ms: now_unix_ms(),
        });
    }

    let mode_detail = mode.as_driver_id().to_owned();
    WorkbenchSession {
        id: public_id.to_owned(),
        title,
        mode,
        status: SessionStatus::Running,
        url: url.to_owned(),
        step: 0,
        progress: 0,
        context_pct: 0,
        updated_at: time_label(),
        messages: vec![ChatMessageRecord::user(
            format!("u-{}", now_unix_ms()),
            Some(initial_tag),
            if prompt.is_empty() {
                url.to_owned()
            } else {
                prompt.to_owned()
            },
            Vec::new(),
        )],
        board: BoardSnapshot {
            facts: initial_facts,
            lanes: Vec::new(),
            intents: Vec::new(),
            origin: if url.is_empty() {
                prompt.to_owned()
            } else {
                format!("Target URL: {url}\n\n{prompt}")
            },
            goal: if prompt.is_empty() {
                url.to_owned()
            } else {
                prompt.to_owned()
            },
            revision: 0,
            intent_nodes: Vec::new(),
            hints: Vec::new(),
            completion: None,
        },
        plan: Vec::new(),
        jobs: Vec::new(),
        inbox: Vec::new(),
        audit: vec![AuditItem {
            time: time_label(),
            event: "SessionCreated".to_owned(),
            detail: format!("mode={mode_detail}"),
        }],
        uploads: Vec::new(),
        mode_state: serde_json::Value::Null,
        extra: BTreeMap::new(),
    }
}

fn force_stop_session(
    state: &AppState,
    rt: &SessionRuntime,
    driver: Option<&dyn super::driver::SessionDriver>,
) {
    let aborted = rt.abort_active_task();
    if let Some(drv) = driver {
        let ctx = WorkbenchContext::new(state.clone());
        drv.on_deactivate(&ctx, &rt.public_id);
    }
    let mut stopped_tools: Vec<(String, ToolCallItem)> = Vec::new();
    let stop_msg_id = format!("stop-{}", now_unix_ms());
    let stop_notice = "任务已被用户强制终止。".to_owned();
    rt.update_snapshot(|s| {
        s.status = SessionStatus::Stopped;
        for msg in &mut s.messages {
            for tool in &mut msg.tools {
                if tool.status == "running" {
                    "error".clone_into(&mut tool.status);
                    tool.finished_at_ms = Some(now_unix_ms());
                    if tool.output.as_deref().unwrap_or("").is_empty() {
                        tool.output = Some("任务已被用户强制终止。".to_owned());
                    }
                    stopped_tools.push((msg.id.clone(), tool.clone()));
                }
            }
        }
        for job in &mut s.jobs {
            if job.status == "running" {
                "failed".clone_into(&mut job.status);
            }
        }
        s.messages.push(ChatMessageRecord::assistant_text(
            stop_msg_id.clone(),
            Some("已终止".to_owned()),
            stop_notice.clone(),
        ));
    });
    for (message_id, tool) in stopped_tools {
        rt.emit(CoreSseEvent::ToolLifecycle {
            session_id: rt.public_id.clone(),
            message_id,
            tool,
        });
    }
    rt.emit(CoreSseEvent::TokenDelta {
        session_id: rt.public_id.clone(),
        message_id: stop_msg_id,
        delta: stop_notice,
        channel: "text",
    });
    rt.emit(CoreSseEvent::SessionStatus {
        session_id: rt.public_id.clone(),
        status: SessionStatus::Stopped,
    });
    tracing::warn!(
        session_id = %rt.public_id,
        aborted_task = aborted,
        "session force-stopped by user"
    );
    push_audit(rt, "ForceStopped", format!("aborted_task={aborted}"));
}
