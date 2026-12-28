//! Production static asset serving from embedded `web/dist` files.

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist/"]
struct FrontendAssets;

const INDEX_HTML_PATH: &str = "index.html";
const NO_CACHE: &str = "no-cache";
const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";
const DEFAULT_CACHE: &str = "public, max-age=3600";

impl FrontendAssets {
    fn serve_asset(path: &str, head_only: bool, cache_control: &'static str) -> Response {
        let Some(asset) = Self::get(path) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let content_type = HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
        let body = if head_only {
            Body::empty()
        } else {
            Body::from(asset.data.into_owned())
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, content_type)
            .header(CACHE_CONTROL, cache_control)
            .body(body)
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    fn looks_like_static_asset(path: &str) -> bool {
        if path.starts_with("assets/") {
            return true;
        }
        let file_name = path.rsplit('/').next().unwrap_or(path);
        file_name.contains('.')
    }
}

pub(super) fn serve(request: Request) -> Response {
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let raw_path = request.uri().path();
    let trimmed = raw_path.trim_start_matches('/');

    if trimmed.is_empty() {
        return FrontendAssets::serve_asset(INDEX_HTML_PATH, method == Method::HEAD, NO_CACHE);
    }

    if FrontendAssets::get(trimmed).is_some() {
        let cache = if trimmed == INDEX_HTML_PATH {
            NO_CACHE
        } else if trimmed.starts_with("assets/") {
            IMMUTABLE_CACHE
        } else {
            DEFAULT_CACHE
        };
        return FrontendAssets::serve_asset(trimmed, method == Method::HEAD, cache);
    }

    if FrontendAssets::looks_like_static_asset(trimmed) {
        return StatusCode::NOT_FOUND.into_response();
    }

    FrontendAssets::serve_asset(INDEX_HTML_PATH, method == Method::HEAD, NO_CACHE)
}
