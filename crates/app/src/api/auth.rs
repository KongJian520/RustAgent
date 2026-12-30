//! Authentication endpoints (`GET /api/auth/status`, `POST /api/auth/login`,
//! `POST /api/auth/logout`) and API guard middleware.

use std::collections::BTreeMap;

use axum::Json;
use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ApiError;
use crate::auth::{BoundaryRejection, SESSION_COOKIE_NAME, SESSION_TTL_SECS};
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/status", get(auth_status))
        .route("/login", post(login))
        .route("/logout", post(logout))
}

/// Request body for `POST /api/auth/login`.
///
/// Intentionally does not derive `Debug` to prevent passwords from leaking into logs.
#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginRequest {
    password: String,
}

/// Response body for `GET /api/auth/status` and `POST /api/auth/login`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct AuthStatusResponse {
    auth_required: bool,
    authenticated: bool,
}

#[derive(Debug, Serialize)]
struct GuardErrorResponse {
    error: GuardErrorDetail,
}

#[derive(Debug, Serialize)]
struct GuardErrorDetail {
    code: &'static str,
    message: &'static str,
    details: BTreeMap<String, String>,
}

fn guard_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(GuardErrorResponse {
            error: GuardErrorDetail {
                code,
                message,
                details: BTreeMap::new(),
            },
        }),
    )
        .into_response()
}

/// Enforces `Host`/`Origin` browser boundary checks and local password
/// authentication across `/api/*` routes.
pub(super) async fn guard_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if let Err(rejection) = state
        .auth
        .check_browser_boundary(request.method(), request.headers())
    {
        return match rejection {
            BoundaryRejection::Host => guard_error(
                StatusCode::FORBIDDEN,
                "forbidden_host",
                "request Host header is not allowed",
            ),
            BoundaryRejection::Origin => guard_error(
                StatusCode::FORBIDDEN,
                "forbidden_origin",
                "cross-origin request is not allowed",
            ),
        };
    }

    let path = request.uri().path();
    let is_public_auth_route = matches!(
        path,
        "/auth/status" | "/auth/login" | "/api/auth/status" | "/api/auth/login"
    );
    if !is_public_auth_route && !state.auth.is_authenticated(request.headers()) {
        return guard_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "authentication required",
        );
    }

    next.run(request).await
}

async fn auth_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Json<AuthStatusResponse> {
    Json(AuthStatusResponse {
        auth_required: state.auth.is_required(),
        authenticated: state.auth.is_authenticated(&headers),
    })
}

async fn login(
    State(state): State<AppState>,
    payload: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    if !state.auth.is_required() {
        return Ok(Json(AuthStatusResponse {
            auth_required: false,
            authenticated: true,
        })
        .into_response());
    }

    let Ok(matched) = state.auth.verify_password(&request.password) else {
        return Ok(guard_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many failed login attempts; please try again later",
        ));
    };
    if !matched {
        return Ok(guard_error(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "invalid password",
        ));
    }

    let token = state.auth.issue_session().map_err(ApiError::Internal)?;
    let cookie = format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL_SECS}"
    );
    let cookie_header = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::Internal("failed to format session cookie".to_owned()))?;

    let mut response = Json(AuthStatusResponse {
        auth_required: true,
        authenticated: true,
    })
    .into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, cookie_header);
    Ok(response)
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    state.auth.revoke_from_headers(&headers);
    let clear_cookie =
        format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = HeaderValue::from_str(&clear_cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}
