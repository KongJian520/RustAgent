//! Embedded HTTP + SSE workbench server for `ai-harness` (`RustAgent` Web UI).
//!
//! Structured around a generic workbench core plus pluggable [`driver::SessionDriver`]
//! implementations registered in [`driver::ModeRegistry`] (`modes::chat`, `modes::solve`).

mod config;
mod driver;
mod event_bus;
mod files;
mod handlers;
mod modes;
mod runtime;
mod types;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, post, put};
use harness_kernel::{Kernel, ProfileDocument};
use tokio_util::sync::CancellationToken;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

pub use types::{
    AuditItem, BoardSnapshot, CandidateFlagItem, CandidateFlagStatus, ChatMessageRecord,
    CompletionNodeItem, DispatcherTunables, ExecutionBackendConfig, FactItem, HintNodeItem,
    InboxItem, IntentNodeItem, JobItem, KernelSlotView, LaneItem, MessagePartRecord, PlanStep,
    PluginRuntimeView, ProviderEntryView, RuntimeConfigUpdateResponse, RuntimeConfigView,
    ServerConfig, ServerSseEvent, SessionMode, SessionStatus, SteerIntent, ToolCallItem,
    UploadedFileItem, WorkbenchSession, WorkerRoleConfig,
};

use self::config::{
    delete_credential, discover_provider_models, get_runtime_config, patch_runtime_config,
    put_credential,
};
use self::driver::ModeRegistry;
use self::event_bus::spawn_event_bus_bridge;
use self::files::{list_session_files, upload_session_files};
use self::handlers::{
    control_session, create_session, delete_session, list_sessions, post_session_inbox,
    stream_session_events,
};
use self::runtime::{AppState, load_dispatcher_tunables, load_persisted_sessions};

/// Builds the Axum router with all `/api/*` endpoints and optional static asset fallback.
pub fn build_router(
    kernel: Arc<Kernel>,
    profile: ProfileDocument,
    state_dir: PathBuf,
    static_dir: Option<PathBuf>,
) -> Router {
    build_router_with_state(kernel, profile, state_dir, static_dir).0
}

fn build_router_with_state(
    kernel: Arc<Kernel>,
    profile: ProfileDocument,
    state_dir: PathBuf,
    static_dir: Option<PathBuf>,
) -> (Router, AppState) {
    let mut modes = ModeRegistry::new();
    modes::register_default_modes(&mut modes);

    let restored = load_persisted_sessions(&state_dir, &modes);
    let state = AppState {
        kernel: Arc::clone(&kernel),
        profile: Arc::new(tokio::sync::RwLock::new(profile)),
        dispatcher_defaults: Arc::new(RwLock::new(load_dispatcher_tunables(&state_dir))),
        state_dir,
        sessions: Arc::new(RwLock::new(restored)),
        by_session_id: Arc::new(RwLock::new(HashMap::new())),
        active_solve_session: Arc::new(RwLock::new(None)),
        modes,
    };

    for driver in state.modes.iter() {
        driver.register_tools(&state);
    }
    spawn_event_bus_bridge(state.clone());

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let mut api = Router::new()
        .route(
            "/runtime/config",
            get(get_runtime_config).patch(patch_runtime_config),
        )
        .route(
            "/credentials/{key_ref}",
            put(put_credential).delete(delete_credential),
        )
        .route("/providers/discover-models", post(discover_provider_models))
        .route("/sessions", get(list_sessions).post(create_session))
        .route("/sessions/{id}", delete(delete_session))
        .route("/sessions/{id}/events", get(stream_session_events))
        .route("/sessions/{id}/inbox", post(post_session_inbox))
        .route(
            "/sessions/{id}/files",
            get(list_session_files)
                .post(upload_session_files)
                .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route("/sessions/{id}/control", post(control_session));

    for driver in state.modes.iter() {
        api = api.merge(driver.extra_routes());
    }

    let api = api.with_state(state.clone());

    let mut app = Router::new()
        .nest("/api", api)
        .layer(TraceLayer::new_for_http())
        .layer(cors);

    if let Some(dir) = static_dir {
        let index = dir.join("index.html");
        let service = ServeDir::new(dir).fallback(ServeFile::new(index));
        app = app.fallback_service(service);
    }

    (app, state)
}

/// Starts the Axum HTTP + SSE workbench server until `shutdown` is triggered.
///
/// # Errors
///
/// Returns network binding or serving errors.
pub async fn serve_workbench(
    kernel: Arc<Kernel>,
    config: ServerConfig,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let _ = std::fs::create_dir_all(&config.state_dir);
    let (app, state) = build_router_with_state(
        kernel,
        config.profile,
        config.state_dir.clone(),
        config.static_dir.clone(),
    );

    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(
        bind = %config.bind,
        state_dir = %config.state_dir.display(),
        static_dir = ?config.static_dir,
        "RustAgent workbench HTTP/SSE server listening"
    );

    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
            tracing::info!("workbench server shutdown signal received");
        })
        .await;

    let sessions: Vec<_> = state
        .sessions
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    for rt in sessions {
        let _ = rt.abort_active_task();
    }

    serve_result?;
    Ok(())
}
