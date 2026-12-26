//! Cyber web workbench extension: [`SolveDriver`], `report_flag` tool, candidate-flag
//! review HTTP routes, and security-domain worker roster defaults.
//!
//! Interacts with `harness-server` exclusively through the controlled capability handles
//! [`WorkbenchContext`] and [`SessionHandle`] without accessing internal server locks.

mod flags;
mod monitor;
mod projection;
mod routes;
mod solve;

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use harness_orch_blackboard::{load_board, save_board, Board};
use harness_server::{
    CoreSseEvent, DispatcherTunables, SessionDriver, SessionHandle, SessionStatus, SteerIntent,
    UploadedFileItem, WorkbenchContext, WorkbenchSession, WorkerRoleConfig,
};

use crate::flags::{CandidateFlagStore, ReportFlagTool};
use crate::projection::BoardProjector;
use crate::routes::CyberRoutes;
use crate::solve::SolveRunner;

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
        ctx.register_tool(Arc::new(ReportFlagTool::new(ctx.clone())));
    }

    fn extra_routes(&self, ctx: WorkbenchContext) -> Router {
        CyberRoutes::router(ctx)
    }

    fn on_restore(&self, snap: &mut WorkbenchSession, session_dir: &Path) {
        let board_path = session_dir.join("board.json");
        if let Ok(board) = load_board(&board_path) {
            snap.board = BoardProjector::board(&board);
            snap.plan = BoardProjector::plan(&board);
            snap.jobs = BoardProjector::jobs(&board);
            let mut flags = CandidateFlagStore::read(snap);
            if CandidateFlagStore::merge_board(&mut flags, &board) {
                CandidateFlagStore::write(snap, &flags);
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
        if let Err(err) = save_board(&SolveRunner::board_path(&session), &board) {
            tracing::warn!(error = %err, "failed to persist blackboard snapshot");
        }
        if !defer_start {
            SolveRunner::spawn(ctx, &session, board);
        }
    }

    fn on_start(&self, ctx: WorkbenchContext, session: SessionHandle, attachments_notice: String) {
        let snap = session.read_snapshot();
        let path = SolveRunner::board_path(&session);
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
            if let Err(err) = save_board(&path, &board) {
                tracing::warn!(error = %err, "failed to persist blackboard snapshot");
            }
        }
        SolveRunner::spawn(ctx, &session, board);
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
        let path = SolveRunner::board_path(&session);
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
        if let Err(err) = save_board(&path, &board) {
            tracing::warn!(error = %err, "failed to persist blackboard snapshot");
        }

        let projected = BoardProjector::board(&board);
        let plan = BoardProjector::plan(&board);
        let jobs = BoardProjector::jobs(&board);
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
        SolveRunner::spawn(ctx, &session, board);
    }

    fn on_resume(&self, ctx: WorkbenchContext, session: SessionHandle) {
        let path = SolveRunner::board_path(&session);
        if let Ok(mut board) = load_board(&path) {
            let released = board.release_all_claimed();
            if !released.is_empty()
                && let Err(err) = save_board(&path, &board)
            {
                tracing::warn!(error = %err, "failed to persist blackboard snapshot");
            }
            SolveRunner::spawn(ctx, &session, board);
        }
    }

    fn on_deactivate(&self, ctx: &WorkbenchContext, session_id: &str) {
        ctx.clear_active_background_session(session_id);
    }

    fn on_output_text(&self, session: &SessionHandle, text: &str, source: &str) {
        let mut new_flags = None;
        session.update_snapshot(|s| {
            let mut flags = CandidateFlagStore::read(s);
            if CandidateFlagStore::merge_text(&mut flags, text, source) {
                CandidateFlagStore::write(s, &flags);
                new_flags = Some(flags);
            }
        });
        if let Some(flags) = new_flags {
            CandidateFlagStore::emit_updated(session, &flags);
        }
    }
}
