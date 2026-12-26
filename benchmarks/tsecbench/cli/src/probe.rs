//! Lightweight, zero-framework read-only HTTP + sequenced SSE probe API and Observatory UI
//! for `harness-tsecbench`.
//!
//! Uses only `tokio::net::TcpListener` (no `axum` / `tower-http`) so the headless evaluation
//! binary preserves its minimal dependency footprint while exposing push-based live telemetry:
//! - `GET /` — standalone Observatory web page
//! - `GET /healthz` — liveness/readiness JSON probe
//! - `GET /api/probe/overview` — challenge matrix, flags, and recent audit events
//! - `GET /api/probe/challenges/{code}` — structured Blackboard (Facts/Intents/Hints) + worker trace
//! - `GET /api/probe/events` — sequenced SSE stream (`id: <seq>`, `Last-Event-ID`/`?after_seq=`,
//!   `ready`/`resync` control frames, and 15s keepalive)

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result};
use harness_kernel::{BusRecvError, EventSubscription};
use harness_protocol::{EventEnvelope, HarnessEvent};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

const PROBE_HTML: &str = include_str!("probe.html");
const PROBE_RING_CAPACITY: usize = 2048;
const PROBE_BROADCAST_CAPACITY: usize = 512;
const AUDIT_TAIL_BYTES: u64 = 128 * 1024;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const SSE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const WATCHER_POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
struct ProbeSequencedEvent {
    seq: u64,
    event_type: &'static str,
    data: String,
}

enum ProbeSubscribeOutcome {
    Ready {
        current_seq: u64,
        rx: broadcast::Receiver<ProbeSequencedEvent>,
    },
    Replay {
        current_seq: u64,
        replay: Vec<ProbeSequencedEvent>,
        rx: broadcast::Receiver<ProbeSequencedEvent>,
    },
    Resync {
        current_seq: u64,
        reason: &'static str,
        rx: broadcast::Receiver<ProbeSequencedEvent>,
    },
}

struct ProbeRingState {
    next_seq: u64,
    ring: VecDeque<ProbeSequencedEvent>,
}

struct ProbeEventHub {
    ring_capacity: usize,
    state: Mutex<ProbeRingState>,
    tx: broadcast::Sender<ProbeSequencedEvent>,
}

impl ProbeEventHub {
    fn new() -> Self {
        Self::with_capacity(PROBE_RING_CAPACITY)
    }

    fn with_capacity(ring_capacity: usize) -> Self {
        let cap = ring_capacity.max(1);
        let (tx, _rx) = broadcast::channel(PROBE_BROADCAST_CAPACITY);
        Self {
            ring_capacity: cap,
            state: Mutex::new(ProbeRingState {
                next_seq: 1,
                ring: VecDeque::with_capacity(cap.min(512)),
            }),
            tx,
        }
    }

    fn publish(
        &self,
        event_type: &'static str,
        payload: &serde_json::Value,
    ) -> ProbeSequencedEvent {
        let data = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let seq = guard.next_seq;
        guard.next_seq = guard.next_seq.saturating_add(1);
        let item = ProbeSequencedEvent {
            seq,
            event_type,
            data,
        };
        if guard.ring.len() >= self.ring_capacity {
            let _ = guard.ring.pop_front();
        }
        guard.ring.push_back(item.clone());
        let _ = self.tx.send(item.clone());
        item
    }

    fn subscribe(&self, after_seq: Option<u64>) -> ProbeSubscribeOutcome {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let rx = self.tx.subscribe();
        let current_seq = guard.next_seq.saturating_sub(1);

        let Some(cursor) = after_seq else {
            return ProbeSubscribeOutcome::Ready { current_seq, rx };
        };
        if cursor > current_seq {
            return ProbeSubscribeOutcome::Resync {
                current_seq,
                reason: "server_restarted",
                rx,
            };
        }
        if cursor == current_seq {
            return ProbeSubscribeOutcome::Replay {
                current_seq,
                replay: Vec::new(),
                rx,
            };
        }
        let oldest_seq = guard.ring.front().map(|e| e.seq);
        if oldest_seq.is_none_or(|oldest| cursor.saturating_add(1) < oldest) {
            return ProbeSubscribeOutcome::Resync {
                current_seq,
                reason: "buffer_evicted",
                rx,
            };
        }
        let replay = guard
            .ring
            .iter()
            .filter(|e| e.seq > cursor)
            .cloned()
            .collect();
        ProbeSubscribeOutcome::Replay {
            current_seq,
            replay,
            rx,
        }
    }

    fn latest_seq(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_seq
            .saturating_sub(1)
    }
}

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

#[derive(Clone)]
struct ProbeContext {
    state_dir: PathBuf,
    started_at: Instant,
    hub: Arc<ProbeEventHub>,
    extra_origins: Arc<Vec<String>>,
    cancel: CancellationToken,
}

/// Starts the read-only HTTP + SSE probe server on `bind`, serving snapshots and push events
/// from `state_dir` (plus an optional in-process kernel `EventSubscription`) until `cancel` fires.
///
/// # Errors
///
/// Returns an error if binding the TCP listener fails.
pub async fn start_probe_server(
    bind: SocketAddr,
    state_dir: PathBuf,
    live_bus: Option<EventSubscription<EventEnvelope>>,
    cancel: CancellationToken,
) -> Result<tokio::task::JoinHandle<()>> {
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("failed to bind TSecBench probe listener on {bind}"))?;
    let hub = Arc::new(ProbeEventHub::new());
    let extra_origins = Arc::new(parse_extra_cors_origins());

    if let Some(bus_rx) = live_bus {
        spawn_live_bus_forwarder(bus_rx, Arc::clone(&hub), cancel.clone());
    }
    spawn_state_watcher(state_dir.clone(), Arc::clone(&hub), cancel.clone());

    let ctx = ProbeContext {
        state_dir: state_dir.clone(),
        started_at: Instant::now(),
        hub,
        extra_origins,
        cancel: cancel.clone(),
    };

    tracing::info!(
        bind = %bind,
        state_dir = %state_dir.display(),
        "TSecBench read-only HTTP+SSE probe server listening"
    );

    let handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _peer)) => {
                            let conn_ctx = ctx.clone();
                            tokio::spawn(async move {
                                let _ = handle_connection(stream, &conn_ctx).await;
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

fn spawn_live_bus_forwarder(
    mut rx: EventSubscription<EventEnvelope>,
    hub: Arc<ProbeEventHub>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                res = rx.recv() => match res {
                    Ok(envelope) => {
                        let kind = match &envelope.payload {
                            HarnessEvent::MessageRecorded { .. } => Some("message_recorded"),
                            HarnessEvent::ToolCallStarted { .. } => Some("tool_call_started"),
                            HarnessEvent::ToolCallFinished { .. } => Some("tool_call_finished"),
                            HarnessEvent::TurnFinished { .. } => Some("turn_finished"),
                            _ => None,
                        };
                        if let Some(kind) = kind {
                            let _ = hub.publish(
                                "session.activity",
                                &serde_json::json!({
                                    "kind": kind,
                                    "sessionId": envelope.session_id.map(|id| id.to_string()),
                                }),
                            );
                        }
                    }
                    Err(BusRecvError::Lagged { .. }) => {
                        let _ = hub.publish("overview.updated", &serde_json::json!({}));
                    }
                    Err(_) => break,
                }
            }
        }
    });
}

fn spawn_state_watcher(state_dir: PathBuf, hub: Arc<ProbeEventHub>, cancel: CancellationToken) {
    tokio::spawn(async move {
        let (tsec_dir, root_dir) = resolve_tsec_and_root(&state_dir);
        let events_path = tsec_dir.join("events.ndjson");
        let audit_path = root_dir.join("audit.jsonl");

        let mut events_offset = file_len_or_zero(&events_path);
        let mut audit_offset = file_len_or_zero(&audit_path);
        let mut tracked_files: HashMap<String, (u64, u64)> = snapshot_status_mtimes(&tsec_dir);
        let mut ticker = tokio::time::interval(WATCHER_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    let ev_path = events_path.clone();
                    let au_path = audit_path.clone();
                    let ts_dir = tsec_dir.clone();
                    let prev_tracked = tracked_files.clone();
                    let prev_ev_off = events_offset;
                    let prev_au_off = audit_offset;

                    let scan = tokio::task::spawn_blocking(move || {
                        let (new_ev_off, ev_lines) = read_new_lines(&ev_path, prev_ev_off);
                        let (new_au_off, au_lines) = read_new_lines(&au_path, prev_au_off);
                        let (next_tracked, changed_codes, overview_changed) =
                            diff_status_mtimes(&ts_dir, &prev_tracked);
                        (new_ev_off, ev_lines, new_au_off, au_lines, next_tracked, changed_codes, overview_changed)
                    })
                    .await;

                    let Ok((
                        new_ev_off,
                        ev_lines,
                        new_au_off,
                        au_lines,
                        next_tracked,
                        changed_codes,
                        overview_changed,
                    )) = scan else {
                        continue;
                    };

                    events_offset = new_ev_off;
                    audit_offset = new_au_off;
                    tracked_files = next_tracked;

                    for line in ev_lines {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                            let code = val.get("code").and_then(serde_json::Value::as_str);
                            let _ = hub.publish(
                                "challenge.updated",
                                &serde_json::json!({ "code": code, "event": val }),
                            );
                        }
                    }

                    for line in au_lines {
                        if let Some(item) = parse_audit_line(&line)
                            && let Ok(val) = serde_json::to_value(&item)
                        {
                            let _ = hub.publish("audit.appended", &val);
                        }
                    }

                    for code in changed_codes {
                        let _ = hub.publish(
                            "challenge.updated",
                            &serde_json::json!({ "code": code }),
                        );
                    }
                    if overview_changed {
                        let _ = hub.publish("overview.updated", &serde_json::json!({}));
                    }
                }
            }
        }
    });
}

fn file_len_or_zero(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

fn read_new_lines(path: &Path, mut offset: u64) -> (u64, Vec<String>) {
    let Ok(mut file) = File::open(path) else {
        return (0, Vec::new());
    };
    let len = file.metadata().map_or(0, |m| m.len());
    if len < offset {
        offset = 0;
    }
    if len == offset {
        return (offset, Vec::new());
    }
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return (offset, Vec::new());
    }
    let mut buf = String::new();
    let Ok(read_bytes) = file.read_to_string(&mut buf) else {
        return (offset, Vec::new());
    };
    let new_offset = offset.saturating_add(u64::try_from(read_bytes).unwrap_or(0));
    let lines = buf
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    (new_offset, lines)
}

fn snapshot_status_mtimes(tsec_dir: &Path) -> HashMap<String, (u64, u64)> {
    let mut out = HashMap::new();
    let Ok(entries) = fs::read_dir(tsec_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let is_status_json = name.starts_with("status-")
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if is_status_json || name == "summary.json" {
            let meta = fs::metadata(&path).ok();
            let mtime = dir_mtime_ms(&path);
            let len = meta.map_or(0, |m| m.len());
            out.insert(name.to_owned(), (mtime, len));
        }
    }
    out
}

fn diff_status_mtimes(
    tsec_dir: &Path,
    prev: &HashMap<String, (u64, u64)>,
) -> (HashMap<String, (u64, u64)>, Vec<String>, bool) {
    let current = snapshot_status_mtimes(tsec_dir);
    let mut changed_codes = Vec::new();
    let mut overview_changed = false;
    for (name, sig) in &current {
        if prev.get(name) != Some(sig) {
            if let Some(code) = name
                .strip_prefix("status-")
                .and_then(|s| s.strip_suffix(".json"))
            {
                changed_codes.push(code.to_owned());
            } else {
                overview_changed = true;
            }
        }
    }
    (current, changed_codes, overview_changed)
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: String,
    origin: Option<String>,
    last_event_id: Option<u64>,
}

fn parse_http_request(raw: &str) -> Option<ParsedHttpRequest> {
    let mut lines = raw.lines();
    let first_line = lines.next()?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (raw_target.to_owned(), String::new()),
    };

    let mut origin = None;
    let mut last_event_id = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let val = value.trim();
            if key == "origin" && !val.is_empty() {
                origin = Some(val.to_owned());
            } else if key == "last-event-id" {
                last_event_id = val.parse::<u64>().ok();
            }
        }
    }

    Some(ParsedHttpRequest {
        method,
        path,
        query,
        origin,
        last_event_id,
    })
}

fn parse_after_seq_query(query: &str) -> Option<u64> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "after_seq"
        {
            return v.trim().parse::<u64>().ok();
        }
    }
    None
}

async fn handle_connection(mut stream: TcpStream, ctx: &ProbeContext) -> Result<()> {
    let mut buf = [0_u8; 4096];
    let n = match tokio::time::timeout(HTTP_READ_TIMEOUT, stream.read(&mut buf)).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return Err(err.into()),
        Err(_) => return Ok(()),
    };
    if n == 0 {
        return Ok(());
    }
    let req_text = String::from_utf8_lossy(&buf[..n]);
    let Some(req) = parse_http_request(&req_text) else {
        return Ok(());
    };
    let cors_origin = req
        .origin
        .as_deref()
        .filter(|o| is_allowed_origin(o, &ctx.extra_origins));

    if req.method == "OPTIONS" {
        write_response(
            &mut stream,
            "204 No Content",
            "text/plain",
            b"",
            cors_origin,
        )
        .await?;
        return Ok(());
    }
    if req.method != "GET" {
        write_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            br#"{"error":"method not allowed"}"#,
            cors_origin,
        )
        .await?;
        return Ok(());
    }

    let uptime_secs = ctx.started_at.elapsed().as_secs();
    let dir_owned = ctx.state_dir.clone();

    match req.path.as_str() {
        "/" | "/index.html" | "/observatory.html" => {
            serve_observatory_index(&mut stream, cors_origin).await?;
        }
        "/healthz" => {
            let payload =
                tokio::task::spawn_blocking(move || build_health(&dir_owned, uptime_secs))
                    .await
                    .unwrap_or_else(|_| br#"{"status":"error"}"#.to_vec());
            write_response(
                &mut stream,
                "200 OK",
                "application/json",
                &payload,
                cors_origin,
            )
            .await?;
        }
        "/api/probe/overview" => {
            let payload =
                tokio::task::spawn_blocking(move || build_overview(&dir_owned, uptime_secs))
                    .await
                    .unwrap_or_else(|_| br#"{"error":"internal"}"#.to_vec());
            write_response(
                &mut stream,
                "200 OK",
                "application/json",
                &payload,
                cors_origin,
            )
            .await?;
        }
        "/api/probe/events" => {
            let after_seq = req
                .last_event_id
                .or_else(|| parse_after_seq_query(&req.query));
            handle_sse_stream(&mut stream, ctx, after_seq, cors_origin).await?;
        }
        other => {
            route_dynamic_path(&mut stream, other, dir_owned, cors_origin).await?;
        }
    }
    Ok(())
}

async fn serve_observatory_index(stream: &mut TcpStream, cors_origin: Option<&str>) -> Result<()> {
    let body = read_observatory_asset("observatory.html");
    let bytes = body.as_deref().unwrap_or(PROBE_HTML.as_bytes());
    write_response(
        stream,
        "200 OK",
        "text/html; charset=utf-8",
        bytes,
        cors_origin,
    )
    .await
}

async fn route_dynamic_path(
    stream: &mut TcpStream,
    other: &str,
    dir_owned: PathBuf,
    cors_origin: Option<&str>,
) -> Result<()> {
    if let Some(code_raw) = other.strip_prefix("/api/probe/challenges/") {
        let code = code_raw.trim_end_matches('/').to_owned();
        if !is_safe_segment(&code) {
            write_response(
                stream,
                "400 Bad Request",
                "application/json",
                br#"{"error":"invalid challenge code"}"#,
                cors_origin,
            )
            .await?;
            return Ok(());
        }
        let payload =
            tokio::task::spawn_blocking(move || build_challenge_detail(&dir_owned, &code))
                .await
                .unwrap_or_else(|_| br#"{"error":"internal"}"#.to_vec());
        write_response(stream, "200 OK", "application/json", &payload, cors_origin).await?;
    } else if let Some(rel) = other.strip_prefix('/')
        && let Some(bytes) = read_observatory_asset(rel)
    {
        let mime = content_type_for_path(rel);
        write_response(stream, "200 OK", mime, &bytes, cors_origin).await?;
    } else {
        write_response(
            stream,
            "404 Not Found",
            "application/json",
            br#"{"error":"not found"}"#,
            cors_origin,
        )
        .await?;
    }
    Ok(())
}

async fn write_sse_frame(
    stream: &mut TcpStream,
    event_type: &str,
    seq: u64,
    data: &str,
) -> Result<()> {
    let frame = format!("event: {event_type}\nid: {seq}\ndata: {data}\n\n");
    stream.write_all(frame.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

async fn handle_sse_stream(
    stream: &mut TcpStream,
    ctx: &ProbeContext,
    after_seq: Option<u64>,
    cors_origin: Option<&str>,
) -> Result<()> {
    let cors_headers = format_cors_headers(cors_origin);
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Cache-Control: no-cache, no-store\r\n\
         Connection: keep-alive\r\n\
         X-Accel-Buffering: no\r\n\
         {cors_headers}\r\n"
    );
    stream.write_all(header.as_bytes()).await?;
    stream.flush().await?;

    let outcome = ctx.hub.subscribe(after_seq);
    let (mut last_sent_seq, mut rx) = match outcome {
        ProbeSubscribeOutcome::Ready { current_seq, rx } => {
            let data = serde_json::json!({ "latest_seq": current_seq }).to_string();
            write_sse_frame(stream, "ready", current_seq, &data).await?;
            (current_seq, rx)
        }
        ProbeSubscribeOutcome::Replay {
            current_seq,
            replay,
            rx,
        } => {
            let mut cursor = after_seq.unwrap_or(0);
            for item in replay {
                cursor = cursor.max(item.seq);
                write_sse_frame(stream, item.event_type, item.seq, &item.data).await?;
            }
            let synced = cursor.max(current_seq);
            let data = serde_json::json!({ "latest_seq": synced }).to_string();
            write_sse_frame(stream, "ready", synced, &data).await?;
            (synced, rx)
        }
        ProbeSubscribeOutcome::Resync {
            current_seq,
            reason,
            rx,
        } => {
            let data = serde_json::json!({
                "reason": reason,
                "latest_seq": current_seq,
            })
            .to_string();
            write_sse_frame(stream, "resync", current_seq, &data).await?;
            (current_seq, rx)
        }
    };

    let mut heartbeat = tokio::time::interval(SSE_HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let _ = heartbeat.tick().await;

    loop {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => break,
            _ = heartbeat.tick() => {
                if stream.write_all(b": heartbeat\n\n").await.is_err()
                    || stream.flush().await.is_err()
                {
                    break;
                }
            }
            recv = rx.recv() => match recv {
                Ok(item) => {
                    if item.seq <= last_sent_seq {
                        continue;
                    }
                    last_sent_seq = item.seq;
                    if write_sse_frame(stream, item.event_type, item.seq, &item.data).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    let latest = ctx.hub.latest_seq();
                    last_sent_seq = last_sent_seq.max(latest);
                    let data = serde_json::json!({
                        "reason": "lagged",
                        "skipped": skipped,
                        "latest_seq": latest,
                    })
                    .to_string();
                    if write_sse_frame(stream, "resync", latest, &data).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
    Ok(())
}

fn parse_extra_cors_origins() -> Vec<String> {
    std::env::var("HARNESS_CORS_ALLOW_ORIGINS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn is_allowed_origin(origin: &str, extra_origins: &[String]) -> bool {
    let trimmed = origin.trim_end_matches('/');
    if extra_origins
        .iter()
        .any(|allowed| allowed.trim_end_matches('/') == trimmed)
    {
        return true;
    }
    let Some(host_port) = trimmed
        .strip_prefix("http")
        .and_then(|s| s.strip_prefix("://"))
    else {
        return false;
    };
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|host| {
        host_port == *host
            || host_port
                .strip_prefix(host)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn format_cors_headers(cors_origin: Option<&str>) -> String {
    match cors_origin {
        Some(origin) => format!(
            "Access-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Methods: GET, OPTIONS\r\n\
             Access-Control-Allow-Headers: Last-Event-ID, Content-Type\r\n\
             Vary: Origin\r\n"
        ),
        None => String::new(),
    }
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
    cors_origin: Option<&str>,
) -> Result<()> {
    let cors_headers = format_cors_headers(cors_origin);
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         {cors_headers}\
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
            let summary_mtime = dir_mtime_ms(&summary_path);
            let is_resumed_live =
                entry.state == "running_task" && !solved && entry.updated_at_ms > summary_mtime;
            entry.correct_flag_count = correct;
            entry.flag_count = total;
            if is_resumed_live {
                entry.stop_reason = None;
                entry.error = None;
            } else {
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

fn parse_audit_line(line: &str) -> Option<ProbeAuditItem> {
    let val = serde_json::from_str::<serde_json::Value>(line).ok()?;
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
    Some(ProbeAuditItem {
        timestamp_ms,
        kind,
        summary,
    })
}

/// Reads only the trailing [`AUDIT_TAIL_BYTES`] window of `audit.jsonl` rather than the full file.
fn read_recent_audit(root_dir: &Path, limit: usize) -> Vec<ProbeAuditItem> {
    let path = root_dir.join("audit.jsonl");
    let Ok(mut file) = File::open(&path) else {
        return Vec::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let start = len.saturating_sub(AUDIT_TAIL_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut raw = String::new();
    if file.read_to_string(&mut raw).is_err() {
        return Vec::new();
    }
    let mut items = Vec::new();
    for line in raw.lines().rev().take(limit * 2) {
        if let Some(item) = parse_audit_line(line) {
            items.push(item);
            if items.len() >= limit {
                break;
            }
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
            .get("worker")
            .or_else(|| it.get("owner"))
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
            .get("conclusion_note")
            .or_else(|| it.get("note"))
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
                    h.get("content")
                        .or_else(|| h.get("text"))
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

fn parse_session_events(reader: BufReader<File>) -> Vec<ProbeSessionEvent> {
    let mut events = Vec::new();
    for line in reader.lines().map_while(Result::ok) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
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

/// Inspects only the first JSONL line of each session file to match `challenge`, avoiding
/// full-file reads for unrelated sessions.
fn collect_live_sessions(root_dir: &Path, challenge: &str) -> Vec<ProbeWorkerSession> {
    let sessions_dir = root_dir.join("sessions");
    let Ok(entries) = fs::read_dir(&sessions_dir) else {
        return Vec::new();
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
    let mut sessions = Vec::new();

    for (mtime, path) in files.into_iter().take(120) {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut reader = BufReader::new(file);
        let mut first_line = String::new();
        if reader.read_line(&mut first_line).ok().unwrap_or(0) == 0 {
            continue;
        }
        let Ok(first_val) = serde_json::from_str::<serde_json::Value>(&first_line) else {
            continue;
        };
        let prompt = first_val
            .pointer("/payload/prompt")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !prompt.contains(&needle) && !prompt.contains(&alt_needle) {
            continue;
        }
        let session_id = first_val
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let role_label = infer_worker_role_label(prompt);
        let events = parse_session_events(reader);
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
    sessions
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
    let sessions = collect_live_sessions(&root_dir, challenge);
    let latest_session_id = sessions.first().map(|s| s.session_id.clone());
    let live_events = sessions
        .first()
        .map(|s| s.events.clone())
        .unwrap_or_default();
    let structured_board = board.as_ref().map(structured_from_board_json);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_board_reads_canonical_worker_conclusion_note_and_hint_content() {
        let raw = serde_json::json!({
            "origin": "target-host:8080",
            "goal": "find flag",
            "revision": 7,
            "facts": [
                { "id": "f1", "description": "nginx 1.24", "tags": ["recon"], "status": "active" }
            ],
            "intents": [
                {
                    "id": "i1",
                    "status": "concluded",
                    "worker": "explore-1",
                    "description": "check /admin",
                    "conclusion_note": "403 forbidden"
                }
            ],
            "hints": [
                { "id": "h1", "content": "look at backup.tar.gz" }
            ]
        });

        let view = structured_from_board_json(&raw);
        assert_eq!(view.revision, Some(7));
        assert_eq!(view.intents.len(), 1);
        assert_eq!(view.intents[0].meta, "explore-1");
        assert_eq!(view.intents[0].note.as_deref(), Some("403 forbidden"));
        assert_eq!(view.hints, vec!["look at backup.tar.gz".to_owned()]);
    }

    #[test]
    fn probe_event_hub_replays_and_signals_resync() {
        let hub = ProbeEventHub::with_capacity(3);
        for i in 1..=5 {
            let _ = hub.publish(
                "challenge.updated",
                &serde_json::json!({ "code": format!("c-{i}") }),
            );
        }
        match hub.subscribe(Some(2)) {
            ProbeSubscribeOutcome::Replay { replay, .. } => {
                let seqs: Vec<u64> = replay.iter().map(|e| e.seq).collect();
                assert_eq!(seqs, vec![3, 4, 5]);
            }
            _ => panic!("expected Replay for cursor 2"),
        }
        match hub.subscribe(Some(1)) {
            ProbeSubscribeOutcome::Resync { reason, .. } => assert_eq!(reason, "buffer_evicted"),
            _ => panic!("expected Resync for evicted cursor 1"),
        }
        match hub.subscribe(Some(42)) {
            ProbeSubscribeOutcome::Resync { reason, .. } => assert_eq!(reason, "server_restarted"),
            _ => panic!("expected Resync for server restart cursor 42"),
        }
    }

    #[test]
    fn probe_cors_allowlist_restricts_to_loopback_and_extra() {
        let scheme = "http";
        let extra = vec![format!("{scheme}://127.0.0.1:9099")];
        assert!(is_allowed_origin(
            &format!("{scheme}://127.0.0.1:9090"),
            &extra
        ));
        assert!(is_allowed_origin(
            &format!("{scheme}://localhost:5173"),
            &extra
        ));
        assert!(is_allowed_origin(&format!("{scheme}://[::1]:3000"), &extra));
        assert!(is_allowed_origin(
            &format!("{scheme}://127.0.0.1:9099"),
            &extra
        ));
        assert!(!is_allowed_origin(
            &format!("{scheme}s://127.0.0.1:9090"),
            &extra
        ));
        assert!(!is_allowed_origin(
            &format!("{scheme}://localhost:abc"),
            &extra
        ));
    }
}
