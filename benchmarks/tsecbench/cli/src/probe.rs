//! Lightweight, zero-framework read-only HTTP probe API and embedded Observatory UI
//! for `harness-tsecbench`.
//!
//! Uses only `tokio::net::TcpListener` (no `axum` / `tower-http`) so the headless evaluation
//! binary preserves its minimal dependency footprint while exposing live telemetry:
//! - `GET /` — standalone dark-mode Observatory web page
//! - `GET /healthz` — liveness/readiness JSON probe
//! - `GET /api/probe/overview` — challenge matrix, flags, and recent audit events
//! - `GET /api/probe/challenges/{code}` — structured Blackboard (Facts/Intents/Hints) + tool steps

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const PROBE_HTML: &str = include_str!("probe.html");

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthResponse {
    status: &'static str,
    uptime_secs: u64,
    state_dir: String,
    active_challenges: usize,
    observed_challenges: usize,
    solved_challenges: usize,
    correct_flags: usize,
    total_flags: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeChallengeItem {
    code: String,
    state: String,
    task_kind: Option<String>,
    intent_id: Option<String>,
    tasks_done: usize,
    facts: usize,
    intents: usize,
    hints: usize,
    completed: bool,
    elapsed_ms: u64,
    updated_at_ms: u64,
    correct_flag_count: usize,
    flag_count: usize,
    stop_reason: Option<String>,
    error: Option<String>,
    has_board: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeAuditItem {
    timestamp_ms: u64,
    kind: String,
    summary: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeOverviewResponse {
    state_dir: String,
    uptime_secs: u64,
    total_elapsed_ms: Option<u64>,
    summary_meta: Option<serde_json::Value>,
    challenges: Vec<ProbeChallengeItem>,
    recent_audit: Vec<ProbeAuditItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ParsedFactItem {
    id: String,
    text: String,
    tags: Vec<String>,
    evidence: Option<String>,
    status: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ParsedIntentItem {
    id: String,
    status: String,
    meta: String,
    description: String,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StructuredBoardView {
    source: &'static str,
    revision: Option<u64>,
    origin: String,
    goal: String,
    facts: Vec<ParsedFactItem>,
    intents: Vec<ParsedIntentItem>,
    hints: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeSessionEvent {
    timestamp_ms: u64,
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning: Option<String>,
    text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeWorkerSession {
    session_id: String,
    role_label: String,
    updated_at_ms: u64,
    events: Vec<ProbeSessionEvent>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeChallengeDetailResponse {
    code: String,
    status: Option<serde_json::Value>,
    board: Option<serde_json::Value>,
    report: Option<serde_json::Value>,
    structured_board: Option<StructuredBoardView>,
    latest_session_id: Option<String>,
    live_events: Vec<ProbeSessionEvent>,
    sessions: Vec<ProbeWorkerSession>,
}

#[derive(Debug, Deserialize)]
struct RawStatusFile {
    project_id: Option<String>,
    state: Option<String>,
    task_kind: Option<String>,
    intent_id: Option<String>,
    #[serde(default)]
    tasks_done: usize,
    #[serde(default)]
    facts: usize,
    #[serde(default)]
    intents: usize,
    #[serde(default)]
    hints: usize,
    #[serde(default)]
    completed: bool,
    #[serde(default)]
    elapsed_ms: u64,
    #[serde(default)]
    updated_at_ms: u64,
}

/// Starts the read-only HTTP probe server on `bind`, serving snapshots from `state_dir`
/// until `cancel` is triggered.
///
/// # Errors
///
/// Returns an error if binding the TCP listener fails.
pub async fn start_probe_server(
    bind: SocketAddr,
    state_dir: PathBuf,
    cancel: CancellationToken,
) -> Result<tokio::task::JoinHandle<()>> {
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("failed to bind TSecBench probe listener on {bind}"))?;
    let started_at = Instant::now();
    tracing::info!(
        bind = %bind,
        url = %format!("http://{bind}"),
        state_dir = %state_dir.display(),
        "TSecBench read-only probe server listening"
    );

    let handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _peer)) => {
                            let dir = state_dir.clone();
                            tokio::spawn(async move {
                                let _ = handle_connection(stream, &dir, started_at).await;
                            });
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "probe listener accept failed");
                        }
                    }
                }
            }
        }
    });
    Ok(handle)
}

async fn handle_connection(
    mut stream: TcpStream,
    state_dir: &Path,
    started_at: Instant,
) -> Result<()> {
    let mut buf = [0_u8; 4096];
    let n = stream.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let Some(first_line) = req.lines().next() else {
        return Ok(());
    };
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");

    if method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", "text/plain", b"").await?;
        return Ok(());
    }
    if method != "GET" {
        write_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            br#"{"error":"method not allowed"}"#,
        )
        .await?;
        return Ok(());
    }

    let uptime_secs = started_at.elapsed().as_secs();
    let dir_owned = state_dir.to_path_buf();

    match path {
        "/" | "/index.html" | "/observatory.html" => {
            if let Some(html) = read_observatory_asset("observatory.html") {
                write_response(&mut stream, "200 OK", "text/html; charset=utf-8", &html).await?;
            } else {
                write_response(
                    &mut stream,
                    "200 OK",
                    "text/html; charset=utf-8",
                    PROBE_HTML.as_bytes(),
                )
                .await?;
            }
        }
        "/healthz" => {
            let payload =
                tokio::task::spawn_blocking(move || build_health(&dir_owned, uptime_secs))
                    .await
                    .unwrap_or_else(|_| br#"{"status":"error"}"#.to_vec());
            write_response(&mut stream, "200 OK", "application/json", &payload).await?;
        }
        "/api/probe/overview" => {
            let payload =
                tokio::task::spawn_blocking(move || build_overview(&dir_owned, uptime_secs))
                    .await
                    .unwrap_or_else(|_| br#"{"error":"internal"}"#.to_vec());
            write_response(&mut stream, "200 OK", "application/json", &payload).await?;
        }
        other => {
            if let Some(code_raw) = other.strip_prefix("/api/probe/challenges/") {
                let code = code_raw.trim_end_matches('/').to_owned();
                if !is_safe_segment(&code) {
                    write_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        br#"{"error":"invalid challenge code"}"#,
                    )
                    .await?;
                    return Ok(());
                }
                let payload =
                    tokio::task::spawn_blocking(move || build_challenge_detail(&dir_owned, &code))
                        .await
                        .unwrap_or_else(|_| br#"{"error":"internal"}"#.to_vec());
                write_response(&mut stream, "200 OK", "application/json", &payload).await?;
            } else if let Some(rel) = other.strip_prefix('/')
                && let Some(bytes) = read_observatory_asset(rel)
            {
                let mime = content_type_for_path(rel);
                write_response(&mut stream, "200 OK", mime, &bytes).await?;
            } else {
                write_response(
                    &mut stream,
                    "404 Not Found",
                    "application/json",
                    br#"{"error":"not found"}"#,
                )
                .await?;
            }
        }
    }
    Ok(())
}

fn resolve_observatory_ui_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("AI_HARNESS_PROBE_UI_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir.trim());
        if p.join("observatory.html").is_file() {
            return Some(p);
        }
    }
    for candidate in ["web/dist", "/app/web/dist"] {
        let p = PathBuf::from(candidate);
        if p.join("observatory.html").is_file() {
            return Some(p);
        }
    }
    None
}

fn read_observatory_asset(rel_path: &str) -> Option<Vec<u8>> {
    if rel_path.is_empty()
        || rel_path.contains("..")
        || rel_path.contains('\\')
        || rel_path.starts_with('/')
    {
        return None;
    }
    let root = resolve_observatory_ui_dir()?;
    let full = root.join(rel_path);
    if !full.is_file() {
        return None;
    }
    fs::read(full).ok()
}

fn content_type_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("html") => "text/html; charset=utf-8",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, OPTIONS\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

fn is_safe_segment(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !raw.contains("..")
}

fn dir_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn resolve_tsec_and_root(state_dir: &Path) -> (PathBuf, PathBuf) {
    let nested = state_dir.join("tsecbench");
    if nested.is_dir() {
        (nested, state_dir.to_path_buf())
    } else {
        let parent = state_dir
            .parent()
            .map_or_else(|| state_dir.to_path_buf(), Path::to_path_buf);
        (state_dir.to_path_buf(), parent)
    }
}

fn find_board_file(tsec_dir: &Path, code: &str) -> Option<PathBuf> {
    [
        tsec_dir.join(format!("{code}.board.json")),
        tsec_dir.join(format!("board-{code}.json")),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

fn merge_summary_file(
    tsec_dir: &Path,
    map: &mut BTreeMap<String, ProbeChallengeItem>,
) -> (Option<u64>, Option<serde_json::Value>) {
    let summary_path = tsec_dir.join("summary.json");
    let Ok(raw_summary) = fs::read_to_string(&summary_path) else {
        return (None, None);
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_summary) else {
        return (None, None);
    };
    let total_elapsed_ms = val
        .get("total_elapsed_ms")
        .and_then(serde_json::Value::as_u64);
    if let Some(outcomes) = val.get("outcomes").and_then(serde_json::Value::as_array) {
        for outcome in outcomes {
            let Some(code) = outcome
                .get("unique_code")
                .and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            let correct = outcome
                .get("correct_flag_count")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            let total = outcome
                .get("flag_count")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            let tasks_run = outcome
                .get("tasks_run")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            let elapsed = outcome
                .get("elapsed_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let stop_reason = outcome
                .get("stop_reason")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned);
            let error = outcome
                .get("error")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned);
            let solved = total > 0 && correct >= total;
            let entry = map
                .entry(code.to_owned())
                .or_insert_with(|| ProbeChallengeItem {
                    code: code.to_owned(),
                    state: if solved { "solved" } else { "finished" }.to_owned(),
                    task_kind: None,
                    intent_id: None,
                    tasks_done: tasks_run,
                    facts: 0,
                    intents: 0,
                    hints: 0,
                    completed: solved,
                    elapsed_ms: elapsed,
                    updated_at_ms: dir_mtime_ms(&summary_path),
                    correct_flag_count: correct,
                    flag_count: total,
                    stop_reason: stop_reason.clone(),
                    error: error.clone(),
                    has_board: find_board_file(tsec_dir, code).is_some(),
                });
            entry.correct_flag_count = correct;
            entry.flag_count = total;
            entry.tasks_done = entry.tasks_done.max(tasks_run);
            entry.elapsed_ms = entry.elapsed_ms.max(elapsed);
            entry.stop_reason = stop_reason;
            entry.error = error;
            if solved {
                entry.completed = true;
                "solved".clone_into(&mut entry.state);
            } else if entry.state == "running_task" && entry.stop_reason.is_some() {
                "finished".clone_into(&mut entry.state);
            }
        }
    }
    let summary_meta = Some(serde_json::json!({
        "gitSha": val.get("git_sha"),
        "imageDigest": val.get("image_digest"),
        "cancelled": val.get("cancelled"),
    }));
    (total_elapsed_ms, summary_meta)
}

fn collect_challenges(
    tsec_dir: &Path,
) -> (
    Vec<ProbeChallengeItem>,
    Option<u64>,
    Option<serde_json::Value>,
) {
    let mut map: BTreeMap<String, ProbeChallengeItem> = BTreeMap::new();
    if let Ok(entries) = fs::read_dir(tsec_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(code) = fname
                .strip_prefix("status-")
                .and_then(|s| s.strip_suffix(".json"))
                && let Ok(raw_text) = fs::read_to_string(&path)
                && let Ok(parsed) = serde_json::from_str::<RawStatusFile>(&raw_text)
            {
                let normalized_code = parsed
                    .project_id
                    .as_deref()
                    .and_then(|p| p.strip_prefix("tsecbench:"))
                    .unwrap_or(code)
                    .to_owned();
                map.insert(
                    normalized_code.clone(),
                    ProbeChallengeItem {
                        code: normalized_code.clone(),
                        state: parsed.state.unwrap_or_else(|| "running".to_owned()),
                        task_kind: parsed.task_kind,
                        intent_id: parsed.intent_id,
                        tasks_done: parsed.tasks_done,
                        facts: parsed.facts,
                        intents: parsed.intents,
                        hints: parsed.hints,
                        completed: parsed.completed,
                        elapsed_ms: parsed.elapsed_ms,
                        updated_at_ms: parsed.updated_at_ms,
                        correct_flag_count: 0,
                        flag_count: 0,
                        stop_reason: None,
                        error: None,
                        has_board: find_board_file(tsec_dir, &normalized_code).is_some(),
                    },
                );
            } else if let Some(code) = fname.strip_suffix(".board.json") {
                map.entry(code.to_owned())
                    .and_modify(|item| item.has_board = true)
                    .or_insert_with(|| ProbeChallengeItem {
                        code: code.to_owned(),
                        state: "saved".to_owned(),
                        task_kind: None,
                        intent_id: None,
                        tasks_done: 0,
                        facts: 0,
                        intents: 0,
                        hints: 0,
                        completed: false,
                        elapsed_ms: 0,
                        updated_at_ms: dir_mtime_ms(&path),
                        correct_flag_count: 0,
                        flag_count: 0,
                        stop_reason: None,
                        error: None,
                        has_board: true,
                    });
            }
        }
    }

    let (total_elapsed_ms, summary_meta) = merge_summary_file(tsec_dir, &mut map);
    let mut list: Vec<ProbeChallengeItem> = map.into_values().collect();
    list.sort_by(|a, b| {
        let rank = |item: &ProbeChallengeItem| -> u8 {
            if item.state == "running_task" && !item.completed {
                0
            } else if item.completed || item.correct_flag_count > 0 {
                1
            } else {
                2
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| a.code.cmp(&b.code))
    });
    (list, total_elapsed_ms, summary_meta)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn read_recent_audit(root_dir: &Path, limit: usize) -> Vec<ProbeAuditItem> {
    let path = root_dir.join("audit.jsonl");
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for line in raw.lines().rev().take(limit * 2) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let kind = val
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("event")
            .to_owned();
        let timestamp_ms = val
            .get("timestamp_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let summary = val
            .get("data")
            .map(|d| truncate_chars(&d.to_string(), 220))
            .unwrap_or_default();
        items.push(ProbeAuditItem {
            timestamp_ms,
            kind,
            summary,
        });
        if items.len() >= limit {
            break;
        }
    }
    items.reverse();
    items
}

fn build_health(state_dir: &Path, uptime_secs: u64) -> Vec<u8> {
    let (tsec_dir, _) = resolve_tsec_and_root(state_dir);
    let (challenges, _, _) = collect_challenges(&tsec_dir);
    let resp = HealthResponse {
        status: "ok",
        uptime_secs,
        state_dir: tsec_dir.display().to_string(),
        active_challenges: challenges
            .iter()
            .filter(|c| c.state == "running_task" && !c.completed)
            .count(),
        observed_challenges: challenges.len(),
        solved_challenges: challenges
            .iter()
            .filter(|c| c.completed || c.correct_flag_count > 0)
            .count(),
        correct_flags: challenges.iter().map(|c| c.correct_flag_count).sum(),
        total_flags: challenges.iter().map(|c| c.flag_count).sum(),
    };
    serde_json::to_vec(&resp).unwrap_or_default()
}

fn build_overview(state_dir: &Path, uptime_secs: u64) -> Vec<u8> {
    let (tsec_dir, root_dir) = resolve_tsec_and_root(state_dir);
    let (challenges, total_elapsed_ms, summary_meta) = collect_challenges(&tsec_dir);
    let recent_audit = read_recent_audit(&root_dir, 60);
    let resp = ProbeOverviewResponse {
        state_dir: tsec_dir.display().to_string(),
        uptime_secs,
        total_elapsed_ms,
        summary_meta,
        challenges,
        recent_audit,
    };
    serde_json::to_vec(&resp).unwrap_or_default()
}

fn parse_board_fact(f: &serde_json::Value) -> ParsedFactItem {
    ParsedFactItem {
        id: f
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
            .to_owned(),
        text: f
            .get("description")
            .or_else(|| f.get("text"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        tags: f
            .get("tags")
            .and_then(serde_json::Value::as_array)
            .map(|t| {
                t.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        evidence: f
            .get("evidence")
            .and_then(serde_json::Value::as_array)
            .map(|e| {
                e.iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .filter(|s| !s.is_empty()),
        status: f
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("active")
            .to_owned(),
    }
}

fn parse_board_intent(it: &serde_json::Value) -> ParsedIntentItem {
    ParsedIntentItem {
        id: it
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
            .to_owned(),
        status: it
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("open")
            .to_owned(),
        meta: it
            .get("owner")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        description: it
            .get("description")
            .or_else(|| it.get("goal"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        note: it
            .get("note")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
    }
}

fn structured_from_board_json(board: &serde_json::Value) -> StructuredBoardView {
    let origin = board
        .get("origin")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let goal = board
        .get("goal")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let revision = board.get("revision").and_then(serde_json::Value::as_u64);
    let facts = board
        .get("facts")
        .and_then(serde_json::Value::as_array)
        .map(|arr| arr.iter().map(parse_board_fact).collect())
        .unwrap_or_default();
    let intents = board
        .get("intents")
        .and_then(serde_json::Value::as_array)
        .map(|arr| arr.iter().map(parse_board_intent).collect())
        .unwrap_or_default();
    let hints = board
        .get("hints")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|h| {
                    h.get("text")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    StructuredBoardView {
        source: "board.json",
        revision,
        origin,
        goal,
        facts,
        intents,
        hints,
    }
}

fn parse_live_graph_markdown(prompt: &str) -> Option<StructuredBoardView> {
    let start = prompt.find("# Graph")?;
    let tail = &prompt[start..];
    let end = tail
        .find("\n# Assigned intent")
        .or_else(|| tail.find("\n# Output contract"))
        .unwrap_or(tail.len());
    let section = &tail[..end];

    let mut revision = None;
    let mut origin_lines = Vec::new();
    let mut goal_lines = Vec::new();
    let mut facts: Vec<ParsedFactItem> = Vec::new();
    let mut intents: Vec<ParsedIntentItem> = Vec::new();
    let mut hints: Vec<String> = Vec::new();
    let mut current = "header";

    for line in section.lines() {
        if let Some(rev) = line.strip_prefix("- revision:") {
            revision = rev.trim().parse::<u64>().ok();
            continue;
        }
        if line.starts_with("## Origin") {
            current = "origin";
            continue;
        }
        if line.starts_with("## Goal") {
            current = "goal";
            continue;
        }
        if line.starts_with("## Pinned ") {
            current = "pinned";
            continue;
        }
        if line.starts_with("## Confirmed facts") {
            current = "facts";
            continue;
        }
        if line.starts_with("## Intents") {
            current = "intents";
            continue;
        }
        if line.starts_with("## Hints") {
            current = "hints";
            continue;
        }

        match current {
            "origin" => origin_lines.push(line),
            "goal" => goal_lines.push(line),
            "facts" => {
                if let Some(rest) = line.strip_prefix("- [")
                    && let Some((id, body)) = rest.split_once("] ")
                {
                    facts.push(ParsedFactItem {
                        id: id.to_owned(),
                        text: body.trim().to_owned(),
                        tags: Vec::new(),
                        evidence: None,
                        status: "active".to_owned(),
                    });
                } else if let Some(ev) = line.trim().strip_prefix("evidence:")
                    && let Some(last) = facts.last_mut()
                {
                    last.evidence = Some(ev.trim().to_owned());
                }
            }
            "intents" => {
                if let Some(rest) = line.strip_prefix("- [")
                    && let Some((id, after_id)) = rest.split_once("] ")
                {
                    let (status, meta, desc_and_note) = parse_intent_line(after_id);
                    let (description, note) = match desc_and_note.split_once(" — note: ") {
                        Some((d, n)) => (d.trim().to_owned(), Some(n.trim().to_owned())),
                        None => (desc_and_note.trim().to_owned(), None),
                    };
                    intents.push(ParsedIntentItem {
                        id: id.to_owned(),
                        status,
                        meta,
                        description,
                        note,
                    });
                }
            }
            "hints" => {
                let trimmed = line.trim();
                if !trimmed.is_empty() && trimmed != "(none yet)" {
                    hints.push(trimmed.trim_start_matches("- ").to_owned());
                }
            }
            _ => {}
        }
    }

    Some(StructuredBoardView {
        source: "live_session",
        revision,
        origin: origin_lines.join("\n").trim().to_owned(),
        goal: goal_lines.join("\n").trim().to_owned(),
        facts,
        intents,
        hints,
    })
}

fn parse_intent_line(after_id: &str) -> (String, String, &str) {
    let Some(stripped) = after_id.strip_prefix('(') else {
        return ("open".to_owned(), String::new(), after_id);
    };
    let Some((inside_paren, rest)) = stripped.split_once(')') else {
        return ("open".to_owned(), String::new(), after_id);
    };
    let status = inside_paren
        .split_whitespace()
        .next()
        .unwrap_or("open")
        .to_owned();
    let (meta, desc) = match rest.split_once(": ") {
        Some((m, d)) => (format!("({inside_paren}) {}", m.trim()), d),
        None => (format!("({inside_paren})"), rest.trim()),
    };
    (status, meta, desc)
}

fn infer_worker_role_label(prompt: &str) -> String {
    if let Some(pos) = prompt.find("# Assigned intent") {
        let tail = &prompt[pos..];
        if let Some(line) = tail.lines().nth(1) {
            if let Some(rest) = line.trim().strip_prefix('[')
                && let Some((id, _)) = rest.split_once(']')
            {
                return format!("Explore · {id}");
            }
            if let Some(rest) = line.trim().strip_prefix("- [")
                && let Some((id, _)) = rest.split_once(']')
            {
                return format!("Explore · {id}");
            }
        }
        return "Explore".to_owned();
    }
    if prompt.contains("strategic reasoner")
        || prompt.contains("propose the next")
        || prompt.contains("\"intents\"")
    {
        return "Reasoner".to_owned();
    }
    if prompt.contains("bootstrap") || prompt.contains("direct-solve") {
        return "Bootstrap".to_owned();
    }
    "Worker".to_owned()
}

fn parse_session_events<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<ProbeSessionEvent> {
    let mut events = Vec::new();
    for line in lines {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if val
            .pointer("/payload/type")
            .and_then(serde_json::Value::as_str)
            != Some("message_recorded")
        {
            continue;
        }
        let Some(role) = val
            .pointer("/payload/message/role")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        if role == "user" || role == "system" {
            continue;
        }
        let ts = val
            .get("timestamp_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let reasoning = val
            .pointer("/payload/message/reasoning")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 2400));
        let content = val
            .pointer("/payload/message/content")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim();
        let text_limit = if role == "assistant" { 1600 } else { 800 };
        let tool_calls = val
            .pointer("/payload/message/tool_calls")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|tc| {
                        let name = tc.get("name").and_then(serde_json::Value::as_str)?;
                        let args = tc
                            .get("arguments")
                            .map(|a| truncate_chars(&a.to_string(), 220))
                            .unwrap_or_default();
                        Some(format!("{name}({args})"))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if reasoning.is_none() && content.is_empty() && tool_calls.is_empty() {
            continue;
        }
        events.push(ProbeSessionEvent {
            timestamp_ms: ts,
            role: role.to_owned(),
            reasoning,
            text: truncate_chars(content, text_limit),
            tool_calls,
        });
    }
    if events.len() > 40 {
        let drain = events.len() - 40;
        events.drain(..drain);
    }
    events
}

fn collect_live_sessions(
    root_dir: &Path,
    challenge: &str,
) -> (Option<StructuredBoardView>, Vec<ProbeWorkerSession>) {
    let sessions_dir = root_dir.join("sessions");
    let Ok(entries) = fs::read_dir(&sessions_dir) else {
        return (None, Vec::new());
    };
    let mut files: Vec<(u64, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .map(|p| (dir_mtime_ms(&p), p))
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let needle = format!("- project_id: tsecbench:{challenge}");
    let alt_needle = format!("/workspace/{challenge}");
    let mut latest_board = None;
    let mut sessions = Vec::new();

    for (mtime, path) in files.into_iter().take(120) {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let mut lines = raw.lines();
        let Some(first_line) = lines.next() else {
            continue;
        };
        let Ok(first_val) = serde_json::from_str::<serde_json::Value>(first_line) else {
            continue;
        };
        let prompt = first_val
            .pointer("/payload/prompt")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !prompt.contains(&needle) && !prompt.contains(&alt_needle) {
            continue;
        }
        if latest_board.is_none() {
            latest_board = parse_live_graph_markdown(prompt);
        }
        let session_id = first_val
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let role_label = infer_worker_role_label(prompt);
        let events = parse_session_events(lines);
        sessions.push(ProbeWorkerSession {
            session_id,
            role_label,
            updated_at_ms: mtime,
            events,
        });
        if sessions.len() >= 8 {
            break;
        }
    }
    (latest_board, sessions)
}

fn pick_fresher_board(
    from_file: Option<StructuredBoardView>,
    from_live: Option<StructuredBoardView>,
) -> Option<StructuredBoardView> {
    match (from_file, from_live) {
        (Some(file_b), Some(live_b)) => {
            let file_score = (
                file_b.revision.unwrap_or(0),
                file_b.facts.len() + file_b.intents.len(),
            );
            let live_score = (
                live_b.revision.unwrap_or(0),
                live_b.facts.len() + live_b.intents.len(),
            );
            if live_score > file_score {
                Some(live_b)
            } else {
                Some(file_b)
            }
        }
        (Some(b), None) | (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn build_challenge_detail(state_dir: &Path, challenge: &str) -> Vec<u8> {
    let (tsec_dir, root_dir) = resolve_tsec_and_root(state_dir);
    let read_json = |path: PathBuf| -> Option<serde_json::Value> {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    };
    let status = read_json(tsec_dir.join(format!("status-{challenge}.json")));
    let board = find_board_file(&tsec_dir, challenge).and_then(read_json);
    let report = read_json(tsec_dir.join(format!("{challenge}.report.json")));
    let (live_board, sessions) = collect_live_sessions(&root_dir, challenge);
    let latest_session_id = sessions.first().map(|s| s.session_id.clone());
    let live_events = sessions
        .first()
        .map(|s| s.events.clone())
        .unwrap_or_default();
    let structured_board =
        pick_fresher_board(board.as_ref().map(structured_from_board_json), live_board);

    let resp = ProbeChallengeDetailResponse {
        code: challenge.to_owned(),
        status,
        board,
        report,
        structured_board,
        latest_session_id,
        live_events,
        sessions,
    };
    serde_json::to_vec(&resp).unwrap_or_default()
}
