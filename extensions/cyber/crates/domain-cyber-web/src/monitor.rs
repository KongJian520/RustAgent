//! Read-only benchmark container and run monitor endpoints for `harness serve`.
//!
//! Reads live `status-*.json`, `*.board.json`, and `summary.json` snapshots persisted under
//! `.harness/runs/<run_id>/state/tsecbench/` alongside Docker `tsec-*` container status/logs,
//! without touching or interrupting running evaluation containers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use axum::extract::{Path as AxumPath, Query};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

/// Basic status of a Docker container matching `tsec-*`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DockerContainerInfo {
    /// Container name (e.g. `tsec-run-hy41`, `tsec-vpn`).
    pub name: String,
    /// Image name/tag.
    pub image: String,
    /// Human-readable status string (e.g. `Up 12 minutes`).
    pub status: String,
    /// Short Docker state (`running`, `exited`, etc.).
    pub state: String,
}

/// Summary card for one local `.harness/runs/<run_id>` directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkRunSummaryItem {
    /// Run directory name (e.g. `task_202612xwiw7datb3`).
    pub run_id: String,
    /// Last modification timestamp in Unix milliseconds.
    pub updated_at_ms: u64,
    /// Number of challenges with live `status-*.json` files currently running.
    pub active_challenges: usize,
    /// Total distinct challenges observed in status/board/summary files.
    pub total_seen: usize,
    /// Challenges with at least one verified flag or `completed == true`.
    pub solved_count: usize,
    /// Total verified flags reported in `summary.json` (when available).
    pub correct_flag_count: usize,
    /// Total flags across reported challenges (when available).
    pub total_flag_count: usize,
    /// Whether `summary.json` has been written.
    pub has_summary: bool,
}

/// Top-level payload for `GET /api/cyber/runs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkRunsOverview {
    /// Current `tsec-*` Docker containers.
    pub containers: Vec<DockerContainerInfo>,
    /// Discovered local benchmark run directories sorted newest-first.
    pub runs: Vec<BenchmarkRunSummaryItem>,
}

/// Merged live status for a single challenge inside a benchmark run.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChallengeMonitorItem {
    /// Challenge code (e.g. `a-05`, `c-03`).
    pub code: String,
    /// Live state string (`running_task`, `completed`, `failed`, etc.).
    pub state: String,
    /// Current worker task kind (`bootstrap`, `reason`, `explore`, etc.).
    pub task_kind: Option<String>,
    /// Active intent identifier when exploring.
    pub intent_id: Option<String>,
    /// Completed worker tasks so far.
    pub tasks_done: usize,
    /// Confirmed facts count.
    pub facts: usize,
    /// Total intents count.
    pub intents: usize,
    /// Hints count.
    pub hints: usize,
    /// Whether the challenge is marked completed.
    pub completed: bool,
    /// Elapsed wall-clock time in milliseconds.
    pub elapsed_ms: u64,
    /// Last snapshot update timestamp in Unix milliseconds.
    pub updated_at_ms: u64,
    /// Verified flags count (from `summary.json` if finished).
    pub correct_flag_count: usize,
    /// Expected flags count (from `summary.json` if finished).
    pub flag_count: usize,
    /// Stop reason (from `summary.json` if finished).
    pub stop_reason: Option<String>,
    /// Error message (from `summary.json` if failed).
    pub error: Option<String>,
    /// Whether a persisted blackboard JSON file exists for inspection.
    pub has_board: bool,
}

/// Detailed payload for `GET /api/cyber/runs/{run_id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkRunDetail {
    /// Run directory identifier.
    pub run_id: String,
    /// Live `tsec-*` containers for convenient display alongside the run.
    pub containers: Vec<DockerContainerInfo>,
    /// Merged challenge statuses.
    pub challenges: Vec<ChallengeMonitorItem>,
    /// Total elapsed milliseconds from `summary.json`, if written.
    pub total_elapsed_ms: Option<u64>,
    /// Raw summary metadata (`git_sha`, `image_digest`, etc.) when present.
    pub summary_meta: Option<serde_json::Value>,
}

/// Query parameters for `GET /api/cyber/containers/{name}/logs`.
#[derive(Debug, Deserialize)]
pub(crate) struct ContainerLogsQuery {
    #[serde(default = "default_tail")]
    tail: usize,
}

const fn default_tail() -> usize {
    200
}

/// One assistant thought or tool event extracted from a live worker session JSONL.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionEventItem {
    /// Timestamp in Unix milliseconds.
    pub timestamp_ms: u64,
    /// Event role (`assistant` or `tool`).
    pub role: String,
    /// Short summary text (assistant text or truncated tool output).
    pub text: String,
    /// Optional tool calls invoked in this assistant step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<String>,
}

/// Rich inspection payload for `GET /api/cyber/runs/{run_id}/boards/{challenge}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChallengeInspectResponse {
    /// Challenge code.
    pub code: String,
    /// Live `status-{code}.json` snapshot if present.
    pub status: Option<serde_json::Value>,
    /// Persisted `{code}.board.json` if written.
    pub board: Option<serde_json::Value>,
    /// Persisted `{code}.report.json` if written.
    pub report: Option<serde_json::Value>,
    /// Live `# Graph` markdown extracted from the newest worker session for this challenge.
    pub live_graph_markdown: Option<String>,
    /// Latest worker session ID matched for this challenge.
    pub latest_session_id: Option<String>,
    /// Recent assistant / tool events from the newest worker session.
    pub live_events: Vec<LiveSessionEventItem>,
}

/// Response payload for `GET /api/cyber/containers/{name}/logs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerLogsResponse {
    /// Container name.
    pub container: String,
    /// Tail log lines (newest last).
    pub lines: Vec<String>,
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

fn runs_root() -> PathBuf {
    std::env::var_os("AI_HARNESS_RUNS_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(".harness/runs"), PathBuf::from)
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

fn query_docker_containers() -> Vec<DockerContainerInfo> {
    let Ok(output) = Command::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            "name=tsec-",
            "--format",
            "{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.State}}",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut containers: Vec<DockerContainerInfo> = stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, '\t');
            let name = parts.next()?.trim().to_owned();
            let image = parts.next()?.trim().to_owned();
            let status = parts.next()?.trim().to_owned();
            let state = parts.next()?.trim().to_owned();
            if name.is_empty() {
                return None;
            }
            Some(DockerContainerInfo {
                name,
                image,
                status,
                state,
            })
        })
        .collect();
    containers.sort_by(|a, b| a.name.cmp(&b.name));
    containers
}

fn tsecbench_dir_of(run_dir: &Path) -> PathBuf {
    let nested = run_dir.join("state").join("tsecbench");
    if nested.exists() {
        nested
    } else {
        run_dir.to_path_buf()
    }
}

fn find_board_file(tsec_dir: &Path, code: &str) -> Option<PathBuf> {
    let candidates = [
        tsec_dir.join(format!("{code}.board.json")),
        tsec_dir.join(format!("board-{code}.json")),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn merge_summary_file(
    tsec_dir: &Path,
    map: &mut BTreeMap<String, ChallengeMonitorItem>,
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
                .or_insert_with(|| ChallengeMonitorItem {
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
    Vec<ChallengeMonitorItem>,
    Option<u64>,
    Option<serde_json::Value>,
) {
    let mut map: BTreeMap<String, ChallengeMonitorItem> = BTreeMap::new();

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
                let item = ChallengeMonitorItem {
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
                };
                map.insert(normalized_code, item);
            } else if let Some(code) = fname.strip_suffix(".board.json") {
                map.entry(code.to_owned())
                    .and_modify(|item| item.has_board = true)
                    .or_insert_with(|| ChallengeMonitorItem {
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

    let mut list: Vec<ChallengeMonitorItem> = map.into_values().collect();
    list.sort_by(|a, b| {
        let rank = |item: &ChallengeMonitorItem| -> u8 {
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

pub(crate) async fn list_benchmark_runs() -> Json<BenchmarkRunsOverview> {
    let overview = tokio::task::spawn_blocking(|| {
        let containers = query_docker_containers();
        let root = runs_root();
        let mut runs = Vec::new();
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(run_id) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !is_safe_segment(run_id) {
                    continue;
                }
                let tsec_dir = tsecbench_dir_of(&path);
                let (challenges, _, _) = collect_challenges(&tsec_dir);
                let active_challenges = challenges
                    .iter()
                    .filter(|c| c.state == "running_task" && !c.completed)
                    .count();
                let solved_count = challenges
                    .iter()
                    .filter(|c| c.completed || c.correct_flag_count > 0)
                    .count();
                let correct_flag_count: usize =
                    challenges.iter().map(|c| c.correct_flag_count).sum();
                let total_flag_count: usize = challenges.iter().map(|c| c.flag_count).sum();
                let latest_update = challenges
                    .iter()
                    .map(|c| c.updated_at_ms)
                    .max()
                    .unwrap_or_else(|| dir_mtime_ms(&path));
                runs.push(BenchmarkRunSummaryItem {
                    run_id: run_id.to_owned(),
                    updated_at_ms: latest_update,
                    active_challenges,
                    total_seen: challenges.len(),
                    solved_count,
                    correct_flag_count,
                    total_flag_count,
                    has_summary: tsec_dir.join("summary.json").is_file(),
                });
            }
        }
        runs.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| b.run_id.cmp(&a.run_id))
        });
        BenchmarkRunsOverview { containers, runs }
    })
    .await
    .unwrap_or(BenchmarkRunsOverview {
        containers: Vec::new(),
        runs: Vec::new(),
    });
    Json(overview)
}

pub(crate) async fn get_benchmark_run(
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<BenchmarkRunDetail>, StatusCode> {
    if !is_safe_segment(&run_id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let run_dir = runs_root().join(&run_id);
    if !run_dir.is_dir() {
        return Err(StatusCode::NOT_FOUND);
    }
    let detail = tokio::task::spawn_blocking(move || {
        let containers = query_docker_containers();
        let tsec_dir = tsecbench_dir_of(&run_dir);
        let (challenges, total_elapsed_ms, summary_meta) = collect_challenges(&tsec_dir);
        BenchmarkRunDetail {
            run_id,
            containers,
            challenges,
            total_elapsed_ms,
            summary_meta,
        }
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(detail))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn extract_graph_section(prompt: &str) -> Option<String> {
    let start = prompt.find("# Graph")?;
    let tail = &prompt[start..];
    let end = tail
        .find("\n# Assigned intent")
        .or_else(|| tail.find("\n# Output contract"))
        .unwrap_or(tail.len());
    Some(tail[..end].trim().to_owned())
}

fn collect_live_session_for_challenge(
    run_dir: &Path,
    challenge: &str,
) -> (Option<String>, Option<String>, Vec<LiveSessionEventItem>) {
    let sessions_dir = run_dir.join("state").join("sessions");
    let Ok(entries) = fs::read_dir(&sessions_dir) else {
        return (None, None, Vec::new());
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
    for (_, path) in files.into_iter().take(60) {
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
        let session_id = first_val
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        let graph_md = extract_graph_section(prompt);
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
            let content = val
                .pointer("/payload/message/content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let tool_calls = val
                .pointer("/payload/message/tool_calls")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|tc| {
                            let name = tc.get("name").and_then(serde_json::Value::as_str)?;
                            let args = tc
                                .get("arguments")
                                .map(|a| truncate_chars(&a.to_string(), 180))
                                .unwrap_or_default();
                            Some(format!("{name}({args})"))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            events.push(LiveSessionEventItem {
                timestamp_ms: ts,
                role: role.to_owned(),
                text: truncate_chars(content.trim(), 600),
                tool_calls,
            });
        }
        if events.len() > 30 {
            let drain_count = events.len() - 30;
            events.drain(..drain_count);
        }
        return (session_id, graph_md, events);
    }
    (None, None, Vec::new())
}

pub(crate) async fn get_benchmark_board(
    AxumPath((run_id, challenge)): AxumPath<(String, String)>,
) -> Result<Json<ChallengeInspectResponse>, StatusCode> {
    if !is_safe_segment(&run_id) || !is_safe_segment(&challenge) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let run_dir = runs_root().join(&run_id);
    if !run_dir.is_dir() {
        return Err(StatusCode::NOT_FOUND);
    }
    let payload = tokio::task::spawn_blocking(move || {
        let tsec_dir = tsecbench_dir_of(&run_dir);
        let read_json = |path: PathBuf| -> Option<serde_json::Value> {
            fs::read_to_string(path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
        };
        let status = read_json(tsec_dir.join(format!("status-{challenge}.json")));
        let board = find_board_file(&tsec_dir, &challenge).and_then(read_json);
        let report = read_json(tsec_dir.join(format!("{challenge}.report.json")));
        let (latest_session_id, live_graph_markdown, live_events) =
            collect_live_session_for_challenge(&run_dir, &challenge);
        ChallengeInspectResponse {
            code: challenge,
            status,
            board,
            report,
            live_graph_markdown,
            latest_session_id,
            live_events,
        }
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(payload))
}

pub(crate) async fn get_container_logs(
    AxumPath(name): AxumPath<String>,
    Query(query): Query<ContainerLogsQuery>,
) -> Result<Json<ContainerLogsResponse>, StatusCode> {
    if !name.starts_with("tsec-") || !is_safe_segment(&name) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let tail = query.tail.clamp(10, 1000).to_string();
    let container_name = name.clone();
    let lines = tokio::task::spawn_blocking(move || {
        let Ok(output) = Command::new("docker")
            .args(["logs", "--tail", &tail, &container_name])
            .output()
        else {
            return Vec::new();
        };
        let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.stderr.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        combined.lines().map(ToOwned::to_owned).collect::<Vec<_>>()
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(ContainerLogsResponse {
        container: name,
        lines,
    }))
}
