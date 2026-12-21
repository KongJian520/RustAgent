//! End-to-end integration test driving a complete live HTTP + SSE multi-turn conversation
//! and live Kernel Profile hot-reconciliation without restarting the Web server.

use std::time::Duration;

use ai_harness::{boot_kernel, build_demo_profile};
use harness_kernel::ReloadMode;
use harness_protocol::SessionId;
use harness_web::BoundWebServer;
use tokio_stream::StreamExt;

async fn read_sse_until_turn_finished<B: AsRef<[u8]>>(
    stream: &mut (impl tokio_stream::Stream<Item = Result<B, reqwest::Error>> + Unpin),
) -> (String, String, bool) {
    let mut buffer = String::new();
    let mut reasoning = String::new();
    let mut content = String::new();
    let mut finished = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(chunk))) = tokio::time::timeout(remaining, stream.next()).await else {
            break;
        };
        buffer.push_str(&String::from_utf8_lossy(chunk.as_ref()));

        while let Some(idx) = buffer.find('\n') {
            let line = buffer[..idx].trim_end_matches('\r').to_owned();
            buffer.drain(..=idx);
            let Some(raw) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(raw.trim()) else {
                continue;
            };
            match val["kind"].as_str() {
                Some("reasoning_delta") => {
                    if let Some(t) = val["text"].as_str() {
                        reasoning.push_str(t);
                    }
                }
                Some("content_delta") => {
                    if let Some(t) = val["text"].as_str() {
                        content.push_str(t);
                    }
                }
                Some("turn_finished") => {
                    finished = true;
                    return (reasoning, content, finished);
                }
                _ => {}
            }
        }
    }

    (reasoning, content, finished)
}

async fn post_turn(client: &reqwest::Client, base: &str, session_id: &str, prompt: &str) {
    let resp = client
        .post(format!("{base}/api/sessions/{session_id}/turns"))
        .json(&serde_json::json!({ "prompt": prompt }))
        .send()
        .await
        .expect("post turn");
    assert_eq!(resp.status(), reqwest::StatusCode::ACCEPTED);
}

#[tokio::test]
async fn complete_http_sse_multi_turn_conversation_and_live_hot_reconcile() {
    let tmp = std::env::temp_dir().join(format!("harness-e2e-{}", SessionId::new()));
    let profile = build_demo_profile(&tmp, "127.0.0.1:0", 0).expect("build profile");
    let kernel = boot_kernel(profile).await.expect("boot kernel");

    let addr = kernel
        .root_scope()
        .require::<BoundWebServer>()
        .expect("bound server")
        .local_addr;
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. Create a new session via REST API.
    let created: serde_json::Value = client
        .post(format!("{base}/api/sessions"))
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("parse json");
    let session_id = created["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();

    // 2. Render initial console page and check Maud HTML shell + Kernel Inspector.
    let page = client
        .get(format!("{base}/sessions/{session_id}"))
        .send()
        .await
        .expect("get page")
        .text()
        .await
        .expect("read html");
    assert!(page.contains("ai-harness-rs"));
    assert!(page.contains("provider.demo"));
    assert!(page.contains("runner.react"));

    // 3. Open live SSE stream before posting turns.
    let sse_resp = client
        .get(format!("{base}/api/sessions/{session_id}/stream"))
        .send()
        .await
        .expect("connect sse");
    assert!(sse_resp.status().is_success());
    let mut sse_stream = sse_resp.bytes_stream();

    // 4. Turn 1 -> stream reasoning + answer live over SSE.
    post_turn(&client, &base, &session_id, "你好，开始完整对话测试").await;
    let (reasoning1, content1, done1) = read_sse_until_turn_finished(&mut sse_stream).await;
    assert!(done1, "turn 1 must emit turn_finished over SSE");
    assert!(reasoning1.contains("分析第 1 轮输入"));
    assert!(content1.contains("第 1 轮对话"));

    // 5. Turn 2 -> verifies multi-turn history persisted in JSONL & reloaded.
    post_turn(&client, &base, &session_id, "追问第二轮").await;
    let (_reasoning2, content2, done2) = read_sse_until_turn_finished(&mut sse_stream).await;
    assert!(done2, "turn 2 must emit turn_finished over SSE");
    assert!(content2.contains("第 2 轮对话"));

    // 6. Reload full page -> both persisted turns appear in rendered HTML!
    let reloaded_page = client
        .get(format!("{base}/sessions/{session_id}"))
        .send()
        .await
        .expect("reload page")
        .text()
        .await
        .expect("read html");
    assert!(reloaded_page.contains("你好，开始完整对话测试"));
    assert!(reloaded_page.contains("追问第二轮"));

    // 7. Hot-reconcile Profile live via HTTP API without dropping web.console.
    let active_toml = toml::to_string_pretty(&kernel.active_profile()).expect("active toml");
    let patched_toml = active_toml.replace("chunk_delay_ms = 0", "chunk_delay_ms = 5");
    let rec_resp: serde_json::Value = client
        .post(format!("{base}/api/kernel/reconcile"))
        .json(&serde_json::json!({ "toml": patched_toml }))
        .send()
        .await
        .expect("reconcile")
        .json()
        .await
        .expect("parse reconcile report");

    let reloaded: Vec<&str> = rec_resp["reloaded"]
        .as_array()
        .expect("reloaded array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let unchanged: Vec<&str> = rec_resp["unchanged"]
        .as_array()
        .expect("unchanged array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();

    assert!(reloaded.contains(&"provider.demo"));
    assert!(reloaded.contains(&"runner.react"));
    assert!(unchanged.contains(&"web.console"));

    kernel.shutdown(ReloadMode::Immediate).await;
    let _ = std::fs::remove_dir_all(&tmp);
}
