//! `harness` binary: Axum HTTP application server.

use anyhow::{Context as _, Result};
use harness_app::{api, config::Config, state};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::load()?;
    let bind = std::net::SocketAddr::new(config.ip, config.port);
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&config.log_filter).context("invalid `log.filter`")?)
        .init();

    let state = state::AppState::from_config(config).await?;
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("failed to bind `{bind}`"))?;
    let app = api::router(state);

    tracing::info!(%bind, "harness server listening");
    axum::serve(listener, app)
        .await
        .context("Axum server failed")?;
    Ok(())
}
