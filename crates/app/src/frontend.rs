//! Hybrid frontend serving: Vite dev proxy in debug builds, embedded assets in release builds.

#[cfg(debug_assertions)]
mod dev;

#[cfg(not(debug_assertions))]
mod assets;

use axum::extract::Request;
use axum::response::Response;

/// Serves frontend requests using Vite in debug builds or embedded `web/dist`
/// assets in release builds.
pub(crate) async fn serve(request: Request) -> Response {
    #[cfg(debug_assertions)]
    {
        dev::serve(request).await
    }

    #[cfg(not(debug_assertions))]
    {
        assets::serve(request)
    }
}
