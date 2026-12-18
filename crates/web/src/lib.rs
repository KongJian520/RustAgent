//! Pure-Rust `Axum + Maud + SSE` pluggable Web console plugin (`web.console`).

mod assets;
mod registry;
mod routes;
mod views;

use std::net::SocketAddr;
use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{UiRegistry, capability};
use serde::Deserialize;
use tokio::net::TcpListener;

pub use registry::DynamicUiRegistry;
pub use routes::{WebAppState, build_router};

/// Canonical plugin identifier for the Web console server.
pub const PLUGIN_ID: &str = "web.console";

fn default_bind_addr() -> String {
    "127.0.0.1:3000".into()
}

/// Configuration table deserialized for `web.console`.
#[derive(Debug, Clone, Deserialize)]
pub struct WebConsoleConfig {
    /// Socket address to listen on (use `"127.0.0.1:0"` for ephemeral test ports).
    #[serde(default = "default_bind_addr")]
    pub bind_addr: String,
}

impl Default for WebConsoleConfig {
    fn default() -> Self {
        Self {
            bind_addr: default_bind_addr(),
        }
    }
}

/// Runtime metadata exposed via DI once the Web server binds its TCP listener.
#[derive(Debug, Clone)]
pub struct BoundWebServer {
    /// Actual local socket address bound by the listener.
    pub local_addr: SocketAddr,
}

/// Kernel plugin starting the Axum HTTP/SSE server and providing [`UiRegistry`].
///
/// Notice `web.console` intentionally resolves models, runners, and storage dynamically per
/// request rather than declaring static `requires` edges on them—so hot-swapping models or
/// runners keeps the HTTP server and active SSE streams alive without disconnects.
#[derive(Debug, Default)]
pub struct WebConsolePlugin;

impl WebConsolePlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for WebConsolePlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let cfg: WebConsoleConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        let _: SocketAddr =
            cfg.bind_addr
                .parse()
                .map_err(|err| KernelError::PluginMountFailed {
                    plugin_id: id.clone(),
                    message: format!("invalid bind_addr `{}`: {err}", cfg.bind_addr),
                    source: Some(Box::new(err)),
                })?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::UI_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: WebConsoleConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id.clone(),
                        source,
                    })?;

            let listener = TcpListener::bind(&cfg.bind_addr).await.map_err(|err| {
                KernelError::PluginMountFailed {
                    plugin_id: id.clone(),
                    message: format!("failed to bind `{}`: {err}", cfg.bind_addr),
                    source: Some(Box::new(err)),
                }
            })?;
            let local_addr =
                listener
                    .local_addr()
                    .map_err(|err| KernelError::PluginMountFailed {
                        plugin_id: id,
                        message: format!("failed to read bound address: {err}"),
                        source: Some(Box::new(err)),
                    })?;

            let ui_registry = Arc::new(DynamicUiRegistry::new());
            scope.provide::<dyn UiRegistry>(Arc::clone(&ui_registry) as Arc<dyn UiRegistry>)?;
            scope.provide::<BoundWebServer>(Arc::new(BoundWebServer { local_addr }))?;

            let app_state = WebAppState::new(scope.clone(), ui_registry);
            let router = app_state.router();

            tracing::info!(url = %format!("http://{local_addr}"), "mounted web.console");

            scope.spawn_task(move |cancel| async move {
                let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                    cancel.cancelled().await;
                });
                if let Err(err) = server.await {
                    tracing::error!(error = %err, "web.console server exited with error");
                }
            })?;

            Ok(())
        })
    }
}
