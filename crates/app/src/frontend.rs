//! Hybrid frontend serving: Vite dev proxy in debug builds, embedded assets in release builds.

#[cfg(frontend_dev)]
#[path = "frontend/dev.rs"]
mod implementation;

#[cfg(frontend_embed)]
#[path = "frontend/assets.rs"]
mod implementation;

use axum::extract::Request;
use axum::response::Response;

/// Serves frontend requests using the mode selected by `build.rs`.
pub(crate) async fn serve(request: Request) -> Response {
    #[cfg(frontend_dev)]
    {
        implementation::serve(request).await
    }

    #[cfg(frontend_embed)]
    {
        implementation::serve(request)
    }
}
