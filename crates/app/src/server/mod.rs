//! Embedded HTTP + SSE workbench server for `ai-harness`.
//!
//! Structured around a domain-agnostic core shell plus pluggable [`SessionDriver`]
//! implementations. Out of the box only the core `chat` driver is registered; domain
//! distributions (such as `ai-harness-cyber`) register additional drivers via [`WorkbenchBuilder`].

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

pub use driver::{SessionDriver, SessionHandle, WorkbenchContext};
pub use types::{
    AuditItem, BoardSnapshot, ChatMessageRecord, CompletionNodeItem, CoreSseEvent,
    DiscoveredModelInfo, DispatcherTunables, ExecutionBackendConfig, FactItem, HintNodeItem,
    InboxItem, IntentNodeItem, JobItem, KernelSlotView, LaneItem, MessagePartRecord,
    ModelLimitsView, PlanStep, PluginRuntimeView, ProviderEntryView, RuntimeConfigUpdateResponse,
    RuntimeConfigView, ServerConfig, ServerSseEvent, SessionMode, SessionStatus, SteerIntent,
    ToolCallItem, UploadedFileItem, WorkbenchSession, WorkerRoleConfig,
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
        let mut modes = ModeRegistry::new();
        modes::register_default_modes(&mut modes);
        for driver in self.extra_drivers {
            modes.register_arc(driver);
        }

        let restored = load_persisted_sessions(&self.config.state_dir, &modes);
        let dispatcher_defaults =
            load_dispatcher_tunables(&self.config.state_dir, self.default_dispatcher);
        let state = AppState {
            kernel: self.kernel,
            profile: Arc::new(tokio::sync::RwLock::new(self.config.profile)),
            dispatcher_defaults: Arc::new(RwLock::new(dispatcher_defaults)),
            state_dir: self.config.state_dir,
            sessions: Arc::new(RwLock::new(restored)),
            by_session_id: Arc::new(RwLock::new(HashMap::new())),
            active_background_session: Arc::new(RwLock::new(None)),
            modes,
        };

        let ctx = WorkbenchContext::new(state.clone());
        for driver in state.modes.iter() {
            driver.register_tools(&ctx);
        }
        spawn_event_bus_bridge(state.clone());

        let cors = CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any);

        let core_api = Router::new()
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
            .route("/sessions/{id}/control", post(control_session))
            .with_state(state.clone());

        let mut api = core_api;
        for driver in state.modes.iter() {
            api = api.merge(driver.extra_routes(ctx.clone()));
        }

        let mut router = Router::new()
            .nest("/api", api)
            .layer(cors)
            .layer(TraceLayer::new_for_http());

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
        let state_dir = self.config.state_dir.clone();
        std::fs::create_dir_all(&state_dir)?;
        let router = self.build_router();
        let listener = tokio::net::TcpListener::bind(bind).await?;
        tracing::info!(
            bind = %bind,
            state_dir = %state_dir.display(),
            "ai-harness web workbench listening"
        );
        println!("ai-harness web workbench listening on http://{bind}");
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                cancel.cancelled().await;
            })
            .await?;
        Ok(())
    }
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
