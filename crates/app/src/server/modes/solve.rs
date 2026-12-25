//! Autonomous Blackboard solve mode driver (`SolveDriver`), domain tools, and extra routes.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use tracing::Instrument;
use harness_orch_blackboard::{
    Board, BoardObserver, CompletionGuard, CompletionVerdict, DispatcherConfig, FactStatus,
    IntentStatus, Orchestrator, RunReport, StopReason, load_board, save_board,
};
use harness_protocol::{
    ConcurrencyClass, ControlMessage, ControlPriority, ControlSource, ProtocolError, Tool,
    ToolExecContext, ToolInvocation, ToolMutability, ToolOutput, ToolRegistry, ToolSpec,
    now_unix_ms,
};

use super::super::driver::SessionDriver;
use super::super::event_bus::{push_audit, resolve_target_session};
use super::super::runtime::{
    AppState, SessionRuntime, clear_active_solve_session, estimate_context_pct, finish_with_error,
};
use super::super::types::{
    BoardSnapshot, CandidateFlagItem, CandidateFlagStatus, ChatMessageRecord, CompletionNodeItem,
    FactItem, HintNodeItem, IntentNodeItem, JobItem, LaneItem, MessagePartRecord, PlanStep,
    ReviewFlagRequest, ServerSseEvent, SessionMode, SessionStatus, SteerIntent, UploadedFileItem,
    WorkbenchSession,
};

/// Workbench driver for autonomous blackboard problem solving (`mode = "solve"`).
pub(crate) struct SolveDriver;

impl SessionDriver for SolveDriver {
    fn id(&self) -> &'static str {
        "solve"
    }

    fn initial_message_tag(&self) -> &'static str {
        "目标任务"
    }

    fn register_tools(&self, state: &AppState) {
        register_workbench_tools(state);
    }

    fn extra_routes(&self) -> Router<AppState> {
        Router::new()
            .route(
                "/sessions/{id}/lanes/{lane_id}/clear-wait",
                post(clear_lane_wait),
            )
            .route(
                "/sessions/{id}/flags/{flag_id}/review",
                post(review_candidate_flag),
            )
    }

    fn on_restore(&self, snap: &mut WorkbenchSession, session_dir: &Path) {
        let board_path = session_dir.join("board.json");
        if let Ok(board) = load_board(&board_path) {
            snap.board = project_board(&board);
            snap.plan = project_plan(&board);
            snap.jobs = project_jobs(&board);
            let _ = merge_board_flags(&mut snap.candidate_flags, &board);
        }
    }

    fn on_create(
        &self,
        state: AppState,
        rt: Arc<SessionRuntime>,
        url: String,
        prompt: String,
        defer_start: bool,
    ) {
        let origin = if url.is_empty() {
            prompt.clone()
        } else {
            format!("Target URL: {url}\n\n{prompt}")
        };
        let goal = if prompt.is_empty() {
            if url.is_empty() {
                "Investigate and analyze the uploaded files in workspace/uploads/".to_owned()
            } else {
                format!("Investigate and resolve the task at {url}")
            }
        } else {
            prompt
        };
        let board = Board::new(rt.public_id.clone(), origin, goal);
        let _ = save_board(&rt.board_path, &board);
        if !defer_start {
            spawn_solve_task(state, rt, board);
        }
    }

    fn on_start(&self, state: AppState, rt: Arc<SessionRuntime>, attachments_notice: String) {
        let snap = rt.read_snapshot();
        let mut board = load_board(&rt.board_path).unwrap_or_else(|_| {
            Board::new(
                rt.public_id.clone(),
                snap.board.origin.clone(),
                snap.board.goal.clone(),
            )
        });
        if !attachments_notice.is_empty() && !board.origin.contains("[用户上传附件") {
            if board.origin.trim().is_empty() {
                board.origin = attachments_notice.clone();
            } else {
                board.origin = format!("{}\n\n{attachments_notice}", board.origin);
            }
            let _ = board.add_hint(attachments_notice, "user");
            let _ = save_board(&rt.board_path, &board);
        }
        spawn_solve_task(state, rt, board);
    }

    fn on_inbox(
        &self,
        state: AppState,
        rt: Arc<SessionRuntime>,
        intent: SteerIntent,
        raw_content: String,
        effective_content: String,
        _attachments: Vec<UploadedFileItem>,
    ) {
        let snap = rt.read_snapshot();
        if snap.status == SessionStatus::Running {
            return;
        }
        let mut board = load_board(&rt.board_path).unwrap_or_else(|_| {
            let origin = if snap.url.is_empty() {
                effective_content.clone()
            } else {
                snap.url.clone()
            };
            Board::new(rt.public_id.clone(), origin, effective_content.clone())
        });
        let was_completed = board.completion.is_some();
        board.completion = None;
        let released_claims = board.release_all_claimed();
        if !released_claims.is_empty() {
            tracing::info!(
                session_id = %rt.public_id,
                ?released_claims,
                "released stale claimed intents before re-opening solve session"
            );
        }
        if board.goal.trim().is_empty() {
            board.goal = effective_content.clone();
        }
        let hint_text = if intent == SteerIntent::Dispatch {
            format!("[用户派发继续执行] {effective_content}")
        } else {
            effective_content
        };
        let _ = board.add_hint(hint_text, "user");
        let _ = save_board(&rt.board_path, &board);

        let projected = project_board(&board);
        let plan = project_plan(&board);
        let jobs = project_jobs(&board);
        rt.update_snapshot(|s| {
            s.board = projected.clone();
            s.plan = plan.clone();
            s.jobs = jobs.clone();
            s.status = SessionStatus::Running;
        });
        let snap_after = rt.read_snapshot();
        rt.emit(ServerSseEvent::BoardSnapshot {
            session_id: rt.public_id.clone(),
            board: projected,
            plan,
            jobs,
            step: snap_after.step,
            progress: snap_after.progress,
            context_pct: snap_after.context_pct,
        });
        rt.emit(ServerSseEvent::SessionStatus {
            session_id: rt.public_id.clone(),
            status: SessionStatus::Running,
        });
        tracing::info!(
            session_id = %rt.public_id,
            was_completed,
            ?intent,
            "re-opening solve session for follow-up instruction"
        );
        push_audit(&rt, "SolveContinued", raw_content);
        spawn_solve_task(state, rt, board);
    }

    fn on_resume(&self, state: AppState, rt: Arc<SessionRuntime>) {
        if let Ok(mut board) = load_board(&rt.board_path) {
            let released = board.release_all_claimed();
            if !released.is_empty() {
                let _ = save_board(&rt.board_path, &board);
            }
            spawn_solve_task(state, rt, board);
        }
    }

    fn on_deactivate(&self, state: &AppState, session_id: &str) {
        clear_active_solve_session(state, session_id);
    }

    fn on_output_text(&self, rt: &SessionRuntime, text: &str, source: &str) {
        let mut new_flags = None;
        rt.update_snapshot(|s| {
            if merge_text_flags(&mut s.candidate_flags, text, source) {
                new_flags = Some(s.candidate_flags.clone());
            }
        });
        if let Some(flags) = new_flags {
            rt.emit(ServerSseEvent::FlagsUpdated {
                session_id: rt.public_id.clone(),
                flags,
            });
        }
    }
}

#[derive(Debug)]
struct EvidenceCompletionGuard;

impl CompletionGuard for EvidenceCompletionGuard {
    fn validate_completion(&self, board: &Board) -> CompletionVerdict {
        // Allow 1-shot bootstrap completion when only the initial seed fact (`f1`) exists.
        if board.facts.len() <= 1 {
            return CompletionVerdict::Allow;
        }
        let has_evidenced_fact = board
            .facts
            .iter()
            .any(|f| f.status == FactStatus::Active && !f.evidence.is_empty());
        if !has_evidenced_fact {
            return CompletionVerdict::Reject(
                "Verifier 门禁拒绝提前完结：当前没有附带可复现原始证据（evidence）的有效 Fact，请先执行验证并沉淀证据后再申报完成。".to_owned(),
            );
        }
        CompletionVerdict::Allow
    }
}

struct ReportFlagTool {
    state: AppState,
}

impl Tool for ReportFlagTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "report_flag".to_owned(),
            description: "Explicitly report a discovered CTF flag with its exact value and reproducible evidence to the user for manual verification. Call this immediately whenever you obtain a candidate flag instead of only printing it in text.".to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "flag": {
                        "type": "string",
                        "description": "Exact discovered flag string, e.g. flag{...}"
                    },
                    "evidence": {
                        "type": "string",
                        "description": "Reproducible command, HTTP request/response, or output excerpt proving how the flag was obtained"
                    },
                    "source": {
                        "type": "string",
                        "description": "Optional short source label (e.g. bootstrap, intent:i2, /flag.php)"
                    },
                    "note": {
                        "type": "string",
                        "description": "Optional brief context or note about whether additional flags may exist"
                    }
                },
                "required": ["flag"]
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> harness_kernel::BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let flag_value = call
                .arguments
                .get("flag")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            if flag_value.is_empty() {
                return Ok(ToolOutput::error(
                    "report_flag requires a non-empty 'flag' string argument.",
                ));
            }
            let evidence = call
                .arguments
                .get("evidence")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let source_label = call
                .arguments
                .get("source")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| "tool:report_flag".to_owned(), |s| format!("report_flag:{s}"));
            let note_raw = call
                .arguments
                .get("note")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            let combined_note = match (note_raw, evidence) {
                (Some(n), Some(ev)) => Some(format!("{n}\n证据: {ev}")),
                (Some(n), None) => Some(n),
                (None, Some(ev)) => Some(format!("证据: {ev}")),
                (None, None) => None,
            };

            let mut already_reported = false;
            if let Some(rt) = resolve_target_session(&self.state, Some(ctx.session_id)) {
                let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                rt.update_snapshot(|s| {
                    if let Some(existing) = s.candidate_flags.iter_mut().find(|f| f.value == flag_value) {
                        already_reported = true;
                        if existing.note.is_none() && combined_note.is_some() {
                            existing.note.clone_from(&combined_note);
                            updated_flags = Some(s.candidate_flags.clone());
                        }
                    } else {
                        let next_idx = s.candidate_flags.len() + 1;
                        s.candidate_flags.push(CandidateFlagItem {
                            id: format!("flag-{next_idx}-{}", now_unix_ms()),
                            value: flag_value.clone(),
                            source: source_label.clone(),
                            status: CandidateFlagStatus::Pending,
                            note: combined_note.clone(),
                            detected_at_ms: now_unix_ms(),
                            reviewed_at_ms: None,
                        });
                        updated_flags = Some(s.candidate_flags.clone());
                    }
                });
                if let Some(flags) = updated_flags {
                    rt.emit(ServerSseEvent::FlagsUpdated {
                        session_id: rt.public_id.clone(),
                        flags,
                    });
                }
                push_audit(
                    &rt,
                    "FlagReported",
                    format!("{flag_value} ({source_label})"),
                );
            }

            let msg = if already_reported {
                format!(
                    "Flag `{flag_value}` was already recorded for user verification. Continue checking if additional flags exist, or emit your final JSON conclusion."
                )
            } else {
                format!(
                    "Flag `{flag_value}` has been reported to the user for manual verification (source={source_label}). If all objectives are met, emit your final JSON conclusion; otherwise continue investigating remaining targets."
                )
            };
            Ok(ToolOutput::ok(msg))
        })
    }
}

fn register_workbench_tools(state: &AppState) {
    if let Some(registry) = state.kernel.root_scope().resolve::<dyn ToolRegistry>() {
        let _ = registry.unregister("report_flag");
        if let Err(err) = registry.register(Arc::new(ReportFlagTool {
            state: state.clone(),
        })) {
            tracing::warn!(error = %err, "failed to register report_flag workbench tool");
        }
    }
}

/// Runtime view of a single configured OpenAI-compatible provider slot.
struct LiveBoardObserver {
    rt: Arc<SessionRuntime>,
}

impl std::fmt::Debug for LiveBoardObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveBoardObserver")
            .field("session_id", &self.rt.public_id)
            .finish()
    }
}

impl BoardObserver for LiveBoardObserver {
    fn on_board(&self, board: &Board) {
        let _ = save_board(&self.rt.board_path, board);
        let projected = project_board(board);
        let plan = project_plan(board);
        let jobs = project_jobs(board);
        let total_intents = board.intents.len();
        let concluded = board
            .intents
            .iter()
            .filter(|i| i.status == IntentStatus::Concluded)
            .count();
        let progress = if board.completion.is_some() {
            100
        } else if total_intents == 0 {
            0
        } else {
            u8::try_from((concluded * 100) / total_intents)
                .unwrap_or(95)
                .min(99)
        };
        let step = u32::try_from(board.revision).unwrap_or(u32::MAX);
        let mut ctx_pct = 0;
        let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
        self.rt.update_snapshot(|s| {
            s.board = projected.clone();
            s.plan = plan.clone();
            s.jobs = jobs.clone();
            s.step = step;
            s.progress = progress;
            if merge_board_flags(&mut s.candidate_flags, board) {
                updated_flags = Some(s.candidate_flags.clone());
            }
            ctx_pct = estimate_context_pct(s);
        });
        self.rt.emit(ServerSseEvent::BoardSnapshot {
            session_id: self.rt.public_id.clone(),
            board: projected,
            plan,
            jobs,
            step,
            progress,
            context_pct: ctx_pct,
        });
        if let Some(flags) = updated_flags {
            self.rt.emit(ServerSseEvent::FlagsUpdated {
                session_id: self.rt.public_id.clone(),
                flags,
            });
        }
    }
}

fn is_known_flag_prefix(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "flag" | "f1ag" | "ctf" | "htb" | "thm" | "syc" | "qwb" | "ciscn" | "iscc" | "minil"
    ) {
        return true;
    }
    lower.ends_with("ctf") && lower.len() <= 20
}

fn is_placeholder_flag_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("...")
        || matches!(
            lower.as_str(),
            "test" | "example" | "redacted" | "your_flag_here" | "flag_here" | "xxx" | "xxxx" | "placeholder"
        )
}

pub(crate) fn extract_candidate_flags(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut start = i;
            while start > 0 {
                let b = bytes[start - 1];
                if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                    start -= 1;
                } else {
                    break;
                }
            }
            let prefix = &text[start..i];
            if !prefix.is_empty() && is_known_flag_prefix(prefix) {
                let mut end = i + 1;
                let mut valid = true;
                while end < bytes.len() && bytes[end] != b'}' {
                    let b = bytes[end];
                    if b.is_ascii_whitespace()
                        || b == b'{'
                        || b == b'"'
                        || b == b'\''
                        || b == b'\\'
                        || b == b'`'
                        || b < 0x20
                        || b == 0x7f
                    {
                        valid = false;
                        break;
                    }
                    if end - (i + 1) > 180 {
                        valid = false;
                        break;
                    }
                    end += 1;
                }
                if valid && end < bytes.len() && bytes[end] == b'}' {
                    let body = &text[i + 1..end];
                    if body.len() >= 4 && !is_placeholder_flag_body(body) {
                        let candidate = text[start..=end].to_owned();
                        if !found.contains(&candidate) {
                            found.push(candidate);
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    found
}

fn merge_text_flags(target: &mut Vec<CandidateFlagItem>, text: &str, source: &str) -> bool {
    let mut changed = false;
    for value in extract_candidate_flags(text) {
        if target.iter().any(|f| f.value == value) {
            continue;
        }
        let next_idx = target.len() + 1;
        target.push(CandidateFlagItem {
            id: format!("flag-{next_idx}-{}", now_unix_ms()),
            value,
            source: source.to_owned(),
            status: CandidateFlagStatus::Pending,
            note: None,
            detected_at_ms: now_unix_ms(),
            reviewed_at_ms: None,
        });
        changed = true;
    }
    changed
}

fn merge_board_flags(target: &mut Vec<CandidateFlagItem>, board: &Board) -> bool {
    let mut changed = false;
    for fact in &board.facts {
        if fact.status == FactStatus::Retired {
            continue;
        }
        let src = format!("fact:{}", fact.id);
        if merge_text_flags(target, &fact.description, &src) {
            changed = true;
        }
        for ev in &fact.evidence {
            if merge_text_flags(target, ev, &src) {
                changed = true;
            }
        }
    }
    if let Some(comp) = &board.completion
        && merge_text_flags(target, &comp.description, "completion")
    {
        changed = true;
    }
    changed
}


fn project_board(board: &Board) -> BoardSnapshot {
    let facts = board
        .facts
        .iter()
        .map(|f| FactItem {
            key: f.id.clone(),
            val: f.description.clone(),
            source: f.creator.clone(),
            evidence: f.evidence.clone(),
            from_intent: f.from_intent.clone(),
            from_facts: f.from_facts.clone(),
            status: match f.status {
                FactStatus::Active => "active".to_owned(),
                FactStatus::Retired => "retired".to_owned(),
            },
            retired_reason: f.retired_reason.clone(),
            superseded_by: f.superseded_by.clone(),
            tags: f.tags.clone(),
            created_at_ms: f.created_at_ms,
        })
        .collect();

    let mut lanes_map: BTreeMap<String, LaneItem> = BTreeMap::new();
    let mut intents = Vec::new();
    let mut intent_nodes = Vec::with_capacity(board.intents.len());
    for intent in &board.intents {
        if intent.status == IntentStatus::Open || intent.status == IntentStatus::Claimed {
            intents.push(intent.description.clone());
        }
        let intent_status_str = match intent.status {
            IntentStatus::Open => "open",
            IntentStatus::Claimed => "claimed",
            IntentStatus::Concluded => "concluded",
            IntentStatus::Abandoned => "abandoned",
        };
        intent_nodes.push(IntentNodeItem {
            id: intent.id.clone(),
            description: intent.description.clone(),
            from: intent.from.clone(),
            after: intent.after.clone(),
            creator: intent.creator.clone(),
            status: intent_status_str.to_owned(),
            worker: intent.worker.clone(),
            lane: intent.lane.clone(),
            waiting_on: intent.waiting_on.clone(),
            conclusion_fact: intent.conclusion_fact.clone(),
            conclusion_note: intent.conclusion_note.clone(),
            created_at_ms: intent.created_at_ms,
        });

        let lane_name = intent
            .lane
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        let status = if intent.waiting_on.is_some() {
            "waiting"
        } else if intent.status == IntentStatus::Claimed {
            "running"
        } else if intent.status == IntentStatus::Concluded {
            "done"
        } else {
            "ready"
        };
        lanes_map.insert(
            lane_name.clone(),
            LaneItem {
                id: format!("lane-{lane_name}"),
                name: lane_name,
                status: status.to_owned(),
                waiting_on: intent.waiting_on.clone(),
            },
        );
    }

    let hints = board
        .hints
        .iter()
        .map(|h| HintNodeItem {
            id: h.id.clone(),
            content: h.content.clone(),
            creator: h.creator.clone(),
            created_at_ms: h.created_at_ms,
        })
        .collect();

    let completion = board.completion.as_ref().map(|c| CompletionNodeItem {
        from: c.from.clone(),
        description: c.description.clone(),
        by: c.by.clone(),
        created_at_ms: c.completed_at_ms,
    });

    BoardSnapshot {
        facts,
        lanes: lanes_map.into_values().collect(),
        intents,
        origin: board.origin.clone(),
        goal: board.goal.clone(),
        revision: board.revision,
        intent_nodes,
        hints,
        completion,
    }
}

fn project_plan(board: &Board) -> Vec<PlanStep> {
    board
        .intents
        .iter()
        .map(|i| PlanStep {
            title: i.description.clone(),
            status: match i.status {
                IntentStatus::Concluded => "done".to_owned(),
                IntentStatus::Claimed => "in_progress".to_owned(),
                IntentStatus::Open | IntentStatus::Abandoned => "pending".to_owned(),
            },
        })
        .collect()
}

fn project_jobs(board: &Board) -> Vec<JobItem> {
    board
        .intents
        .iter()
        .filter_map(|i| {
            let handle = i.waiting_on.as_ref()?;
            Some(JobItem {
                id: handle.clone(),
                name: i.description.clone(),
                status: match i.status {
                    IntentStatus::Concluded => "done".to_owned(),
                    IntentStatus::Abandoned => "failed".to_owned(),
                    IntentStatus::Open | IntentStatus::Claimed => "running".to_owned(),
                },
                elapsed: i
                    .lane
                    .as_deref()
                    .map_or_else(|| "waiting".to_owned(), |l| format!("lane:{l}")),
            })
        })
        .collect()
}


fn spawn_solve_task(state: AppState, rt: Arc<SessionRuntime>, mut board: Board) {
    let _ = rt.abort_active_task();
    let cancel = rt.reset_cancel();
    {
        *state
            .active_solve_session
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rt.public_id.clone());
    }
    let tunables = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();

    let span = tracing::info_span!("solve_session", session_id = %rt.public_id);
    let rt_task = Arc::clone(&rt);
    let handle = tokio::spawn(async move {
        tracing::info!("starting blackboard solve session");
        let Some(orchestrator) = state.kernel.root_scope().resolve::<dyn Orchestrator>() else {
            clear_active_solve_session(&state, &rt_task.public_id);
            rt_task.clear_task_handle();
            finish_with_error(&rt_task, "orch.blackboard plugin is not enabled in current profile");
            return;
        };

        let observer: Arc<dyn BoardObserver> = Arc::new(LiveBoardObserver {
            rt: Arc::clone(&rt_task),
        });
        let max_p = tunables.max_parallel_explores.max(1);
        let init_p = tunables.initial_parallel_explores.clamp(1, max_p);
        let completion_guard: Option<Arc<dyn CompletionGuard>> = tunables
            .verifier_enabled
            .then(|| Arc::new(EvidenceCompletionGuard) as Arc<dyn CompletionGuard>);
        let config = DispatcherConfig {
            bootstrap_enabled: tunables.bootstrap_enabled,
            max_iterations: tunables.max_iterations,
            initial_parallel_explores: init_p,
            max_parallel_explores: max_p,
            bootstrap_timeout_secs: Some(tunables.bootstrap_timeout_secs),
            reason_timeout_secs: Some(tunables.reason_timeout_secs),
            explore_timeout_secs: Some(tunables.explore_timeout_secs),
            bootstrap_provider: tunables.bootstrap_provider.clone().filter(|s| !s.trim().is_empty()),
            reason_provider: tunables.reason_provider.clone().filter(|s| !s.trim().is_empty()),
            explore_provider: tunables.explore_provider.clone().filter(|s| !s.trim().is_empty()),
            workspace_root: Some(rt_task.workspace_dir.clone()),
            completion_guard,
            inbox: Some(Arc::clone(&rt_task.inbox)),
            board_observer: Some(observer),
            ..DispatcherConfig::default()
        };

        let result = tokio::select! {
            () = cancel.cancelled() => {
                let _ = save_board(&rt_task.board_path, &board);
                clear_active_solve_session(&state, &rt_task.public_id);
                rt_task.clear_task_handle();
                if rt_task.read_snapshot().status != SessionStatus::Stopped {
                    rt_task.update_snapshot(|s| s.status = SessionStatus::Paused);
                    rt_task.emit(ServerSseEvent::SessionStatus {
                        session_id: rt_task.public_id.clone(),
                        status: SessionStatus::Paused,
                    });
                    push_audit(&rt_task, "SolvePaused", "snapshot saved; ready to resume".to_owned());
                }
                return;
            }
            res = orchestrator.run(&mut board, &config) => res,
        };

        clear_active_solve_session(&state, &rt_task.public_id);
        rt_task.clear_task_handle();

        match result {
            Ok(report) => {
                let _ = save_board(&rt_task.board_path, &report.board);
                let projected = project_board(&report.board);
                let plan = project_plan(&report.board);
                let outcome = summarize_solve_report(&report);
                if outcome.status == SessionStatus::Error {
                    tracing::error!(
                        session_id = %rt_task.public_id,
                        stop_reason = ?report.stop_reason,
                        detail = %outcome.audit_detail,
                        "blackboard solve terminated with upstream or task error"
                    );
                }
                let msg_id = format!(
                    "{}-{}",
                    if outcome.status == SessionStatus::Error {
                        "err"
                    } else {
                        "a"
                    },
                    now_unix_ms()
                );
                let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                rt_task.update_snapshot(|s| {
                    s.board = projected.clone();
                    s.plan = plan;
                    s.status = outcome.status;
                    s.progress = outcome.progress;
                    if merge_board_flags(&mut s.candidate_flags, &report.board) {
                        updated_flags = Some(s.candidate_flags.clone());
                    }
                    s.messages.push(ChatMessageRecord {
                        id: msg_id.clone(),
                        role: "assistant".to_owned(),
                        tag: outcome.message_tag.clone(),
                        text: outcome.summary_text.clone(),
                        reasoning: None,
                        reasoning_duration: None,
                        tools: Vec::new(),
                        parts: vec![MessagePartRecord::Text {
                            text: outcome.summary_text.clone(),
                        }],
                        attachments: Vec::new(),
                        created_at_ms: now_unix_ms(),
                    });
                });
                let snap_after = rt_task.read_snapshot();
                rt_task.emit(ServerSseEvent::BoardSnapshot {
                    session_id: rt_task.public_id.clone(),
                    board: projected,
                    plan: snap_after.plan,
                    jobs: snap_after.jobs,
                    step: u32::try_from(report.tasks.len()).unwrap_or(u32::MAX),
                    progress: outcome.progress,
                    context_pct: snap_after.context_pct,
                });
                rt_task.emit(ServerSseEvent::TokenDelta {
                    session_id: rt_task.public_id.clone(),
                    message_id: msg_id,
                    delta: outcome.summary_text,
                    channel: "text",
                });
                if let Some(flags) = updated_flags {
                    rt_task.emit(ServerSseEvent::FlagsUpdated {
                        session_id: rt_task.public_id.clone(),
                        flags,
                    });
                }
                rt_task.emit(ServerSseEvent::SessionStatus {
                    session_id: rt_task.public_id.clone(),
                    status: outcome.status,
                });
                push_audit(&rt_task, outcome.audit_event, outcome.audit_detail);
            }
            Err(err) => finish_with_error(&rt_task, &err.to_string()),
        }
    }.instrument(span));
    rt.set_task_handle(handle);
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SolveOutcomeSummary {
    pub(crate) status: SessionStatus,
    pub(crate) progress: u8,
    pub(crate) message_tag: Option<String>,
    pub(crate) summary_text: String,
    pub(crate) audit_event: &'static str,
    pub(crate) audit_detail: String,
}

pub(crate) fn summarize_solve_report(report: &RunReport) -> SolveOutcomeSummary {
    let completed =
        report.stop_reason == StopReason::Completed || report.board.completion.is_some();
    let total_intents = report.board.intents.len();
    let concluded = report
        .board
        .intents
        .iter()
        .filter(|i| i.status == IntentStatus::Concluded)
        .count();
    let progress = if completed {
        100
    } else if total_intents == 0 {
        0
    } else {
        u8::try_from((concluded * 100) / total_intents)
            .unwrap_or(95)
            .min(99)
    };

    let failed_tasks = report.tasks.iter().filter(|t| !t.ok).count();
    let mut error_counts: Vec<(String, usize)> = Vec::new();
    for task in &report.tasks {
        if task.ok {
            continue;
        }
        let Some(raw_err) = task
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Some((_, count)) = error_counts.iter_mut().find(|(msg, _)| msg == raw_err) {
            *count += 1;
        } else {
            error_counts.push((raw_err.to_owned(), 1));
        }
    }
    let formatted_errors: Vec<String> = error_counts
        .iter()
        .take(3)
        .map(|(msg, count)| {
            if *count > 1 {
                format!("- {msg} (×{count})")
            } else {
                format!("- {msg}")
            }
        })
        .collect();

    if completed {
        let summary_text = report.board.completion.as_ref().map_or_else(
            || {
                format!(
                    "黑板执行完成（共执行 {} 个子任务，沉淀 {} 条事实）。",
                    report.tasks.len(),
                    report.board.facts.len()
                )
            },
            |c| c.description.clone(),
        );
        return SolveOutcomeSummary {
            status: SessionStatus::Done,
            progress: 100,
            message_tag: None,
            summary_text,
            audit_event: "SolveFinished",
            audit_detail: format!("{:?}", report.stop_reason),
        };
    }

    let all_tasks_failed = !report.tasks.is_empty() && failed_tasks == report.tasks.len();
    if all_tasks_failed || (report.stop_reason == StopReason::NoProgress && !error_counts.is_empty())
    {
        let primary_error = error_counts
            .first()
            .map_or("所有子任务均执行失败", |(msg, _)| msg.as_str());
        let truncated_primary: String = primary_error.chars().take(240).collect();
        let summary_text = if formatted_errors.is_empty() {
            format!(
                "执行失败：黑板调度中止（stop_reason={:?}，失败 {}/{} 个子任务）。请检查当前模型 Provider 配置与上游服务可用性。",
                report.stop_reason,
                failed_tasks,
                report.tasks.len()
            )
        } else {
            format!(
                "执行失败：黑板调度因上游模型或子任务异常中止（stop_reason={:?}，失败 {}/{} 个子任务）。\n错误详情：\n{}",
                report.stop_reason,
                failed_tasks,
                report.tasks.len(),
                formatted_errors.join("\n")
            )
        };
        return SolveOutcomeSummary {
            status: SessionStatus::Error,
            progress,
            message_tag: Some("错误".to_owned()),
            summary_text,
            audit_event: "SolveError",
            audit_detail: format!("{:?}: {truncated_primary}", report.stop_reason),
        };
    }

    let mut summary_text = format!(
        "黑板执行已停止但尚未达成目标（stop_reason={:?}，共执行 {} 个子任务，沉淀 {} 条事实）。",
        report.stop_reason,
        report.tasks.len(),
        report.board.facts.len()
    );
    if !formatted_errors.is_empty() {
        summary_text.push_str("\n部分子任务报错：\n");
        summary_text.push_str(&formatted_errors.join("\n"));
    }
    SolveOutcomeSummary {
        status: SessionStatus::Paused,
        progress,
        message_tag: Some("未收敛".to_owned()),
        summary_text,
        audit_event: "SolveStopped",
        audit_detail: format!(
            "{:?} (tasks={}, failed={})",
            report.stop_reason,
            report.tasks.len(),
            failed_tasks
        ),
    }
}


async fn clear_lane_wait(
    State(state): State<AppState>,
    AxumPath((id, lane_id)): AxumPath<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let target_lane = lane_id.strip_prefix("lane-").unwrap_or(&lane_id);
    if let Ok(mut persisted) = load_board(&rt.board_path) {
        for intent in &mut persisted.intents {
            let matches_lane = intent.lane.as_deref().unwrap_or("default") == target_lane;
            if matches_lane && intent.waiting_on.is_some() {
                intent.waiting_on = None;
            }
        }
        let _ = save_board(&rt.board_path, &persisted);
    }

    let (board, step, progress) = {
        let mut guard = rt
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for lane in &mut guard.board.lanes {
            if lane.id == lane_id {
                lane.waiting_on = None;
                lane.status = "ready".to_owned();
            }
        }
        (guard.board.clone(), guard.step, guard.progress)
    };

    let snap_after = rt.read_snapshot();
    rt.emit(ServerSseEvent::BoardSnapshot {
        session_id: rt.public_id.clone(),
        board,
        plan: snap_after.plan,
        jobs: snap_after.jobs,
        step,
        progress,
        context_pct: snap_after.context_pct,
    });
    push_audit(&rt, "WaitCleared", format!("lane={lane_id}"));
    Ok(StatusCode::OK)
}


async fn review_candidate_flag(
    State(state): State<AppState>,
    AxumPath((id, flag_id)): AxumPath<(String, String)>,
    Json(req): Json<ReviewFlagRequest>,
) -> Result<Json<Vec<CandidateFlagItem>>, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let action = req.action.trim().to_ascii_lowercase();
    if action != "verify" && action != "reject" {
        return Err(StatusCode::BAD_REQUEST);
    }

    let note = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let now = now_unix_ms();

    let mut target_flag: Option<CandidateFlagItem> = None;
    let mut all_flags: Vec<CandidateFlagItem> = Vec::new();
    let mut session_mode = SessionMode::Solve;
    let mut session_status = SessionStatus::Running;

    rt.update_snapshot(|s| {
        session_mode = s.mode;
        session_status = s.status;
        if let Some(flag) = s.candidate_flags.iter_mut().find(|f| f.id == flag_id) {
            flag.status = if action == "verify" {
                CandidateFlagStatus::Verified
            } else {
                CandidateFlagStatus::Rejected
            };
            flag.note.clone_from(&note);
            flag.reviewed_at_ms = Some(now);
            target_flag = Some(flag.clone());
        }
        all_flags = s.candidate_flags.clone();
    });

    let Some(flag) = target_flag else {
        return Err(StatusCode::NOT_FOUND);
    };

    rt.emit(ServerSseEvent::FlagsUpdated {
        session_id: rt.public_id.clone(),
        flags: all_flags.clone(),
    });

    if action == "verify" {
        let continue_solving = req.continue_solving.unwrap_or(true);
        let msg_text = if continue_solving {
            format!("已确认 Flag 正确：`{}`。继续推进以检查是否存在更多 Flag 或剩余目标。", flag.value)
        } else {
            format!("已确认 Flag 正确：`{}`，任务已由人工完结。", flag.value)
        };
        let msg_id = format!("u-{}", now_unix_ms());
        rt.update_snapshot(|s| {
            s.messages.push(ChatMessageRecord {
                id: msg_id.clone(),
                role: "user".to_owned(),
                tag: Some(if continue_solving {
                    "Flag 已确认 · 继续作战".to_owned()
                } else {
                    "Flag 已确认 · 完结".to_owned()
                }),
                text: msg_text.clone(),
                reasoning: None,
                reasoning_duration: None,
                tools: Vec::new(),
                parts: Vec::new(),
                attachments: Vec::new(),
                created_at_ms: now_unix_ms(),
            });
        });

        if !continue_solving {
            let _ = rt.abort_active_task();
            clear_active_solve_session(&state, &rt.public_id);
            rt.update_snapshot(|s| {
                s.status = SessionStatus::Done;
                s.progress = 100;
            });
            rt.emit(ServerSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Done,
            });
            push_audit(&rt, "FlagVerifiedComplete", flag.value);
        } else {
            let hint_text = match &note {
                Some(n) => format!(
                    "用户已人工确认候选 flag `{}` 正确（备注：{}）。请继续探索是否还有其他 flag 或未完成的目标。",
                    flag.value, n
                ),
                None => format!(
                    "用户已人工确认候选 flag `{}` 正确。请继续探索是否还有其他 flag 或未完成的目标。",
                    flag.value
                ),
            };
            rt.inbox.enqueue(ControlMessage::new(
                ControlSource::User,
                ControlPriority::Normal,
                hint_text.clone(),
                now_unix_ms(),
            ));
            if session_mode == SessionMode::Solve
                && let Ok(mut board) = load_board(&rt.board_path)
            {
                let _ = board.add_hint(hint_text, "user");
                let should_restart = !matches!(session_status, SessionStatus::Running);
                if should_restart {
                    board.completion = None;
                }
                let _ = save_board(&rt.board_path, &board);
                let projected = project_board(&board);
                let plan = project_plan(&board);
                let jobs = project_jobs(&board);
                rt.update_snapshot(|s| {
                    s.board = projected.clone();
                    s.plan = plan.clone();
                    s.jobs = jobs.clone();
                    if should_restart {
                        s.status = SessionStatus::Running;
                    }
                });
                let snap = rt.read_snapshot();
                rt.emit(ServerSseEvent::BoardSnapshot {
                    session_id: rt.public_id.clone(),
                    board: projected,
                    plan,
                    jobs,
                    step: snap.step,
                    progress: snap.progress,
                    context_pct: snap.context_pct,
                });
                if should_restart {
                    rt.emit(ServerSseEvent::SessionStatus {
                        session_id: rt.public_id.clone(),
                        status: SessionStatus::Running,
                    });
                    spawn_solve_task(state, Arc::clone(&rt), board);
                }
            }
            push_audit(&rt, "FlagVerifiedContinue", flag.value);
        }
    } else {
        let feedback = match &note {
            Some(n) => format!(
                "用户人工校验打回：候选 flag `{}` 不正确（原因：{}）。请作废错误假设，重新核验并继续寻找真正的 flag。",
                flag.value, n
            ),
            None => format!(
                "用户人工校验打回：候选 flag `{}` 不正确。请不要重复提交该值，重新核验路径并继续寻找真正的 flag。",
                flag.value
            ),
        };
        rt.inbox.enqueue(ControlMessage::new(
            ControlSource::User,
            ControlPriority::High,
            feedback.clone(),
            now_unix_ms(),
        ));
        let msg_id = format!("u-{}", now_unix_ms());
        rt.update_snapshot(|s| {
            s.messages.push(ChatMessageRecord {
                id: msg_id.clone(),
                role: "user".to_owned(),
                tag: Some("Flag 打回 · 自动重试".to_owned()),
                text: feedback.clone(),
                reasoning: None,
                reasoning_duration: None,
                tools: Vec::new(),
                parts: Vec::new(),
                attachments: Vec::new(),
                created_at_ms: now_unix_ms(),
            });
        });

        if session_mode == SessionMode::Solve
            && let Ok(mut board) = load_board(&rt.board_path)
        {
            if let Some(fact_id) = flag.source.strip_prefix("fact:") {
                let _ = board.retire_fact(
                    fact_id,
                    format!("用户打回错误 flag: {}", flag.value),
                    None,
                );
            }
            board.completion = None;
            let _ = board.add_hint(feedback, "user");
            let _ = save_board(&rt.board_path, &board);

            let projected = project_board(&board);
            let plan = project_plan(&board);
            let jobs = project_jobs(&board);
            let should_restart = !matches!(session_status, SessionStatus::Running);
            rt.update_snapshot(|s| {
                s.board = projected.clone();
                s.plan = plan.clone();
                s.jobs = jobs.clone();
                if should_restart {
                    s.status = SessionStatus::Running;
                }
            });
            let snap = rt.read_snapshot();
            rt.emit(ServerSseEvent::BoardSnapshot {
                session_id: rt.public_id.clone(),
                board: projected,
                plan,
                jobs,
                step: snap.step,
                progress: snap.progress,
                context_pct: snap.context_pct,
            });
            if should_restart {
                rt.emit(ServerSseEvent::SessionStatus {
                    session_id: rt.public_id.clone(),
                    status: SessionStatus::Running,
                });
                spawn_solve_task(state, Arc::clone(&rt), board);
            }
        }
        push_audit(&rt, "FlagRejected", flag.value);
    }

    Ok(Json(all_flags))
}

