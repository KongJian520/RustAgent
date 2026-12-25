//! Cyber web workbench extension: [`SolveDriver`], `report_flag` tool, candidate-flag
//! review HTTP routes, and security-domain worker roster defaults.
//!
//! Interacts with `ai-harness` exclusively through the controlled capability handles
//! [`WorkbenchContext`] and [`SessionHandle`] without accessing internal server locks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ai_harness::server::{
    BoardSnapshot, ChatMessageRecord, CompletionNodeItem, CoreSseEvent, DispatcherTunables,
    FactItem, HintNodeItem, IntentNodeItem, JobItem, LaneItem, PlanStep, ServerSseEvent,
    SessionDriver, SessionHandle, SessionMode, SessionStatus, SteerIntent, UploadedFileItem,
    WorkbenchContext, WorkbenchSession, WorkerRoleConfig,
};
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use harness_domain_cyber::{CandidateFlagItem, CandidateFlagStatus, extract_candidate_flags};
use harness_orch_blackboard::{
    Board, BoardObserver, CompletionGuard, CompletionVerdict, DispatcherConfig, FactStatus,
    IntentStatus, Orchestrator, RunReport, StopReason, load_board, save_board,
};
use harness_protocol::{
    ConcurrencyClass, ControlPriority, ProtocolError, Tool, ToolExecContext, ToolInvocation,
    ToolMutability, ToolOutput, ToolSpec, now_unix_ms,
};
use serde::Deserialize;
use tracing::Instrument;

const CANDIDATE_FLAGS_KEY: &str = "candidateFlags";

/// Canonical driver mode identifier for Cyber autonomous blackboard solving.
pub const SOLVE_MODE_ID: &str = "solve";

/// Returns Cyber-oriented default [`DispatcherTunables`] with Recon/Solver/Verifier worker roles.
#[must_use]
pub fn cyber_default_dispatcher_tunables() -> DispatcherTunables {
    DispatcherTunables {
        worker_roster: vec![
            WorkerRoleConfig {
                id: "worker-recon".to_owned(),
                name: "侦察枚举 (Recon)".to_owned(),
                role: "recon".to_owned(),
                provider: None,
                model: None,
                lane: "recon".to_owned(),
                concurrency: 1,
                prompt_addon: "优先枚举端点、协议、版本与隐藏入口，并沉淀带原始证据的 Fact。"
                    .to_owned(),
                enabled: true,
            },
            WorkerRoleConfig {
                id: "worker-solver".to_owned(),
                name: "核心攻防 (Solver)".to_owned(),
                role: "solver".to_owned(),
                provider: None,
                model: None,
                lane: "exploit".to_owned(),
                concurrency: 2,
                prompt_addon: "基于已确认的 Fact 构造可复现验证脚本与利用链，不重复走已作废假设。"
                    .to_owned(),
                enabled: true,
            },
            WorkerRoleConfig {
                id: "worker-verifier".to_owned(),
                name: "核验防误报 (Verifier)".to_owned(),
                role: "verifier".to_owned(),
                provider: None,
                model: None,
                lane: "verify".to_owned(),
                concurrency: 1,
                prompt_addon: "独立复现候选 Flag 与结论证据链，过滤假阳性并检查是否存在多 Flag。"
                    .to_owned(),
                enabled: true,
            },
        ],
        ..DispatcherTunables::default()
    }
}

/// Workbench driver for Cyber autonomous blackboard problem solving (`mode = "solve"`).
pub struct SolveDriver;

impl SessionDriver for SolveDriver {
    fn id(&self) -> &'static str {
        SOLVE_MODE_ID
    }

    fn initial_message_tag(&self) -> &'static str {
        "目标任务"
    }

    fn register_tools(&self, ctx: &WorkbenchContext) {
        ctx.register_tool(Arc::new(ReportFlagTool { ctx: ctx.clone() }));
    }

    fn extra_routes(&self, ctx: WorkbenchContext) -> Router {
        Router::new()
            .route(
                "/sessions/{id}/lanes/{lane_id}/clear-wait",
                post(clear_lane_wait),
            )
            .route(
                "/sessions/{id}/flags/{flag_id}/review",
                post(review_candidate_flag),
            )
            .with_state(ctx)
    }

    fn on_restore(&self, snap: &mut WorkbenchSession, session_dir: &Path) {
        let board_path = session_dir.join("board.json");
        if let Ok(board) = load_board(&board_path) {
            snap.board = project_board(&board);
            snap.plan = project_plan(&board);
            snap.jobs = project_jobs(&board);
            let mut flags = read_candidate_flags(snap);
            if merge_board_flags(&mut flags, &board) {
                write_candidate_flags(snap, &flags);
            }
        }
    }

    fn on_create(
        &self,
        ctx: WorkbenchContext,
        session: SessionHandle,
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
        let board = Board::new(session.public_id().to_owned(), origin, goal);
        let _ = save_board(&board_path(&session), &board);
        if !defer_start {
            spawn_solve_task(ctx, &session, board);
        }
    }

    fn on_start(&self, ctx: WorkbenchContext, session: SessionHandle, attachments_notice: String) {
        let snap = session.read_snapshot();
        let path = board_path(&session);
        let mut board = load_board(&path).unwrap_or_else(|_| {
            Board::new(
                session.public_id().to_owned(),
                snap.board.origin.clone(),
                snap.board.goal.clone(),
            )
        });
        if !attachments_notice.is_empty() && !board.origin.contains("[用户上传附件") {
            if board.origin.trim().is_empty() {
                board.origin.clone_from(&attachments_notice);
            } else {
                board.origin = format!("{}\n\n{attachments_notice}", board.origin);
            }
            let _ = board.add_hint(attachments_notice, "user");
            let _ = save_board(&path, &board);
        }
        spawn_solve_task(ctx, &session, board);
    }

    fn on_inbox(
        &self,
        ctx: WorkbenchContext,
        session: SessionHandle,
        intent: SteerIntent,
        raw_content: String,
        effective_content: String,
        _attachments: Vec<UploadedFileItem>,
    ) {
        let snap = session.read_snapshot();
        if snap.status == SessionStatus::Running {
            return;
        }
        let path = board_path(&session);
        let mut board = load_board(&path).unwrap_or_else(|_| {
            let origin = if snap.url.is_empty() {
                effective_content.clone()
            } else {
                snap.url.clone()
            };
            Board::new(
                session.public_id().to_owned(),
                origin,
                effective_content.clone(),
            )
        });
        let was_completed = board.completion.is_some();
        board.completion = None;
        let released_claims = board.release_all_claimed();
        if !released_claims.is_empty() {
            tracing::info!(
                session_id = %session.public_id(),
                ?released_claims,
                "released stale claimed intents before re-opening solve session"
            );
        }
        if board.goal.trim().is_empty() {
            board.goal.clone_from(&effective_content);
        }
        let hint_text = if intent == SteerIntent::Dispatch {
            format!("[用户派发继续执行] {effective_content}")
        } else {
            effective_content
        };
        let _ = board.add_hint(hint_text, "user");
        let _ = save_board(&path, &board);

        let projected = project_board(&board);
        let plan = project_plan(&board);
        let jobs = project_jobs(&board);
        session.update_snapshot(|s| {
            s.board = projected.clone();
            s.plan.clone_from(&plan);
            s.jobs.clone_from(&jobs);
            s.status = SessionStatus::Running;
        });
        let snap_after = session.read_snapshot();
        session.emit(CoreSseEvent::BoardSnapshot {
            session_id: session.public_id().to_owned(),
            board: projected,
            plan,
            jobs,
            step: snap_after.step,
            progress: snap_after.progress,
            context_pct: snap_after.context_pct,
        });
        session.emit(CoreSseEvent::SessionStatus {
            session_id: session.public_id().to_owned(),
            status: SessionStatus::Running,
        });
        tracing::info!(
            session_id = %session.public_id(),
            was_completed,
            ?intent,
            "re-opening solve session for follow-up instruction"
        );
        session.record_audit("SolveContinued", raw_content);
        spawn_solve_task(ctx, &session, board);
    }

    fn on_resume(&self, ctx: WorkbenchContext, session: SessionHandle) {
        let path = board_path(&session);
        if let Ok(mut board) = load_board(&path) {
            let released = board.release_all_claimed();
            if !released.is_empty() {
                let _ = save_board(&path, &board);
            }
            spawn_solve_task(ctx, &session, board);
        }
    }

    fn on_deactivate(&self, ctx: &WorkbenchContext, session_id: &str) {
        ctx.clear_active_background_session(session_id);
    }

    fn on_output_text(&self, session: &SessionHandle, text: &str, source: &str) {
        let mut new_flags = None;
        session.update_snapshot(|s| {
            let mut flags = read_candidate_flags(s);
            if merge_text_flags(&mut flags, text, source) {
                write_candidate_flags(s, &flags);
                new_flags = Some(flags);
            }
        });
        if let Some(flags) = new_flags {
            emit_flags_updated(session, &flags);
        }
    }
}

fn board_path(session: &SessionHandle) -> PathBuf {
    session.session_dir().join("board.json")
}

fn read_candidate_flags(snap: &WorkbenchSession) -> Vec<CandidateFlagItem> {
    snap.extra
        .get(CANDIDATE_FLAGS_KEY)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

fn write_candidate_flags(snap: &mut WorkbenchSession, flags: &[CandidateFlagItem]) {
    if let Ok(val) = serde_json::to_value(flags) {
        snap.extra.insert(CANDIDATE_FLAGS_KEY.to_owned(), val);
    }
}

fn emit_flags_updated(session: &SessionHandle, flags: &[CandidateFlagItem]) {
    session.emit(ServerSseEvent::custom(
        "flags.updated",
        session.public_id(),
        serde_json::json!({ "flags": flags }),
    ));
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewFlagRequest {
    action: String,
    #[serde(default)]
    continue_solving: Option<bool>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug)]
struct EvidenceCompletionGuard;

impl CompletionGuard for EvidenceCompletionGuard {
    fn validate_completion(&self, board: &Board) -> CompletionVerdict {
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
    ctx: WorkbenchContext,
}

impl Tool for ReportFlagTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "report_flag".to_owned(),
            description: "Report a discovered candidate flag to the workbench user for manual verification. Call this immediately whenever you uncover a real flag (e.g. flag{...}, CTF{...}, DASCTF{...}) from actual command/HTTP/file output. Do NOT submit placeholder examples.".to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "flag": {
                        "type": "string",
                        "description": "The exact flag string recovered from the target (e.g. flag{...})."
                    },
                    "source": {
                        "type": "string",
                        "description": "Short provenance note explaining how this flag was obtained (e.g. SQLi dump of flags table, /flag file read)."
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
        invocation: ToolInvocation,
        exec_ctx: ToolExecContext,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ToolOutput, ProtocolError>> + Send>,
    > {
        let ctx = self.ctx.clone();
        let session_id = exec_ctx.session_id;
        Box::pin(async move {
            let raw_flag = invocation
                .arguments
                .get("flag")
                .and_then(serde_json::Value::as_str)
                .map_or("", str::trim);
            if raw_flag.is_empty() {
                return Ok(ToolOutput::error(
                    "report_flag requires a non-empty 'flag' string argument.",
                ));
            }
            let flag_value = extract_candidate_flags(raw_flag)
                .into_iter()
                .next()
                .unwrap_or_else(|| raw_flag.to_owned());
            let source_label = invocation
                .arguments
                .get("source")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || "tool:report_flag".to_owned(),
                    |s| format!("report_flag:{s}"),
                );

            let mut already_reported = false;
            if let Some(session) = ctx.resolve_session(Some(session_id)) {
                let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                let now = now_unix_ms();
                session.update_snapshot(|s| {
                    let mut flags = read_candidate_flags(s);
                    if let Some(existing) = flags.iter_mut().find(|f| f.value == flag_value) {
                        already_reported = true;
                        if existing.status == CandidateFlagStatus::Rejected {
                            existing.status = CandidateFlagStatus::Pending;
                            existing.source.clone_from(&source_label);
                            existing.detected_at_ms = now;
                            write_candidate_flags(s, &flags);
                            updated_flags = Some(flags);
                        }
                    } else {
                        let next_idx = flags.len() + 1;
                        flags.push(CandidateFlagItem {
                            id: format!("flag-{next_idx}-{now}"),
                            value: flag_value.clone(),
                            source: source_label.clone(),
                            status: CandidateFlagStatus::Pending,
                            note: None,
                            detected_at_ms: now,
                            reviewed_at_ms: None,
                        });
                        write_candidate_flags(s, &flags);
                        updated_flags = Some(flags);
                    }
                });
                if let Some(flags) = updated_flags {
                    emit_flags_updated(&session, &flags);
                }
                session.record_audit("FlagReported", format!("{flag_value} ({source_label})"));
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

struct LiveBoardObserver {
    session: SessionHandle,
}

impl std::fmt::Debug for LiveBoardObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveBoardObserver")
            .field("session_id", &self.session.public_id())
            .finish()
    }
}

impl BoardObserver for LiveBoardObserver {
    fn on_board(&self, board: &Board) {
        let _ = save_board(&board_path(&self.session), board);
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
        } else {
            (concluded * 100)
                .checked_div(total_intents)
                .map_or(0, |pct| u8::try_from(pct).unwrap_or(95).min(99))
        };
        let step = u32::try_from(board.revision).unwrap_or(u32::MAX);
        let mut ctx_pct = 0;
        let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
        self.session.update_snapshot(|s| {
            s.board = projected.clone();
            s.plan.clone_from(&plan);
            s.jobs.clone_from(&jobs);
            s.step = step;
            s.progress = progress;
            let mut flags = read_candidate_flags(s);
            if merge_board_flags(&mut flags, board) {
                write_candidate_flags(s, &flags);
                updated_flags = Some(flags);
            }
            ctx_pct = SessionHandle::estimate_context_pct(s);
        });
        self.session.emit(CoreSseEvent::BoardSnapshot {
            session_id: self.session.public_id().to_owned(),
            board: projected,
            plan,
            jobs,
            step,
            progress,
            context_pct: ctx_pct,
        });
        if let Some(flags) = updated_flags {
            emit_flags_updated(&self.session, &flags);
        }
    }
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

        let lane_name = intent.lane.clone().unwrap_or_else(|| "default".to_owned());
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

fn build_dispatcher_config(
    session: &SessionHandle,
    tunables: &DispatcherTunables,
) -> DispatcherConfig {
    let observer: Arc<dyn BoardObserver> = Arc::new(LiveBoardObserver {
        session: session.clone(),
    });
    let max_p = tunables.max_parallel_explores.max(1);
    let init_p = tunables.initial_parallel_explores.clamp(1, max_p);
    let completion_guard: Option<Arc<dyn CompletionGuard>> = tunables
        .verifier_enabled
        .then(|| Arc::new(EvidenceCompletionGuard) as Arc<dyn CompletionGuard>);
    DispatcherConfig {
        bootstrap_enabled: tunables.bootstrap_enabled,
        max_iterations: tunables.max_iterations,
        initial_parallel_explores: init_p,
        max_parallel_explores: max_p,
        bootstrap_timeout_secs: Some(tunables.bootstrap_timeout_secs),
        reason_timeout_secs: Some(tunables.reason_timeout_secs),
        explore_timeout_secs: Some(tunables.explore_timeout_secs),
        bootstrap_provider: tunables
            .bootstrap_provider
            .clone()
            .filter(|s| !s.trim().is_empty()),
        reason_provider: tunables
            .reason_provider
            .clone()
            .filter(|s| !s.trim().is_empty()),
        explore_provider: tunables
            .explore_provider
            .clone()
            .filter(|s| !s.trim().is_empty()),
        workspace_root: Some(session.workspace_dir().to_path_buf()),
        completion_guard,
        inbox: Some(session.inbox()),
        board_observer: Some(observer),
        ..DispatcherConfig::default()
    }
}

fn apply_solve_report(session: &SessionHandle, report: &RunReport) {
    let _ = save_board(&board_path(session), &report.board);
    let projected = project_board(&report.board);
    let plan = project_plan(&report.board);
    let outcome = summarize_solve_report(report);
    if outcome.status == SessionStatus::Error {
        tracing::error!(
            session_id = %session.public_id(),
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
    session.update_snapshot(|s| {
        s.board = projected.clone();
        s.plan = plan;
        s.status = outcome.status;
        s.progress = outcome.progress;
        let mut flags = read_candidate_flags(s);
        if merge_board_flags(&mut flags, &report.board) {
            write_candidate_flags(s, &flags);
            updated_flags = Some(flags);
        }
        s.messages.push(ChatMessageRecord::assistant_text(
            msg_id.clone(),
            outcome.message_tag.clone(),
            outcome.summary_text.clone(),
        ));
    });
    let snap_after = session.read_snapshot();
    session.emit(CoreSseEvent::BoardSnapshot {
        session_id: session.public_id().to_owned(),
        board: projected,
        plan: snap_after.plan,
        jobs: snap_after.jobs,
        step: u32::try_from(report.tasks.len()).unwrap_or(u32::MAX),
        progress: outcome.progress,
        context_pct: snap_after.context_pct,
    });
    session.emit(CoreSseEvent::TokenDelta {
        session_id: session.public_id().to_owned(),
        message_id: msg_id,
        delta: outcome.summary_text,
        channel: "text",
    });
    if let Some(flags) = updated_flags {
        emit_flags_updated(session, &flags);
    }
    session.emit(CoreSseEvent::SessionStatus {
        session_id: session.public_id().to_owned(),
        status: outcome.status,
    });
    session.record_audit(outcome.audit_event, outcome.audit_detail);
}

fn spawn_solve_task(ctx: WorkbenchContext, session: &SessionHandle, mut board: Board) {
    let _ = session.abort_active_task();
    let cancel = session.reset_cancel();
    ctx.set_active_background_session(session.public_id().to_owned());
    let tunables = ctx.dispatcher_defaults();

    let span = tracing::info_span!("solve_session", session_id = %session.public_id());
    let session_task = session.clone();
    let handle = tokio::spawn(
        async move {
            tracing::info!("starting blackboard solve session");
            let Some(orchestrator) = ctx.root_scope().resolve::<dyn Orchestrator>() else {
                ctx.clear_active_background_session(session_task.public_id());
                session_task.clear_task_handle();
                session_task
                    .finish_with_error("orch.blackboard plugin is not enabled in current profile");
                return;
            };

            let config = build_dispatcher_config(&session_task, &tunables);
            let result = tokio::select! {
                () = cancel.cancelled() => {
                    let _ = save_board(&board_path(&session_task), &board);
                    ctx.clear_active_background_session(session_task.public_id());
                    session_task.clear_task_handle();
                    if session_task.read_snapshot().status != SessionStatus::Stopped {
                        session_task.update_snapshot(|s| s.status = SessionStatus::Paused);
                        session_task.emit(CoreSseEvent::SessionStatus {
                            session_id: session_task.public_id().to_owned(),
                            status: SessionStatus::Paused,
                        });
                        session_task.record_audit("SolvePaused", "snapshot saved; ready to resume");
                    }
                    return;
                }
                res = orchestrator.run(&mut board, &config) => res,
            };

            ctx.clear_active_background_session(session_task.public_id());
            session_task.clear_task_handle();

            match result {
                Ok(report) => apply_solve_report(&session_task, &report),
                Err(err) => session_task.finish_with_error(&err.to_string()),
            }
        }
        .instrument(span),
    );
    session.set_task_handle(handle);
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
    } else {
        (concluded * 100)
            .checked_div(total_intents)
            .map_or(0, |pct| u8::try_from(pct).unwrap_or(95).min(99))
    };

    let (failed_tasks, error_counts, formatted_errors) = collect_task_errors(&report.tasks);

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
    if all_tasks_failed
        || (report.stop_reason == StopReason::NoProgress && !error_counts.is_empty())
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
    State(ctx): State<WorkbenchContext>,
    AxumPath((id, lane_id)): AxumPath<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    let session = ctx.session(&id).ok_or(StatusCode::NOT_FOUND)?;

    let target_lane = lane_id.strip_prefix("lane-").unwrap_or(&lane_id);
    let path = board_path(&session);
    if let Ok(mut persisted) = load_board(&path) {
        for intent in &mut persisted.intents {
            let matches_lane = intent.lane.as_deref().unwrap_or("default") == target_lane;
            if matches_lane && intent.waiting_on.is_some() {
                intent.waiting_on = None;
            }
        }
        let _ = save_board(&path, &persisted);
    }

    session.update_snapshot(|s| {
        for lane in &mut s.board.lanes {
            if lane.id == lane_id {
                lane.waiting_on = None;
                "ready".clone_into(&mut lane.status);
            }
        }
    });

    let snap_after = session.read_snapshot();
    session.emit(CoreSseEvent::BoardSnapshot {
        session_id: session.public_id().to_owned(),
        board: snap_after.board,
        plan: snap_after.plan,
        jobs: snap_after.jobs,
        step: snap_after.step,
        progress: snap_after.progress,
        context_pct: snap_after.context_pct,
    });
    session.record_audit("WaitCleared", format!("lane={lane_id}"));
    Ok(StatusCode::OK)
}

async fn review_candidate_flag(
    State(ctx): State<WorkbenchContext>,
    AxumPath((id, flag_id)): AxumPath<(String, String)>,
    Json(req): Json<ReviewFlagRequest>,
) -> Result<Json<Vec<CandidateFlagItem>>, StatusCode> {
    let session = ctx.session(&id).ok_or(StatusCode::NOT_FOUND)?;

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
    let mut session_mode = SessionMode::custom(SOLVE_MODE_ID);
    let mut session_status = SessionStatus::Running;

    session.update_snapshot(|s| {
        session_mode = s.mode.clone();
        session_status = s.status;
        let mut flags = read_candidate_flags(s);
        if let Some(flag) = flags.iter_mut().find(|f| f.id == flag_id) {
            flag.status = if action == "verify" {
                CandidateFlagStatus::Verified
            } else {
                CandidateFlagStatus::Rejected
            };
            flag.note.clone_from(&note);
            flag.reviewed_at_ms = Some(now);
            target_flag = Some(flag.clone());
            write_candidate_flags(s, &flags);
        }
        all_flags = flags;
    });

    let Some(flag) = target_flag else {
        return Err(StatusCode::NOT_FOUND);
    };

    emit_flags_updated(&session, &all_flags);

    if action == "verify" {
        handle_verified_flag(
            ctx,
            &session,
            flag,
            note.as_deref(),
            req.continue_solving.unwrap_or(true),
            &session_mode,
            session_status,
        );
    } else {
        handle_rejected_flag(
            ctx,
            &session,
            flag,
            note.as_deref(),
            &session_mode,
            session_status,
        );
    }

    Ok(Json(all_flags))
}

fn collect_task_errors(
    tasks: &[harness_orch_blackboard::TaskRecord],
) -> (usize, Vec<(String, usize)>, Vec<String>) {
    let failed_tasks = tasks.iter().filter(|t| !t.ok).count();
    let mut error_counts: Vec<(String, usize)> = Vec::new();
    for task in tasks {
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
    let formatted_errors = error_counts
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
    (failed_tasks, error_counts, formatted_errors)
}

fn push_board_update_and_maybe_restart(
    ctx: WorkbenchContext,
    session: &SessionHandle,
    board: Board,
    should_restart: bool,
) {
    let _ = save_board(&board_path(session), &board);
    let projected = project_board(&board);
    let plan = project_plan(&board);
    let jobs = project_jobs(&board);
    session.update_snapshot(|s| {
        s.board = projected.clone();
        s.plan.clone_from(&plan);
        s.jobs.clone_from(&jobs);
        if should_restart {
            s.status = SessionStatus::Running;
        }
    });
    let snap = session.read_snapshot();
    session.emit(CoreSseEvent::BoardSnapshot {
        session_id: session.public_id().to_owned(),
        board: projected,
        plan,
        jobs,
        step: snap.step,
        progress: snap.progress,
        context_pct: snap.context_pct,
    });
    if should_restart {
        session.emit(CoreSseEvent::SessionStatus {
            session_id: session.public_id().to_owned(),
            status: SessionStatus::Running,
        });
        spawn_solve_task(ctx, session, board);
    }
}

fn handle_verified_flag(
    ctx: WorkbenchContext,
    session: &SessionHandle,
    flag: CandidateFlagItem,
    note: Option<&str>,
    continue_solving: bool,
    session_mode: &SessionMode,
    session_status: SessionStatus,
) {
    let msg_text = if continue_solving {
        format!(
            "已确认 Flag 正确：`{}`。继续推进以检查是否存在更多 Flag 或剩余目标。",
            flag.value
        )
    } else {
        format!("已确认 Flag 正确：`{}`，任务已由人工完结。", flag.value)
    };
    session.inject_user_message(
        Some(if continue_solving {
            "Flag 已确认 · 继续作战".to_owned()
        } else {
            "Flag 已确认 · 完结".to_owned()
        }),
        msg_text,
    );

    if !continue_solving {
        let _ = session.abort_active_task();
        ctx.clear_active_background_session(session.public_id());
        session.update_snapshot(|s| {
            s.status = SessionStatus::Done;
            s.progress = 100;
        });
        session.emit(CoreSseEvent::SessionStatus {
            session_id: session.public_id().to_owned(),
            status: SessionStatus::Done,
        });
        session.record_audit("FlagVerifiedComplete", flag.value);
        return;
    }

    let hint_text = match note {
        Some(n) => format!(
            "用户已人工确认候选 flag `{}` 正确（备注：{}）。请继续探索是否还有其他 flag 或未完成的目标。",
            flag.value, n
        ),
        None => format!(
            "用户已人工确认候选 flag `{}` 正确。请继续探索是否还有其他 flag 或未完成的目标。",
            flag.value
        ),
    };
    session.enqueue_hint(ControlPriority::Normal, hint_text.clone());
    if session_mode.as_driver_id() == SOLVE_MODE_ID
        && let Ok(mut board) = load_board(&board_path(session))
    {
        let _ = board.add_hint(hint_text, "user");
        let should_restart = !matches!(session_status, SessionStatus::Running);
        if should_restart {
            board.completion = None;
        }
        push_board_update_and_maybe_restart(ctx, session, board, should_restart);
    }
    session.record_audit("FlagVerifiedContinue", flag.value);
}

fn handle_rejected_flag(
    ctx: WorkbenchContext,
    session: &SessionHandle,
    flag: CandidateFlagItem,
    note: Option<&str>,
    session_mode: &SessionMode,
    session_status: SessionStatus,
) {
    let feedback = match note {
        Some(n) => format!(
            "用户人工校验打回：候选 flag `{}` 不正确（原因：{}）。请作废错误假设，重新核验并继续寻找真正的 flag。",
            flag.value, n
        ),
        None => format!(
            "用户人工校验打回：候选 flag `{}` 不正确。请不要重复提交该值，重新核验路径并继续寻找真正的 flag。",
            flag.value
        ),
    };
    session.enqueue_hint(ControlPriority::High, feedback.clone());
    session.inject_user_message(Some("Flag 打回 · 自动重试".to_owned()), feedback.clone());

    if session_mode.as_driver_id() == SOLVE_MODE_ID
        && let Ok(mut board) = load_board(&board_path(session))
    {
        if let Some(fact_id) = flag.source.strip_prefix("fact:") {
            let _ = board.retire_fact(fact_id, format!("用户打回错误 flag: {}", flag.value), None);
        }
        board.completion = None;
        let _ = board.add_hint(feedback, "user");
        let should_restart = !matches!(session_status, SessionStatus::Running);
        push_board_update_and_maybe_restart(ctx, session, board, should_restart);
    }
    session.record_audit("FlagRejected", flag.value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use harness_orch_blackboard::{TaskKind, TaskRecord};

    #[test]
    fn summarize_solve_report_surfaces_model_errors_instead_of_false_done() {
        let board = Board::new("sess-err", "origin", "goal");
        let err_msg = "provider request failed: HTTP 503 Service Unavailable: no_healthy_account";
        let report = RunReport {
            board,
            tasks: vec![
                TaskRecord {
                    kind: TaskKind::Bootstrap,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 120,
                },
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 140,
                },
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 160,
                },
            ],
            stop_reason: StopReason::NoProgress,
            elapsed_ms: 3420,
        };

        let outcome = summarize_solve_report(&report);
        assert_eq!(outcome.status, SessionStatus::Error);
        assert_eq!(outcome.progress, 0);
        assert_eq!(outcome.message_tag.as_deref(), Some("错误"));
        assert_eq!(outcome.audit_event, "SolveError");
        assert!(
            outcome
                .summary_text
                .contains("HTTP 503 Service Unavailable")
        );
        assert!(outcome.summary_text.contains("(×3)"));
    }

    #[test]
    fn summarize_solve_report_distinguishes_completed_and_paused_stops() {
        let mut done_board = Board::new("sess-ok", "origin", "goal");
        done_board
            .complete(vec!["f1".into()], "Found flag{ok_1234}", "worker")
            .expect("complete board");
        let done_report = RunReport {
            board: done_board,
            tasks: vec![TaskRecord {
                kind: TaskKind::Bootstrap,
                intent_id: None,
                ok: true,
                error: None,
                raw_output: None,
                elapsed_ms: 200,
            }],
            stop_reason: StopReason::Completed,
            elapsed_ms: 200,
        };
        let done_outcome = summarize_solve_report(&done_report);
        assert_eq!(done_outcome.status, SessionStatus::Done);
        assert_eq!(done_outcome.progress, 100);
        assert_eq!(done_outcome.audit_event, "SolveFinished");
        assert_eq!(done_outcome.summary_text, "Found flag{ok_1234}");

        let paused_board = Board::new("sess-paused", "origin", "goal");
        let paused_report = RunReport {
            board: paused_board,
            tasks: vec![TaskRecord {
                kind: TaskKind::Reason,
                intent_id: None,
                ok: true,
                error: None,
                raw_output: None,
                elapsed_ms: 150,
            }],
            stop_reason: StopReason::MaxIterations,
            elapsed_ms: 150,
        };
        let paused_outcome = summarize_solve_report(&paused_report);
        assert_eq!(paused_outcome.status, SessionStatus::Paused);
        assert_eq!(paused_outcome.progress, 0);
        assert_eq!(paused_outcome.message_tag.as_deref(), Some("未收敛"));
        assert_eq!(paused_outcome.audit_event, "SolveStopped");
    }
}
