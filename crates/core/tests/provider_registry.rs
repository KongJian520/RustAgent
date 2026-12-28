use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use futures::StreamExt as _;
use harness_core::provider::{
    GenaiProvider, ProviderConfigStore, ProviderProtocol, ProviderRegistry, ResolvedModel,
};
use harness_core::{
    ChatModel, ContentPart, CredentialId, CredentialStore, ExposeSecret, FinishReason,
    MemoryCredentialStore, Message, ModelError, ModelId, ModelOptions, ModelRef, ModelRequest,
    ModelResponse, ModelStream, ModelStreamEvent, ProviderId, Role, SecretString, TokenUsage,
    ToolSpec,
};
use serde_json::{Map, Value};
use tempfile::tempdir;

const TEXT_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-1","object":"response","status":"in_progress"}}

data: {"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"hel"}

data: {"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"lo"}

data: {"type":"response.completed","response":{"id":"resp-1","object":"response","model":"test-model","status":"completed","output":[{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"hello"}]}],"usage":{"input_tokens":10,"output_tokens":4,"total_tokens":14}}}

"#;

const REASONING_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-reason","object":"response","status":"in_progress"}}

data: {"type":"response.reasoning_text.delta","output_index":0,"content_index":0,"delta":"think "}

data: {"type":"response.reasoning_text.delta","output_index":0,"content_index":0,"delta":"hard"}

data: {"type":"response.output_item.done","output_index":0,"item":{"id":"rs_1","type":"reasoning","encrypted_content":"sig-abc-123"}}

data: {"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"done"}

data: {"type":"response.completed","response":{"id":"resp-reason","object":"response","model":"test-model","status":"completed","output":[{"id":"rs_1","type":"reasoning","encrypted_content":"sig-abc-123"},{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}],"usage":{"input_tokens":8,"output_tokens":5,"total_tokens":13}}}

"#;

const MULTI_TOOL_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-tools","object":"response","status":"in_progress"}}

data: {"type":"response.output_item.added","output_index":0,"item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"current_time","arguments":""}}

data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{}"}

data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"current_time","arguments":"{}"}}

data: {"type":"response.output_item.added","output_index":1,"item":{"id":"fc_2","type":"function_call","call_id":"call_2","name":"lookup","arguments":""}}

data: {"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"k\":\"v\"}"}

data: {"type":"response.output_item.done","output_index":1,"item":{"id":"fc_2","type":"function_call","call_id":"call_2","name":"lookup","arguments":"{\"k\":\"v\"}"}}

data: {"type":"response.completed","response":{"id":"resp-tools","object":"response","model":"test-model","status":"completed","output":[],"usage":{"input_tokens":12,"output_tokens":9,"total_tokens":21}}}

"#;

const INTERRUPTED_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-cut","object":"response","status":"in_progress"}}

data: {"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"partial"}

"#;

const USAGE_DETAILS_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-usage","object":"response","status":"in_progress"}}

data: {"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"hi"}

data: {"type":"response.completed","response":{"id":"resp-usage","object":"response","model":"test-model","status":"completed","output":[{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"hi"}]}],"usage":{"input_tokens":100,"output_tokens":50,"total_tokens":150,"input_tokens_details":{"cached_tokens":40,"cache_write_tokens":10},"output_tokens_details":{"reasoning_tokens":30}}}}

"#;

const COMPLETE_JSON: &str = r#"{
  "id": "resp-complete",
  "status": "completed",
  "model": "test-model",
  "output": [
    {
      "id": "rs_1",
      "type": "reasoning",
      "encrypted_content": "enc-sig",
      "content": [{"type": "reasoning_text", "text": "step by step"}]
    },
    {
      "id": "msg_1",
      "type": "message",
      "role": "assistant",
      "content": [{"type": "output_text", "text": "hello complete"}]
    },
    {
      "type": "function_call",
      "call_id": "call_9",
      "name": "lookup",
      "arguments": "{\"query\":\"rust\"}"
    }
  ],
  "usage": {
    "input_tokens": 100,
    "output_tokens": 50,
    "total_tokens": 150,
    "input_tokens_details": {"cached_tokens": 40, "cache_write_tokens": 10},
    "output_tokens_details": {"reasoning_tokens": 30}
  }
}"#;

fn model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("test-provider").expect("provider id"),
        ModelId::new("test-model").expect("model id"),
    )
}

fn credential_id() -> CredentialId {
    CredentialId::new("test-credential").expect("credential id")
}

fn fragment(
    name: &str,
    protocol: &str,
    base_url: &str,
    credential: Option<&str>,
    enabled: bool,
) -> String {
    let credential_line = credential.map_or_default(|value| format!("credential = \"{value}\"\n"));
    let default_model_line = if enabled {
        "default_model = \"test-model\"\n"
    } else {
        ""
    };
    format!(
        r#"version = 1
name = "{name}"
protocol = "{protocol}"
base_url = "{base_url}"
{credential_line}{default_model_line}

[[models]]
id = "test-model"
name = "Test Model"
enabled = {enabled}
"#
    )
}

fn write_provider(dir: &Path, provider: &str, contents: &str) {
    fs::write(dir.join(format!("{provider}.toml")), contents).expect("write provider fragment");
}

async fn credentials_with_key(key: &str) -> Arc<MemoryCredentialStore> {
    let credentials = Arc::new(MemoryCredentialStore::new());
    credentials
        .set(&credential_id(), SecretString::from(key.to_owned()))
        .await
        .expect("set credential");
    credentials
}

fn registry(
    store: Arc<ProviderConfigStore>,
    credentials: Arc<dyn CredentialStore>,
) -> Arc<ProviderRegistry> {
    Arc::new(ProviderRegistry::new(store, credentials))
}

fn provider(
    store: Arc<ProviderConfigStore>,
    credentials: Arc<dyn CredentialStore>,
) -> GenaiProvider {
    GenaiProvider::new(registry(store, credentials)).expect("genai provider")
}

fn text_request() -> ModelRequest {
    ModelRequest {
        model: model_ref(),
        system: Some("be brief".to_owned()),
        messages: vec![Message::user("hi")],
        tools: vec![ToolSpec {
            name: "demo".to_owned(),
            description: "demo tool".to_owned(),
            schema: Value::Object(Map::new()),
        }],
        options: ModelOptions {
            max_tokens: Some(64),
            ..ModelOptions::default()
        },
    }
}

fn tool_request() -> ModelRequest {
    ModelRequest {
        model: model_ref(),
        system: None,
        messages: vec![Message::user("what time is it?")],
        tools: Vec::new(),
        options: ModelOptions::default(),
    }
}

async fn collect_stream(mut stream: ModelStream) -> (String, Option<ModelResponse>) {
    let mut text = String::new();
    let mut response = None;
    while let Some(event) = stream.next().await {
        match event.expect("stream event") {
            ModelStreamEvent::TextDelta(delta) => text.push_str(&delta),
            ModelStreamEvent::End(end) => response = Some(end),
            _ => {}
        }
    }
    (text, response)
}

fn spawn_sse_server(body: &'static str) -> (u16, Arc<Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
    let port = listener.local_addr().expect("mock provider address").port();
    let captured = Arc::new(Mutex::new(String::new()));
    let captured_for_thread = Arc::clone(&captured);

    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept mock provider");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let request = read_http_request(&mut stream);
        *captured_for_thread.lock().expect("capture lock") = request;

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("write mock response");
        let _ = stream.shutdown(Shutdown::Both);
    });

    (port, captured)
}

fn spawn_status_server(status: &'static str, body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
    let port = listener.local_addr().expect("mock provider address").port();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept mock provider");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let _ = read_http_request(&mut stream);
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("write mock response");
        let _ = stream.shutdown(Shutdown::Both);
    });
    port
}

fn spawn_json_server(body: &'static str) -> (u16, Arc<Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
    let port = listener.local_addr().expect("mock provider address").port();
    let captured = Arc::new(Mutex::new(String::new()));
    let captured_for_thread = Arc::clone(&captured);

    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept mock provider");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let request = read_http_request(&mut stream);
        *captured_for_thread.lock().expect("capture lock") = request;

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("write mock response");
        let _ = stream.shutdown(Shutdown::Both);
    });

    (port, captured)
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
        if let Some(header_end) = header_end(&data) {
            let headers = String::from_utf8_lossy(&data[..header_end]);
            let body_length = content_length(&headers).unwrap_or(0);
            if data.len() >= header_end + 4 + body_length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

fn header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(headers: &str) -> Option<usize> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

async fn error_for_status(status: &'static str) -> ModelError {
    let port = spawn_status_server(status, r#"{"error":{"message":"upstream failure"}}"#);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);
    match model.stream(text_request()).await {
        Err(error) => error,
        Ok(mut stream) => {
            while let Some(event) = stream.next().await {
                if let Err(error) = event {
                    return error;
                }
            }
            panic!("stream ended without an error");
        }
    }
}

#[tokio::test]
async fn resolve_returns_owned_model_and_typed_lookup_errors() {
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            "http://127.0.0.1:9000/v1/",
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let registry = registry(store, credentials);

    let resolved = registry.resolve(&model_ref()).await.expect("resolve model");
    assert_eq!(resolved.provider_id.as_str(), "test-provider");
    assert_eq!(resolved.model_id.as_str(), "test-model");
    assert_eq!(resolved.protocol, ProviderProtocol::OpenAiResponses);
    assert_eq!(resolved.endpoint, "http://127.0.0.1:9000/v1/");
    assert_eq!(resolved.api_key.expose_secret(), "test-key");

    let missing_provider = ModelRef::new(
        ProviderId::new("missing-provider").expect("provider id"),
        ModelId::new("test-model").expect("model id"),
    );
    assert!(matches!(
        registry.resolve(&missing_provider).await,
        Err(ModelError::ProviderNotFound { provider_id })
            if provider_id.as_str() == "missing-provider"
    ));

    let missing_model = ModelRef::new(
        ProviderId::new("test-provider").expect("provider id"),
        ModelId::new("missing-model").expect("model id"),
    );
    assert!(matches!(
        registry.resolve(&missing_model).await,
        Err(ModelError::ModelNotFound { provider_id, model_id })
            if provider_id.as_str() == "test-provider" && model_id.as_str() == "missing-model"
    ));
}

#[tokio::test]
async fn disabled_model_is_rejected() {
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            "http://127.0.0.1:9000/v1/",
            Some("test-credential"),
            false,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let registry = registry(store, credentials);

    assert!(matches!(
        registry.resolve(&model_ref()).await,
        Err(ModelError::ModelDisabled { provider_id, model_id })
            if provider_id.as_str() == "test-provider" && model_id.as_str() == "test-model"
    ));
}

#[tokio::test]
async fn missing_credential_is_unavailable() {
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            "http://127.0.0.1:9000/v1/",
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let registry = registry(store, credentials);

    assert!(matches!(
        registry.resolve(&model_ref()).await,
        Err(ModelError::CredentialUnavailable)
    ));
}

#[tokio::test]
async fn unsupported_protocols_are_rejected_explicitly() {
    for protocol in [
        "openai_chat",
        "anthropic_messages",
        "gemini_generate_content",
    ] {
        let directory = tempdir().expect("provider directory");
        write_provider(
            directory.path(),
            "test-provider",
            &fragment(
                "Test Provider",
                protocol,
                "http://127.0.0.1:9000/v1/",
                Some("test-credential"),
                true,
            ),
        );
        let store = Arc::new(ProviderConfigStore::new(directory.path()));
        let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
        let model = provider(store, credentials);

        let Err(error) = model.stream(text_request()).await else {
            panic!("{protocol} must fail with UnsupportedProtocol");
        };
        assert!(matches!(
            error,
            ModelError::UnsupportedProtocol { protocol: ref got } if got == protocol
        ));
    }
}

#[tokio::test]
async fn configuration_update_affects_new_resolves_only() {
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Original Provider",
            "openai_responses",
            "http://127.0.0.1:9000/v1/",
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let registry = registry(store, credentials);

    let before: ResolvedModel = registry
        .resolve(&model_ref())
        .await
        .expect("resolve before update");
    assert_eq!(before.endpoint, "http://127.0.0.1:9000/v1/");

    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Updated Provider With Longer Name",
            "openai_responses",
            "http://127.0.0.1:54321/v1/",
            Some("test-credential"),
            true,
        ),
    );
    let after = registry
        .resolve(&model_ref())
        .await
        .expect("resolve after update");
    assert_eq!(after.endpoint, "http://127.0.0.1:54321/v1/");
    assert_eq!(before.endpoint, "http://127.0.0.1:9000/v1/");
}

#[tokio::test]
async fn credential_rotation_applies_to_new_requests() {
    let (first_port, first_request) = spawn_sse_server(TEXT_SSE);
    let (second_port, second_request) = spawn_sse_server(TEXT_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "First Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{first_port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials = credentials_with_key("key-v1").await;
    let model = provider(store, Arc::clone(&credentials) as Arc<dyn CredentialStore>);

    let first_stream = model.stream(text_request()).await.expect("first stream");
    let _ = collect_stream(first_stream).await;
    assert!(
        first_request
            .lock()
            .expect("capture lock")
            .to_ascii_lowercase()
            .contains("authorization: bearer key-v1")
    );

    credentials
        .set(&credential_id(), SecretString::from("key-v2".to_owned()))
        .await
        .expect("rotate credential");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Second Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{second_port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let second_stream = model.stream(text_request()).await.expect("second stream");
    let _ = collect_stream(second_stream).await;
    assert!(
        second_request
            .lock()
            .expect("capture lock")
            .to_ascii_lowercase()
            .contains("authorization: bearer key-v2")
    );
}

#[tokio::test]
async fn existing_stream_keeps_resolved_configuration() {
    let (first_port, first_request) = spawn_sse_server(TEXT_SSE);
    let (second_port, second_request) = spawn_sse_server(TEXT_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "First Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{first_port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let first_stream = model.stream(text_request()).await.expect("first stream");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Second Provider With Longer Name",
            "openai_responses",
            &format!("http://127.0.0.1:{second_port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );

    let (first_text, _) = collect_stream(first_stream).await;
    assert_eq!(first_text, "hello");
    assert!(!first_request.lock().expect("capture lock").is_empty());
    assert!(second_request.lock().expect("capture lock").is_empty());

    let second_stream = model.stream(text_request()).await.expect("second stream");
    let (second_text, _) = collect_stream(second_stream).await;
    assert_eq!(second_text, "hello");
    assert!(!second_request.lock().expect("capture lock").is_empty());
}

#[tokio::test]
async fn provider_streams_responses_text_and_maps_request() {
    let (port, captured) = spawn_sse_server(TEXT_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let stream = model.stream(text_request()).await.expect("stream");
    let (text, response) = collect_stream(stream).await;
    assert_eq!(text, "hello");
    let response = response.expect("end event");
    assert_eq!(response.message.role, Role::Assistant);
    assert_eq!(response.message.text(), "hello");
    assert_eq!(
        response.usage,
        Some(TokenUsage {
            prompt_tokens: 10,
            completion_tokens: 4,
            total_tokens: 14,
            cached_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
        })
    );
    assert_eq!(response.finish_reason, Some(FinishReason::Completed));
    assert!(response.message.provider_meta.is_some());

    let captured = captured.lock().expect("capture lock");
    let (head, body) = captured.split_once("\r\n\r\n").expect("http request body");
    assert!(head.starts_with("POST /v1/responses "));
    assert!(
        head.to_ascii_lowercase()
            .contains("authorization: bearer test-key")
    );
    let body: Value = serde_json::from_str(body).expect("json request body");
    assert_eq!(body["model"], "test-model");
    assert!(body["input"].is_array());
    assert!(body["tools"].is_array());
    assert_eq!(body["stream"].as_bool(), Some(true));
}

#[tokio::test]
async fn provider_streams_reasoning_and_preserves_replay_state() {
    let (port, _) = spawn_sse_server(REASONING_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let mut stream = model.stream(text_request()).await.expect("stream");
    let mut reasoning = String::new();
    let mut text = String::new();
    let mut end_response = None;
    while let Some(event) = stream.next().await {
        match event.expect("stream event") {
            ModelStreamEvent::ReasoningDelta(delta) => reasoning.push_str(&delta),
            ModelStreamEvent::TextDelta(delta) => text.push_str(&delta),
            ModelStreamEvent::End(end) => end_response = Some(end),
            _ => {}
        }
    }

    assert_eq!(reasoning, "think hard");
    assert_eq!(text, "done");
    let response = end_response.expect("end event");
    assert!(
        response
            .message
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::Reasoning(value) if value == "think hard"))
    );
    let meta = response.message.provider_meta.expect("provider meta");
    let replay_state = meta.replay_state.expect("replay state");
    assert!(
        replay_state.to_string().contains("sig-abc-123"),
        "expected encrypted reasoning signature to be preserved in replay_state"
    );
}

#[tokio::test]
async fn provider_maps_multiple_streamed_tool_calls() {
    let (port, _) = spawn_sse_server(MULTI_TOOL_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let stream = model.stream(tool_request()).await.expect("stream");
    let (_, response) = collect_stream(stream).await;
    let response = response.expect("end event");
    let calls = response.message.tool_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].call_id, "call_1");
    assert_eq!(calls[0].name, "current_time");
    assert_eq!(calls[0].arguments, Value::Object(Map::new()));
    assert_eq!(calls[1].call_id, "call_2");
    assert_eq!(calls[1].name, "lookup");
    assert_eq!(calls[1].arguments, serde_json::json!({ "k": "v" }));
    assert_eq!(response.finish_reason, Some(FinishReason::ToolCall));
}

#[tokio::test]
async fn interrupted_stream_does_not_emit_completed_end() {
    let (port, _) = spawn_sse_server(INTERRUPTED_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let mut stream = model.stream(text_request()).await.expect("stream");
    let mut saw_end = false;
    let mut saw_error = false;
    while let Some(event) = stream.next().await {
        match event {
            Ok(ModelStreamEvent::End(_)) => saw_end = true,
            Ok(_) => {}
            Err(_) => saw_error = true,
        }
    }
    assert!(!saw_end, "interrupted stream must not emit End");
    assert!(saw_error, "interrupted stream must emit an error");
}

#[tokio::test]
async fn upstream_http_errors_map_to_domain_variants() {
    assert!(matches!(
        error_for_status("401 Unauthorized").await,
        ModelError::AuthenticationFailed
    ));
    assert!(matches!(
        error_for_status("429 Too Many Requests").await,
        ModelError::RateLimited
    ));
    assert!(matches!(
        error_for_status("503 Service Unavailable").await,
        ModelError::Upstream
    ));
}

#[tokio::test]
async fn provider_stream_maps_usage_details_without_changing_totals() {
    let (port, _) = spawn_sse_server(USAGE_DETAILS_SSE);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let stream = model.stream(text_request()).await.expect("stream");
    let (text, response) = collect_stream(stream).await;
    assert_eq!(text, "hi");
    let response = response.expect("end event");
    assert_eq!(
        response.usage,
        Some(TokenUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            cached_tokens: 40,
            cache_creation_tokens: 10,
            reasoning_tokens: 30,
        })
    );
}

#[tokio::test]
async fn provider_complete_maps_non_streaming_response_and_usage_details() {
    let (port, captured) = spawn_json_server(COMPLETE_JSON);
    let directory = tempdir().expect("provider directory");
    write_provider(
        directory.path(),
        "test-provider",
        &fragment(
            "Test Provider",
            "openai_responses",
            &format!("http://127.0.0.1:{port}/v1/"),
            Some("test-credential"),
            true,
        ),
    );
    let store = Arc::new(ProviderConfigStore::new(directory.path()));
    let credentials: Arc<dyn CredentialStore> = credentials_with_key("test-key").await;
    let model = provider(store, credentials);

    let mut request = text_request();
    request.options.capture_raw_body = Some(true);
    let response = model.complete(request).await.expect("complete response");

    assert_eq!(response.message.role, Role::Assistant);
    assert_eq!(response.message.text(), "hello complete");
    assert!(
        response
            .message
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::Reasoning(text) if text == "step by step"))
    );
    let calls = response.message.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].call_id, "call_9");
    assert_eq!(calls[0].name, "lookup");
    assert_eq!(calls[0].arguments, serde_json::json!({ "query": "rust" }));
    assert_eq!(response.finish_reason, Some(FinishReason::ToolCall));
    assert_eq!(
        response.usage,
        Some(TokenUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            cached_tokens: 40,
            cache_creation_tokens: 10,
            reasoning_tokens: 30,
        })
    );
    assert!(response.message.provider_meta.is_some());

    let captured = captured.lock().expect("capture lock");
    let (head, body) = captured.split_once("\r\n\r\n").expect("http request body");
    assert!(head.starts_with("POST /v1/responses "));
    let body: Value = serde_json::from_str(body).expect("json request body");
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["stream"].as_bool(), Some(false));
}
