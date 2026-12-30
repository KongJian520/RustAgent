use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{
    Method, Request, StatusCode,
    header::{AUTHORIZATION, CONTENT_TYPE},
};
use futures::StreamExt as _;
use harness_app::api::router;
use harness_app::config::Config;
use harness_app::state::AppState;
use harness_core::sessions::SqliteSessionStore;
use harness_core::{
    Message, ModelId, ModelRef, PresetId, ProviderId, SessionEvent, SessionId, SessionStatus,
    SessionStore, SessionSummary, TurnId, TurnStatus,
};
use jiff::Timestamp;
use serde_json::Value;
use tempfile::tempdir;
use tower::ServiceExt as _;

fn config_for_dir(dir: &Path, db_path: &Path) -> Config {
    let credential_path = dir
        .join("credentials.toml")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let providers_dir = dir
        .join("providers.d")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let database_path = db_path.to_string_lossy().replace('\\', "\\\\");
    let presets_path = dir
        .join("presets.toml")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let raw = format!(
        r#"
ip = "127.0.0.1"
port = 18080

[log]
filter = "info"

[credentials]
path = "{credential_path}"

[providers]
dir = "{providers_dir}"

[presets]
path = "{presets_path}"

[session]
database_path = "{database_path}"

[auth]
password = "test-password"

[agent]
max_steps = 4
"#,
    );
    Config::from_toml(&raw).expect("valid config")
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, "Bearer test-password");
    let request_body = if let Some(json) = body {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Body::from(json.to_owned())
    } else {
        Body::empty()
    };
    let response = app
        .clone()
        .oneshot(builder.body(request_body).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, value)
}

async fn read_sse_frames(body: Body, count: usize) -> Vec<String> {
    let mut stream = body.into_data_stream();
    let mut buf = String::new();
    let mut frames = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while frames.len() < count {
            while let Some(pos) = buf.find("\n\n") {
                let frame = buf[..pos].to_owned();
                buf.drain(..pos + 2);
                if !frame.trim().is_empty() && !frame.starts_with(':') {
                    frames.push(frame);
                }
                if frames.len() == count {
                    return;
                }
            }
            let chunk = stream.next().await.expect("sse chunk").expect("sse ok");
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("timed out waiting for sse frames");
    frames
}

fn spawn_responses_sse_server(text: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
    let port = listener.local_addr().expect("local addr").port();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let _ = read_http_request(&mut stream);
        let body = format!(
            "data: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp-1\",\"object\":\"response\",\"status\":\"in_progress\"}}}}\n\n\
             data: {{\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"{text}\"}}\n\n\
             data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp-1\",\"object\":\"response\",\"model\":\"test-model\",\"status\":\"completed\",\"output\":[{{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{text}\"}}]}}],\"usage\":{{\"input_tokens\":5,\"output_tokens\":2,\"total_tokens\":7}}}}}}\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).expect("write");
        let _ = stream.shutdown(Shutdown::Both);
    });
    port
}

fn read_http_request(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = stream.read(&mut buffer).expect("read request");
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&data[..pos]);
            let content_len = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if data.len() >= pos + 4 + content_len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

#[tokio::test]
async fn app_state_uses_configured_sqlite_store_and_survives_restart() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("nested/data/sessions.sqlite3");
    let port = spawn_responses_sse_server("persisted-reply");

    {
        let config = config_for_dir(dir.path(), &db_path);
        let state = AppState::from_config(config).await.expect("app state A");
        let app = router(state);

        let (status, _) = send_json(
            &app,
            Method::PUT,
            "/api/credentials/mock-key",
            Some(r#"{"value":"sk-test-secret"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let provider_body = format!(
            r#"{{
                "id": "mock-openai",
                "name": "Mock OpenAI",
                "protocol": "openai_responses",
                "base_url": "http://127.0.0.1:{port}/v1/",
                "credential_id": "mock-key",
                "default_model": "test-model",
                "models": [{{"id": "test-model", "name": "Test Model", "enabled": true}}]
            }}"#
        );
        let (status, _) =
            send_json(&app, Method::POST, "/api/providers", Some(&provider_body)).await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, created) = send_json(
            &app,
            Method::POST,
            "/api/sessions",
            Some(
                r#"{"id":"persist-http","title":"Saved","preset_id":"minimal","provider_id":"mock-openai","model":"test-model"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["id"], "persist-http");
        assert_eq!(created["preset_id"], "minimal");

        let (status, _) = send_json(
            &app,
            Method::POST,
            "/api/sessions/persist-http/inbox",
            Some(r#"{"content":"hello sqlite"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (_, detail) =
                    send_json(&app, Method::GET, "/api/sessions/persist-http", None).await;
                if detail["summary"]["turn_status"] == "completed" {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("turn should complete and persist");
    }

    assert!(
        db_path.exists(),
        "expected SQLite database file to be created"
    );

    let config = config_for_dir(dir.path(), &db_path);
    let state = AppState::from_config(config).await.expect("app state B");
    let app = router(state);

    let (status, detail) = send_json(&app, Method::GET, "/api/sessions/persist-http", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["summary"]["title"], "Saved");
    assert_eq!(detail["summary"]["preset_id"], "minimal");
    assert_eq!(detail["summary"]["turn_status"], "completed");
    assert_eq!(detail["last_seq"], 5);
    assert_eq!(detail["messages"][0]["parts"][0]["text"], "hello sqlite");
    assert_eq!(detail["messages"][1]["parts"][0]["text"], "persisted-reply");
    assert_eq!(detail["usage"]["total"]["prompt_tokens"], 5);
    assert_eq!(detail["usage"]["total"]["completion_tokens"], 2);
    assert_eq!(detail["usage"]["total"]["total_tokens"], 7);
    assert_eq!(detail["usage"]["last_context"]["model_id"], "test-model");
    assert_eq!(detail["usage"]["last_context"]["usage"]["total_tokens"], 7);

    let (status, presets) = send_json(&app, Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    let presets = presets["presets"].as_array().expect("presets array");
    assert_eq!(presets.len(), 2);
    assert_eq!(presets[0]["id"], "standard");
    assert_eq!(presets[1]["id"], "minimal");

    let request = Request::builder()
        .uri("/api/sessions/persist-http/events?after_seq=0")
        .header(AUTHORIZATION, "Bearer test-password")
        .body(Body::empty())
        .expect("sse request");
    let response = app.clone().oneshot(request).await.expect("sse response");
    let frames = read_sse_frames(response.into_body(), 5).await;
    assert!(frames[0].contains("session_created"));
    assert!(frames[1].contains("turn_started"));
    assert!(frames[2].contains("model_usage_recorded"));
    assert!(frames[3].contains("message_added"));
    assert!(frames[4].contains("turn_completed"));
    assert!(frames[4].contains("id: 5") || frames[4].contains("id:5"));
}

#[tokio::test]
async fn app_start_fails_when_database_path_is_directory() {
    let dir = tempdir().expect("tempdir");
    let db_dir = dir.path().join("db-as-dir");
    fs::create_dir_all(&db_dir).expect("create directory");

    let config = config_for_dir(dir.path(), &db_dir);
    let Err(error) = AppState::from_config(config).await else {
        panic!("directory database path must fail");
    };
    assert!(
        format!("{error:#}").contains("failed to open session database"),
        "unexpected error: {error:#}"
    );
}

#[tokio::test]
async fn app_start_fails_when_database_parent_cannot_be_created() {
    let dir = tempdir().expect("tempdir");
    let blocker_file = dir.path().join("not-a-dir");
    fs::write(&blocker_file, "file").expect("write blocker file");
    let db_path = blocker_file.join("sessions.sqlite3");

    let config = config_for_dir(dir.path(), &db_path);
    let Err(error) = AppState::from_config(config).await else {
        panic!("invalid parent path must fail");
    };
    assert!(
        format!("{error:#}").contains("failed to open session database"),
        "unexpected error: {error:#}"
    );
}

#[tokio::test]
async fn app_start_recovers_interrupted_turn_via_durable_event_idempotently() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("recover-app.sqlite3");
    let session_id = SessionId::new("crash-http").expect("session id");
    let turn_id = TurnId::new("turn-crashed").expect("turn id");

    {
        let store = SqliteSessionStore::open(&db_path)
            .await
            .expect("open store");
        let now = Timestamp::now();
        store
            .create_session(SessionSummary {
                id: session_id.clone(),
                preset_id: PresetId::default(),
                workspace_root: std::path::PathBuf::from("."),
                extra_roots: Vec::new(),
                system_prompt_override: None,
                title: Some("Interrupted".to_owned()),
                status: SessionStatus::Active,
                turn_status: TurnStatus::Idle,
                model: ModelRef::new(
                    ProviderId::new("openai").expect("provider"),
                    ModelId::new("gpt-test").expect("model"),
                ),
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("create");
        store
            .append_event(
                &session_id,
                SessionEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    user_message: Message::user("mid-flight"),
                },
            )
            .await
            .expect("start turn");
    }

    // First AppState boot recovers the running turn and exposes the TurnFailed event over SSE.
    {
        let state = AppState::from_config(config_for_dir(dir.path(), &db_path))
            .await
            .expect("app state #1");
        let app = router(state);

        let (status, detail) = send_json(&app, Method::GET, "/api/sessions/crash-http", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["summary"]["turn_status"], "failed");
        assert_eq!(detail["last_seq"], 3);

        let request = Request::builder()
            .uri("/api/sessions/crash-http/events?after_seq=2")
            .header(AUTHORIZATION, "Bearer test-password")
            .body(Body::empty())
            .expect("sse request");
        let response = app.clone().oneshot(request).await.expect("sse response");
        let frames = read_sse_frames(response.into_body(), 1).await;
        assert!(frames[0].contains("id: 3") || frames[0].contains("id:3"));
        assert!(frames[0].contains("turn_failed"));
        assert!(frames[0].contains("turn-crashed"));
        assert!(frames[0].contains("runtime restarted before turn completed"));
    }

    // Second AppState boot is idempotent: last_seq stays 3.
    let state = AppState::from_config(config_for_dir(dir.path(), &db_path))
        .await
        .expect("app state #2");
    let app = router(state);
    let (status, detail) = send_json(&app, Method::GET, "/api/sessions/crash-http", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["last_seq"], 3);
}
