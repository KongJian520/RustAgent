//! Generic session lifecycle HTTP & SSE handlers delegating execution to [`ModeRegistry`].

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use harness_protocol::{now_unix_ms, ControlMessage, ControlPriority, ControlSource, SessionId};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::Stream;

use super::driver::{SessionHandle, WorkbenchContext};
use super::event_bus::push_audit;
use super::event_stream::{EventStreamHub, SequencedEvent, SubscribeOutcome};
use super::files::format_attachments_notice;
use super::runtime::{time_label, AppState, SessionRuntime};
use super::types::{
    AuditItem, BoardSnapshot, ChatMessageRecord, ControlRequest, CoreSseEvent,
    CreateSessionRequest, FactItem, FactStatusView, InboxItem, InboxRequest, JobItemStatus,
    SessionStatus, SteerIntent, ToolCallItem, ToolCallStatus, WorkbenchSession,
};

pub(crate) async fn list_sessions(State(state): State<AppState>) -> Json<Vec<WorkbenchSession>> {
    Json(state.list_snapshots())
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

    let session_dir = state.state_dir.join(&public_id);
    let session_path = session_dir.join("session.json");
    let workspace_dir = session_dir.join("workspace");
    let _ = tokio::fs::create_dir_all(&workspace_dir).await;
    {
        let path_for_io = session_path.clone();
        let snap_for_io = initial.clone();
        let _ = tokio::task::spawn_blocking(move || {
            SessionRuntime::persist_snapshot(&path_for_io, &snap_for_io);
        })
        .await;
    }
    let rt = Arc::new(SessionRuntime::new(
        session_id,
        public_id,
        session_path,
        workspace_dir,
        initial.clone(),
        Arc::clone(&state.events),
    ));

    state.insert_session(Arc::clone(&rt));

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
    let removed = state.remove_session(&id).ok_or(StatusCode::NOT_FOUND)?;

    let mode_id = removed.read_snapshot().mode.as_driver_id().to_owned();
    let _ = removed.abort_active_task();
    if let Some(driver) = state.modes.get(&mode_id) {
        let ctx = WorkbenchContext::new(state.clone());
        driver.on_deactivate(&ctx, &id);
    }

    let dir = state.state_dir.join(&id);
    removed.tombstone_and_remove_dir(dir).await;

    tracing::info!(session_id = %id, "deleted workbench session and persisted artifacts");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct EventStreamQuery {
    #[serde(default)]
    pub(crate) after_seq: Option<u64>,
}

fn parse_after_seq(headers: &HeaderMap, query: &EventStreamQuery) -> Option<u64> {
    headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or(query.after_seq)
}

fn encode_sequenced_event(item: &SequencedEvent) -> Event {
    let payload = serde_json::to_string(&item.event).unwrap_or_default();
    Event::default().id(item.seq.to_string()).data(payload)
}

fn encode_ready_event(latest_seq: u64) -> Event {
    let payload = serde_json::json!({ "latest_seq": latest_seq }).to_string();
    Event::default()
        .event("ready")
        .id(latest_seq.to_string())
        .data(payload)
}

fn encode_resync_event(latest_seq: u64, reason: &str, skipped: Option<u64>) -> Event {
    let payload = match skipped {
        Some(count) => serde_json::json!({
            "reason": reason,
            "skipped": count,
            "latest_seq": latest_seq,
        }),
        None => serde_json::json!({
            "reason": reason,
            "latest_seq": latest_seq,
        }),
    }
    .to_string();
    Event::default()
        .event("resync")
        .id(latest_seq.to_string())
        .data(payload)
}

fn matches_session_filter(item: &SequencedEvent, session_filter: Option<&str>) -> bool {
    session_filter.is_none_or(|target| item.event.session_id() == Some(target))
}

fn build_sse_stream(
    hub: Arc<EventStreamHub>,
    after_seq: Option<u64>,
    session_filter: Option<String>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let outcome = hub.subscribe(after_seq);
    let (out_tx, out_rx) = mpsc::channel::<Result<Event, Infallible>>(256);

    tokio::spawn(async move {
        let (mut last_sent_seq, mut rx) = match outcome {
            SubscribeOutcome::Ready { current_seq, rx } => {
                if out_tx
                    .send(Ok(encode_ready_event(current_seq)))
                    .await
                    .is_err()
                {
                    return;
                }
                (current_seq, rx)
            }
            SubscribeOutcome::Replay {
                current_seq,
                replay,
                rx,
            } => {
                let mut cursor = after_seq.unwrap_or(0);
                for item in replay {
                    cursor = cursor.max(item.seq);
                    if !matches_session_filter(&item, session_filter.as_deref()) {
                        continue;
                    }
                    if out_tx
                        .send(Ok(encode_sequenced_event(&item)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                let synced_seq = cursor.max(current_seq);
                if out_tx
                    .send(Ok(encode_ready_event(synced_seq)))
                    .await
                    .is_err()
                {
                    return;
                }
                (synced_seq, rx)
            }
            SubscribeOutcome::Resync {
                current_seq,
                reason,
                rx,
            } => {
                if out_tx
                    .send(Ok(encode_resync_event(current_seq, reason, None)))
                    .await
                    .is_err()
                {
                    return;
                }
                (current_seq, rx)
            }
        };

        loop {
            tokio::select! {
                biased;
                () = out_tx.closed() => break,
                recv = rx.recv() => match recv {
                    Ok(item) => {
                        if item.seq <= last_sent_seq {
                            continue;
                        }
                        last_sent_seq = item.seq;
                        if !matches_session_filter(&item, session_filter.as_deref()) {
                            continue;
                        }
                        if out_tx.send(Ok(encode_sequenced_event(&item))).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        let latest = hub.latest_seq();
                        last_sent_seq = last_sent_seq.max(latest);
                        if out_tx
                            .send(Ok(encode_resync_event(latest, "lagged", Some(skipped))))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    Sse::new(ReceiverStream::new(out_rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    )
}

#[allow(clippy::needless_pass_by_value)] // Axum extracts HeaderMap by value
pub(crate) async fn stream_global_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventStreamQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let after_seq = parse_after_seq(&headers, &query);
    build_sse_stream(Arc::clone(&state.events), after_seq, None)
}

#[allow(clippy::needless_pass_by_value)] // Axum extracts HeaderMap by value
pub(crate) async fn stream_session_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<EventStreamQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let _ = state.get_session(&id).ok_or(StatusCode::NOT_FOUND)?;
    let after_seq = parse_after_seq(&headers, &query);
    Ok(build_sse_stream(
        Arc::clone(&state.events),
        after_seq,
        Some(id),
    ))
}

pub(crate) async fn post_session_inbox(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<InboxRequest>,
) -> Result<StatusCode, StatusCode> {
    let rt = state.get_session(&id).ok_or(StatusCode::NOT_FOUND)?;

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
    let rt = state.get_session(&id).ok_or(StatusCode::NOT_FOUND)?;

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
            status: FactStatusView::Active,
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
                if tool.status == ToolCallStatus::Running {
                    tool.status = ToolCallStatus::Error;
                    tool.finished_at_ms = Some(now_unix_ms());
                    if tool.output.as_deref().unwrap_or("").is_empty() {
                        tool.output = Some("任务已被用户强制终止。".to_owned());
                    }
                    stopped_tools.push((msg.id.clone(), tool.clone()));
                }
            }
        }
        for job in &mut s.jobs {
            if job.status == JobItemStatus::Running {
                job.status = JobItemStatus::Failed;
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
