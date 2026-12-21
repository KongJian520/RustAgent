//! Axum HTTP/SSE handlers and dynamic route assembly for the Web console.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use harness_kernel::{BusRecvError, Kernel, KernelEvent, ProfileDocument, ReloadMode, Scope};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ChatMessage, EventEnvelope, EventLogStore, HarnessEvent,
    MessageRole, ModelDelta, ModelProvider, SessionId, SessionMeta, StateStore, TurnId, TurnInput,
    UiRegistry, now_unix_ms,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::registry::DynamicUiRegistry;
use crate::views::{
    ConsolePageModel, render_console_page, render_kernel_inspector, render_session_list,
};

/// Shared runtime state backing the Web console routes.
#[derive(Clone)]
pub struct WebAppState {
    scope: Scope,
    ui_registry: Arc<DynamicUiRegistry>,
    active_turns: Arc<Mutex<HashMap<SessionId, Scope>>>,
    router_slot: Arc<ArcSwap<Router>>,
}

impl std::fmt::Debug for WebAppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebAppState")
            .field("scope", &self.scope)
            .field("ui_registry", &self.ui_registry)
            .finish_non_exhaustive()
    }
}

impl WebAppState {
    /// Creates a new [`WebAppState`] bound to `scope` and `ui_registry`.
    #[must_use]
    pub fn new(scope: Scope, ui_registry: Arc<DynamicUiRegistry>) -> Self {
        let state = Self {
            scope,
            ui_registry,
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            router_slot: Arc::new(ArcSwap::from_pointee(Router::new())),
        };
        let router = build_router(state.clone());
        state.router_slot.store(Arc::new(router));
        state
    }

    /// Returns the lock-free swapped [`Router`] snapshot.
    pub fn router(&self) -> Router {
        (**self.router_slot.load()).clone()
    }

    fn lock_turns(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Scope>> {
        self.active_turns
            .lock()
            .expect("active turns lock poisoned")
    }
}

/// Builds the Axum [`Router`] for `state`.
pub fn build_router(state: WebAppState) -> Router {
    Router::new()
        .route("/", get(index_redirect))
        .route("/sessions/{session_id}", get(session_page))
        .route("/api/sessions", post(create_session))
        .route("/api/sessions/fragment", get(sessions_fragment))
        .route("/api/sessions/{session_id}/turns", post(start_turn))
        .route("/api/sessions/{session_id}/cancel", post(cancel_turn))
        .route("/api/sessions/{session_id}/stream", get(session_sse))
        .route("/api/kernel/inspector", get(kernel_inspector_fragment))
        .route("/api/kernel/reconcile", post(reconcile_profile))
        .route("/plugins/{slot_id}/fragment", get(plugin_panel_fragment))
        .route(
            "/plugins/{slot_id}/action/{action}",
            post(plugin_panel_action),
        )
        .with_state(state)
}

async fn index_redirect(State(state): State<WebAppState>) -> Response {
    if let Some(store) = state.scope.resolve::<dyn StateStore>()
        && let Ok(sessions) = store.list_sessions().await
        && let Some(first) = sessions.first()
    {
        return Redirect::temporary(&format!("/sessions/{}", first.session_id)).into_response();
    }

    let session_id = create_default_session(&state).await;
    Redirect::temporary(&format!("/sessions/{session_id}")).into_response()
}

async fn create_default_session(state: &WebAppState) -> SessionId {
    let session_id = SessionId::new();
    let now = now_unix_ms();
    if let Some(store) = state.scope.resolve::<dyn StateStore>() {
        let _ = store
            .upsert_session(&SessionMeta {
                session_id,
                title: "New Session".into(),
                head_event_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .await;
    }
    session_id
}

async fn session_page(
    State(state): State<WebAppState>,
    Path(raw_session_id): Path<String>,
) -> Response {
    let Ok(session_id) = raw_session_id.parse::<SessionId>() else {
        return (StatusCode::BAD_REQUEST, "invalid session id").into_response();
    };

    let state_store = state.scope.resolve::<dyn StateStore>();
    let now = now_unix_ms();
    let active_session = if let Some(store) = &state_store {
        if let Ok(Some(meta)) = store.get_session(session_id).await {
            meta
        } else {
            let meta = SessionMeta {
                session_id,
                title: "New Session".into(),
                head_event_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            };
            let _ = store.upsert_session(&meta).await;
            meta
        }
    } else {
        SessionMeta {
            session_id,
            title: "Ephemeral Session".into(),
            head_event_id: None,
            created_at_ms: now,
            updated_at_ms: now,
        }
    };

    let sessions = if let Some(store) = &state_store {
        store.list_sessions().await.unwrap_or_default()
    } else {
        vec![active_session.clone()]
    };

    let messages = load_session_messages(&state, session_id).await;
    let active_model = state.scope.resolve::<dyn ModelProvider>().map_or_else(
        || "none".into(),
        |m| format!("{} ({})", m.id(), m.default_model()),
    );
    let active_runner = state
        .scope
        .resolve::<dyn AgentRunner>()
        .map_or_else(|| "none".into(), |r| r.runner_kind().to_owned());

    let kernel = state.scope.resolve::<Kernel>();
    let kernel_snapshot = kernel.as_deref().map(Kernel::inspect);
    let active_profile_toml = kernel
        .as_deref()
        .and_then(|k| toml::to_string_pretty(&k.active_profile()).ok());

    let (project_id, workspace) = derive_session_context(&messages);
    let model = ConsolePageModel {
        active_session,
        sessions,
        messages,
        active_model,
        active_runner,
        project_id,
        workspace,
        kernel_snapshot,
        active_profile_toml,
        slots: state.ui_registry.list_slots(),
    };

    Html(render_console_page(&model).into_string()).into_response()
}

fn derive_session_context(messages: &[ChatMessage]) -> (Option<String>, Option<String>) {
    let mut project_id = None;
    let mut workspace = None;
    for message in messages
        .iter()
        .filter(|message| matches!(message.role, MessageRole::User))
    {
        for line in message.content.lines() {
            if project_id.is_none()
                && let Some(rest) = line.trim().strip_prefix("- project_id: ")
            {
                project_id = Some(rest.trim().to_owned());
            }
            if workspace.is_none()
                && let Some(index) = line.find("Your working directory is ")
            {
                let rest = &line[index + "Your working directory is ".len()..];
                if let Some(token) = rest.split_whitespace().next() {
                    workspace = Some(token.trim_end_matches(['.', ',', ';', ':']).to_owned());
                }
            }
        }
    }
    (project_id, workspace)
}

async fn load_session_messages(state: &WebAppState, session_id: SessionId) -> Vec<ChatMessage> {
    let Some(event_log) = state.scope.resolve::<dyn EventLogStore>() else {
        return Vec::new();
    };
    let Ok(events) = event_log.read_session(session_id).await else {
        return Vec::new();
    };
    events
        .into_iter()
        .filter_map(|env| match env.payload {
            HarnessEvent::MessageRecorded { message, .. } => Some(message),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Serialize)]
struct CreateSessionResponse {
    session_id: String,
    url: String,
}

async fn create_session(State(state): State<WebAppState>) -> Json<CreateSessionResponse> {
    let session_id = create_default_session(&state).await;
    Json(CreateSessionResponse {
        session_id: session_id.to_string(),
        url: format!("/sessions/{session_id}"),
    })
}

async fn sessions_fragment(
    State(state): State<WebAppState>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Html<String> {
    let active = query
        .get("active")
        .and_then(|raw| raw.parse::<SessionId>().ok())
        .unwrap_or_else(SessionId::new);
    let sessions = if let Some(store) = state.scope.resolve::<dyn StateStore>() {
        store.list_sessions().await.unwrap_or_default()
    } else {
        Vec::new()
    };
    Html(render_session_list(&sessions, active).into_string())
}

#[derive(Debug, Deserialize)]
struct StartTurnPayload {
    prompt: String,
}

#[derive(Debug, Serialize)]
struct StartTurnResponse {
    turn_id: String,
    status: &'static str,
}

async fn start_turn(
    State(state): State<WebAppState>,
    Path(raw_session_id): Path<String>,
    Json(payload): Json<StartTurnPayload>,
) -> Response {
    let Ok(session_id) = raw_session_id.parse::<SessionId>() else {
        return (StatusCode::BAD_REQUEST, "invalid session id").into_response();
    };
    let prompt = payload.prompt.trim().to_owned();
    if prompt.is_empty() {
        return (StatusCode::BAD_REQUEST, "prompt cannot be empty").into_response();
    }

    let Ok(runner) = state.scope.require::<dyn AgentRunner>() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "no AgentRunner plugin is currently mounted",
        )
            .into_response();
    };

    let turn_id = TurnId::new();
    let Ok(turn_scope) = state.scope.fork(format!("turn:{turn_id}")) else {
        return (StatusCode::SERVICE_UNAVAILABLE, "web scope is disposed").into_response();
    };

    // Cancel any previously running turn for this session.
    let previous = state.lock_turns().insert(session_id, turn_scope.clone());
    if let Some(old_scope) = previous {
        old_scope.cancel_token().cancel();
    }

    let agent_ctx = AgentContext {
        session_id,
        agent_id: AgentId::new(),
        role: "assistant".into(),
        scope: turn_scope.clone(),
    };

    let state_bg = state.clone();
    let turn_scope_bg = turn_scope;
    let _ = state.scope.spawn_task(move |_parent_cancel| async move {
        let result = runner
            .run_turn(
                &agent_ctx,
                TurnInput {
                    turn_id,
                    prompt,
                    metadata: BTreeMap::new(),
                },
            )
            .await;

        if let Err(err) = result {
            tracing::warn!(session_id = %session_id, error = %err, "turn execution failed");
            state_bg.scope.bus().publish(TurnErrorNotice {
                session_id,
                turn_id,
                message: err.to_string(),
            });
        }

        {
            let mut active = state_bg.lock_turns();
            if active
                .get(&session_id)
                .is_some_and(|s| s.id() == turn_scope_bg.id())
            {
                active.remove(&session_id);
            }
        }
        turn_scope_bg.dispose().await;
    });

    (
        StatusCode::ACCEPTED,
        Json(StartTurnResponse {
            turn_id: turn_id.to_string(),
            status: "running",
        }),
    )
        .into_response()
}

async fn cancel_turn(
    State(state): State<WebAppState>,
    Path(raw_session_id): Path<String>,
) -> StatusCode {
    let Ok(session_id) = raw_session_id.parse::<SessionId>() else {
        return StatusCode::BAD_REQUEST;
    };
    let active = state.lock_turns().remove(&session_id);
    if let Some(scope) = active {
        scope.cancel_token().cancel();
        StatusCode::OK
    } else {
        StatusCode::NO_CONTENT
    }
}

#[derive(Debug, Clone)]
struct TurnErrorNotice {
    session_id: SessionId,
    turn_id: TurnId,
    message: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SseClientPayload {
    TurnStarted {
        turn_id: String,
    },
    ReasoningDelta {
        turn_id: String,
        text: String,
    },
    ContentDelta {
        turn_id: String,
        text: String,
    },
    Usage {
        turn_id: String,
        prompt_tokens: u64,
        cached_prompt_tokens: u64,
        completion_tokens: u64,
    },
    TurnFinished {
        turn_id: String,
        steps_executed: u32,
        usage: harness_protocol::TokenUsage,
    },
    TurnError {
        turn_id: String,
        message: String,
    },
    KernelReconciled,
}

async fn session_sse(
    State(state): State<WebAppState>,
    Path(raw_session_id): Path<String>,
) -> Response {
    let Ok(session_id) = raw_session_id.parse::<SessionId>() else {
        return (StatusCode::BAD_REQUEST, "invalid session id").into_response();
    };

    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(128);
    let mut env_sub = state.scope.bus().subscribe::<EventEnvelope>();
    let mut err_sub = state.scope.bus().subscribe::<TurnErrorNotice>();
    let mut kernel_sub = state.scope.bus().subscribe::<KernelEvent>();
    let cancel = state.scope.cancel_token();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                evt = env_sub.recv() => match evt {
                    Ok(envelope) if envelope.session_id == Some(session_id) => {
                        if let Some(payload) = map_envelope_to_sse(&envelope)
                            && send_sse(&tx, &payload).await.is_err()
                        {
                            break;
                        }
                    }
                    Ok(_) | Err(BusRecvError::Lagged { .. }) => {}
                    Err(_) => break,
                },
                err_notice = err_sub.recv() => match err_notice {
                    Ok(notice) if notice.session_id == session_id => {
                        let payload = SseClientPayload::TurnError {
                            turn_id: notice.turn_id.to_string(),
                            message: notice.message.clone(),
                        };
                        if send_sse(&tx, &payload).await.is_err() {
                            break;
                        }
                    }
                    Ok(_) | Err(BusRecvError::Lagged { .. }) => {}
                    Err(_) => break,
                },
                kevt = kernel_sub.recv() => match kevt {
                    Ok(event) if matches!(*event, KernelEvent::ProfileReconciled { .. }) => {
                        if send_sse(&tx, &SseClientPayload::KernelReconciled).await.is_err() {
                            break;
                        }
                    }
                    Ok(_) | Err(BusRecvError::Lagged { .. }) => {}
                    Err(_) => break,
                }
            }
        }
    });

    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

fn map_envelope_to_sse(envelope: &EventEnvelope) -> Option<SseClientPayload> {
    match &envelope.payload {
        HarnessEvent::TurnStarted { turn_id, .. } => Some(SseClientPayload::TurnStarted {
            turn_id: turn_id.to_string(),
        }),
        HarnessEvent::ModelDelta { turn_id, delta, .. } => match delta {
            ModelDelta::ReasoningText { text } => Some(SseClientPayload::ReasoningDelta {
                turn_id: turn_id.to_string(),
                text: text.clone(),
            }),
            ModelDelta::ContentText { text } => Some(SseClientPayload::ContentDelta {
                turn_id: turn_id.to_string(),
                text: text.clone(),
            }),
            ModelDelta::Usage(usage) => Some(SseClientPayload::Usage {
                turn_id: turn_id.to_string(),
                prompt_tokens: usage.prompt_tokens,
                cached_prompt_tokens: usage.cached_prompt_tokens,
                completion_tokens: usage.completion_tokens,
            }),
            _ => None,
        },
        HarnessEvent::TurnFinished { turn_id, summary } => Some(SseClientPayload::TurnFinished {
            turn_id: turn_id.to_string(),
            steps_executed: summary.steps_executed,
            usage: summary.usage,
        }),
        _ => None,
    }
}

async fn send_sse(
    tx: &mpsc::Sender<Result<Event, Infallible>>,
    payload: &SseClientPayload,
) -> Result<(), ()> {
    let Ok(json) = serde_json::to_string(payload) else {
        return Ok(());
    };
    let event = Event::default().event("harness").data(json);
    tx.send(Ok(event)).await.map_err(|_| ())
}

async fn kernel_inspector_fragment(State(state): State<WebAppState>) -> Html<String> {
    let snap = state.scope.resolve::<Kernel>().map(|k| k.inspect());
    Html(render_kernel_inspector(snap.as_ref()).into_string())
}

#[derive(Debug, Deserialize)]
struct ReconcileRequest {
    toml: String,
}

async fn reconcile_profile(
    State(state): State<WebAppState>,
    Json(req): Json<ReconcileRequest>,
) -> Response {
    let Some(kernel) = state.scope.resolve::<Kernel>() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "kernel handle is not mounted" })),
        )
            .into_response();
    };

    let profile = match ProfileDocument::from_toml_str(&req.toml) {
        Ok(doc) => doc,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };

    match kernel
        .reconcile(profile, ReloadMode::Drain(Duration::from_secs(3)))
        .await
    {
        Ok(report) => (StatusCode::OK, Json(report)).into_response(),
        Err(err) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn plugin_panel_fragment(
    State(state): State<WebAppState>,
    Path(slot_id): Path<String>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let Some(panel) = state.ui_registry.get_panel(&slot_id) else {
        return (StatusCode::NOT_FOUND, "plugin panel not found").into_response();
    };
    match panel.render(&query).await {
        Ok(fragment) => Html(fragment).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn plugin_panel_action(
    State(state): State<WebAppState>,
    Path((slot_id, action)): Path<(String, String)>,
    Form(form): Form<BTreeMap<String, String>>,
) -> Response {
    let Some(panel) = state.ui_registry.get_panel(&slot_id) else {
        return (StatusCode::NOT_FOUND, "plugin panel not found").into_response();
    };
    match panel.handle_action(&action, &form).await {
        Ok(fragment) => Html(fragment).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}
