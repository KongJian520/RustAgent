//! Embedded HTTP + SSE workbench server for `harness` distributions.
//!
//! Structured around a domain-agnostic core shell plus pluggable [`SessionDriver`]
//! implementations. Out of the box only the core `chat` driver is registered; domain
//! distributions (such as `harness-cyber`) register additional drivers via [`WorkbenchBuilder`].

mod cli;
mod config;
mod driver;
mod event_bus;
mod event_stream;
mod files;
mod handlers;
mod modes;
mod runtime;
mod types;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::Router;
use harness_kernel::{Kernel, ProfileDocument};
use tokio_util::sync::CancellationToken;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

pub use cli::WorkbenchLaunchArgs;

pub use driver::{SessionDriver, SessionHandle, WorkbenchContext};
pub use types::{
    AuditItem, BoardSnapshot, ChatMessageRecord, ChatRole, CompletionNodeItem, CoreSseEvent,
    DiscoveredModelInfo, DispatcherTunables, ExecutionBackendConfig, FactItem, FactStatusView,
    HintNodeItem, InboxItem, IntentNodeItem, IntentStatusView, JobItem, JobItemStatus,
    KernelSlotView, LaneItem, LaneStatus, MessagePartRecord, ModelLimitsView, PlanStep,
    PlanStepStatus, PluginRuntimeView, ProviderEntryView, RuntimeConfigUpdateResponse,
    RuntimeConfigView, ServerConfig, ServerSseEvent, SessionMode, SessionStatus, SteerIntent,
    ToolCallItem, ToolCallStatus, UploadedFileItem, WorkbenchSession, WorkerRoleConfig,
};

use self::config::{
    delete_credential, discover_provider_models, get_config_schemas, get_config_sections,
    get_runtime_config, patch_config_section, patch_runtime_config, put_credential,
};
use self::driver::ModeRegistry;
use self::event_bus::spawn_event_bus_bridge;
use self::event_stream::EventStreamHub;
use self::files::{list_session_files, upload_session_files};
use self::handlers::{
    control_session, create_session, delete_session, list_sessions, post_session_inbox,
    stream_global_events,
};
use self::runtime::{load_dispatcher_tunables, load_persisted_sessions, AppState};

/// Builder for assembling an extensible workbench server with pluggable [`SessionDriver`]s.
pub struct WorkbenchBuilder {
    kernel: Arc<Kernel>,
    config: ServerConfig,
    extra_drivers: Vec<Arc<dyn SessionDriver>>,
    default_dispatcher: DispatcherTunables,
}

impl WorkbenchBuilder {
    /// Creates a new builder with only the built-in core `chat` driver enabled.
    #[must_use]
    pub fn new(kernel: Arc<Kernel>, config: ServerConfig) -> Self {
        Self {
            kernel,
            config,
            extra_drivers: Vec::new(),
            default_dispatcher: DispatcherTunables::default(),
        }
    }

    /// Registers an additional pluggable [`SessionDriver`] (e.g. Cyber's `SolveDriver`).
    #[must_use]
    pub fn with_driver<D: SessionDriver + 'static>(mut self, driver: D) -> Self {
        self.extra_drivers.push(Arc::new(driver));
        self
    }

    /// Overrides the fallback [`DispatcherTunables`] used when `topology.json` does not exist yet.
    #[must_use]
    pub fn with_default_dispatcher_tunables(mut self, tunables: DispatcherTunables) -> Self {
        self.default_dispatcher = tunables;
        self
    }

    /// Builds the Axum router with all `/api/*` endpoints, driver routes, and static fallback.
    pub fn build_router(self) -> Router {
        self.build_router_with_cancel(CancellationToken::new())
    }

    /// Builds the Axum router wired to `cancel` so open SSE streams terminate immediately
    /// when graceful shutdown begins.
    pub fn build_router_with_cancel(self, cancel: CancellationToken) -> Router {
        let mut modes = ModeRegistry::new();
        modes::register_default_modes(&mut modes);
        for driver in self.extra_drivers {
            modes.register_arc(driver);
        }

        let events = Arc::new(EventStreamHub::new());
        let restored = load_persisted_sessions(&self.config.state_dir, &modes, &events);
        let dispatcher_defaults =
            load_dispatcher_tunables(&self.config.state_dir, self.default_dispatcher);
        let state = AppState {
            kernel: self.kernel,
            profile: Arc::new(tokio::sync::RwLock::new(self.config.profile)),
            dispatcher_defaults: Arc::new(RwLock::new(dispatcher_defaults)),
            state_dir: self.config.state_dir,
            directory: Arc::new(RwLock::new(runtime::SessionDirectory::from_sessions(
                restored,
            ))),
            modes,
            events,
            shutdown: cancel,
        };

        let ctx = WorkbenchContext::new(state.clone());
        for driver in state.modes.iter() {
            driver.register_tools(&ctx);
        }
        spawn_event_bus_bridge(state.clone());

        let bind_port = self.config.bind.port();
        let extra_origins = parse_extra_cors_origins();
        let cors = CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, _| {
                is_allowed_origin(origin, bind_port, &extra_origins)
            }))
            .allow_methods(Any)
            .allow_headers(Any);

        let effective_token = resolve_api_token(self.config.api_token.as_deref());

        let core_api = Router::new()
            .route("/config/schemas", get(get_config_schemas))
            .route("/config/sections", get(get_config_sections))
            .route(
                "/config/sections/{plugin_id}",
                axum::routing::patch(patch_config_section),
            )
            .route(
                "/runtime/config",
                get(get_runtime_config).patch(patch_runtime_config),
            )
            .route(
                "/credentials/{key_ref}",
                put(put_credential).delete(delete_credential),
            )
            .route("/providers/discover-models", post(discover_provider_models))
            .route("/events", get(stream_global_events))
            .route("/sessions", get(list_sessions).post(create_session))
            .route("/sessions/{id}", delete(delete_session))
            .route("/sessions/{id}/inbox", post(post_session_inbox))
            .route(
                "/sessions/{id}/files",
                get(list_session_files)
                    .post(upload_session_files)
                    .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
            )
            .route("/sessions/{id}/control", post(control_session))
            .with_state(state.clone());

        let mut api = core_api;
        for driver in state.modes.iter() {
            api = api.merge(driver.extra_routes(ctx.clone()));
        }
        if let Some(token) = effective_token {
            api = api.layer(middleware::from_fn_with_state(
                Arc::new(token),
                require_api_token,
            ));
        }

        let mut router = Router::new()
            .nest("/api", api)
            .layer(cors)
            .layer(TraceLayer::new_for_http())
            .layer(CatchPanicLayer::new());

        if let Some(dir) = self.config.static_dir
            && dir.exists()
        {
            let index = dir.join("index.html");
            let serve = ServeDir::new(&dir).not_found_service(ServeFile::new(index));
            router = router.fallback_service(serve);
        }

        router
    }

    /// Starts the Axum HTTP/SSE workbench server until `cancel` is triggered.
    ///
    /// # Errors
    ///
    /// Returns TCP bind or Axum serve errors.
    pub async fn serve(self, cancel: CancellationToken) -> anyhow::Result<()> {
        let bind = self.config.bind;
        if !bind.ip().is_loopback() && resolve_api_token(self.config.api_token.as_deref()).is_none()
        {
            anyhow::bail!(
                "refusing to bind workbench server to non-loopback address {bind} without HARNESS_API_TOKEN"
            );
        }
        let state_dir = self.config.state_dir.clone();
        std::fs::create_dir_all(&state_dir)?;
        let router = self.build_router_with_cancel(cancel.clone());
        let listener = tokio::net::TcpListener::bind(bind).await?;
        tracing::info!(
            bind = %bind,
            url = %format!("http://{bind}"),
            state_dir = %state_dir.display(),
            "harness web workbench listening"
        );
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                cancel.cancelled().await;
            })
            .await?;
        Ok(())
    }
}

fn resolve_api_token(configured: Option<&str>) -> Option<String> {
    configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("HARNESS_API_TOKEN")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn require_api_token(
    State(expected): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let bearer_ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .is_some_and(|tok| constant_time_eq(tok.trim(), expected.as_str()));

    let query_ok = !bearer_ok
        && req.uri().path() == "/events"
        && req.uri().query().is_some_and(|q| {
            q.split('&').any(|pair| {
                pair.split_once('=')
                    .is_some_and(|(k, v)| k == "token" && constant_time_eq(v, expected.as_str()))
            })
        });

    if bearer_ok || query_ok {
        Ok(next.run(req).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Parses optional comma-separated extra allowed CORS origins from `HARNESS_CORS_ALLOW_ORIGINS`.
fn parse_extra_cors_origins() -> Vec<String> {
    std::env::var("HARNESS_CORS_ALLOW_ORIGINS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Returns `true` when `origin` matches an explicit entry in `extra_origins` or is a
/// loopback HTTP origin on the server's own `bind_port` or standard Vite dev ports (`5173`/`5174`).
pub(crate) fn is_allowed_origin(
    origin: &HeaderValue,
    bind_port: u16,
    extra_origins: &[String],
) -> bool {
    let Ok(raw) = origin.to_str() else {
        return false;
    };
    let trimmed = raw.trim_end_matches('/');
    if extra_origins
        .iter()
        .any(|allowed| allowed.trim_end_matches('/') == trimmed)
    {
        return true;
    }
    ["http://localhost", "http://127.0.0.1", "http://[::1]"]
        .iter()
        .any(|prefix| {
            let Some(port_str) = trimmed
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix(':'))
            else {
                return false;
            };
            let Ok(port) = port_str.parse::<u16>() else {
                return false;
            };
            port == 5173 || port == 5174 || (bind_port != 0 && port == bind_port)
        })
}

/// Convenience helper building a core-only router (with only the built-in `chat` driver).
pub fn build_router(
    kernel: Arc<Kernel>,
    profile: ProfileDocument,
    state_dir: PathBuf,
    static_dir: Option<PathBuf>,
) -> Router {
    WorkbenchBuilder::new(
        kernel,
        ServerConfig {
            bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            profile,
            state_dir,
            static_dir,
            api_token: None,
        },
    )
    .build_router()
}

/// Convenience helper serving a core-only workbench (with only the built-in `chat` driver).
///
/// # Errors
///
/// Returns TCP bind or Axum serve errors.
pub async fn serve_workbench(
    kernel: Arc<Kernel>,
    config: ServerConfig,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    WorkbenchBuilder::new(kernel, config).serve(cancel).await
}
