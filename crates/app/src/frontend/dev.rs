//! Development reverse proxy forwarding frontend and HMR requests to Vite.

use std::sync::LazyLock;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::header::{CONNECTION, HOST, UPGRADE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

const VITE_ORIGIN: &str = "http://127.0.0.1:5173";
const VITE_ADDR: &str = "127.0.0.1:5173";
const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;

static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);

pub(super) async fn serve(request: Request) -> Response {
    if DevProxy::is_websocket_upgrade(request.headers()) {
        return DevProxy::proxy_websocket(request).await;
    }
    DevProxy::proxy_http(request).await
}

struct DevProxy;

impl DevProxy {
    fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
        let has_upgrade = headers
            .get(UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
        let has_connection = headers
            .get(CONNECTION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("upgrade"))
            });
        has_upgrade && has_connection
    }

    async fn proxy_http(request: Request) -> Response {
        let (parts, body) = request.into_parts();
        let path_and_query = parts
            .uri
            .path_and_query()
            .map_or("/", axum::http::uri::PathAndQuery::as_str);
        let target_url = format!("{VITE_ORIGIN}{path_and_query}");

        let body_bytes = match to_bytes(body, MAX_PROXY_BODY_BYTES).await {
            Ok(bytes) => bytes,
            Err(error) => {
                return (
                    StatusCode::BAD_REQUEST,
                    format!("failed to read proxied request body: {error}"),
                )
                    .into_response();
            }
        };

        let mut outgoing = HTTP_CLIENT.request(parts.method, &target_url);
        for (name, value) in &parts.headers {
            if Self::is_hop_by_hop(name) || name == HOST {
                continue;
            }
            outgoing = outgoing.header(name, value);
        }
        if !body_bytes.is_empty() {
            outgoing = outgoing.body(body_bytes);
        }

        let upstream = match outgoing.send().await {
            Ok(response) => response,
            Err(error) => return Self::vite_unavailable_response(&error.to_string()),
        };

        let status = upstream.status();
        let upstream_headers = upstream.headers().clone();
        let response_bytes = match upstream.bytes().await {
            Ok(bytes) => bytes,
            Err(error) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    format!("failed to read response from Vite dev server: {error}"),
                )
                    .into_response();
            }
        };

        let mut response = Response::builder().status(status);
        for (name, value) in &upstream_headers {
            if Self::is_hop_by_hop(name) {
                continue;
            }
            response = response.header(name, value);
        }
        response
            .body(Body::from(response_bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    async fn proxy_websocket(request: Request) -> Response {
        let mut upstream = match TcpStream::connect(VITE_ADDR).await {
            Ok(stream) => stream,
            Err(error) => return Self::vite_unavailable_response(&error.to_string()),
        };

        let path_and_query = request
            .uri()
            .path_and_query()
            .map_or("/", axum::http::uri::PathAndQuery::as_str)
            .to_owned();

        let mut raw_req = format!(
            "{} {path_and_query} HTTP/1.1\r\nHost: {VITE_ADDR}\r\n",
            request.method()
        );
        for (name, value) in request.headers() {
            if name == HOST {
                continue;
            }
            if let Ok(value_str) = value.to_str() {
                raw_req.push_str(name.as_str());
                raw_req.push_str(": ");
                raw_req.push_str(value_str);
                raw_req.push_str("\r\n");
            }
        }
        raw_req.push_str("\r\n");

        if let Err(error) = upstream.write_all(raw_req.as_bytes()).await {
            return Self::vite_unavailable_response(&error.to_string());
        }

        let mut header_buf = Vec::with_capacity(1024);
        let mut temp = [0_u8; 512];
        let header_end = loop {
            let read = match upstream.read(&mut temp).await {
                Ok(0) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        "Vite closed WebSocket upgrade connection prematurely",
                    )
                        .into_response();
                }
                Ok(n) => n,
                Err(error) => return Self::vite_unavailable_response(&error.to_string()),
            };
            header_buf.extend_from_slice(&temp[..read]);
            if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if header_buf.len() > 16 * 1024 {
                return (
                    StatusCode::BAD_GATEWAY,
                    "Vite WebSocket upgrade headers exceeded limit",
                )
                    .into_response();
            }
        };

        let response_head = String::from_utf8_lossy(&header_buf[..header_end]);
        let leftover = header_buf[header_end + 4..].to_vec();
        let mut lines = response_head.lines();
        let status_line = lines.next().unwrap_or_default();
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .and_then(|c| StatusCode::from_u16(c).ok())
            .unwrap_or(StatusCode::BAD_GATEWAY);

        if status_code != StatusCode::SWITCHING_PROTOCOLS {
            return (
                status_code,
                format!("Vite rejected WebSocket upgrade: {status_line}"),
            )
                .into_response();
        }

        let mut builder = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
        for line in lines {
            if let Some((name, value)) = line.split_once(':')
                && let (Ok(header_name), Ok(header_value)) = (
                    HeaderName::from_bytes(name.trim().as_bytes()),
                    HeaderValue::from_str(value.trim()),
                )
            {
                builder = builder.header(header_name, header_value);
            }
        }

        tokio::spawn(async move {
            if let Ok(client_io) = hyper::upgrade::on(request).await {
                let mut client_tokio = hyper_util::rt::TokioIo::new(client_io);
                if !leftover.is_empty() {
                    let _ = client_tokio.write_all(&leftover).await;
                }
                let _ = tokio::io::copy_bidirectional(&mut client_tokio, &mut upstream).await;
            }
        });

        builder
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    fn is_hop_by_hop(name: &HeaderName) -> bool {
        matches!(
            name.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailers"
                | "transfer-encoding"
                | "upgrade"
                | "content-length"
        )
    }

    fn vite_unavailable_response(detail: &str) -> Response {
        let body = format!(
            "Frontend dev server is unavailable at {VITE_ORIGIN}.\n\
             Start it with: cd web && pnpm dev\n\
             Details: {detail}\n"
        );
        (StatusCode::BAD_GATEWAY, body).into_response()
    }
}
