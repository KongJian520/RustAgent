//! Blackboard solve runner, live board observer, completion guard, and outcome summarization.

use std::path::PathBuf;
use std::sync::Arc;

use harness_domain_cyber::CandidateFlagItem;
use harness_orch_blackboard::{
    Board, BoardObserver, CompletionGuard, CompletionVerdict, DispatcherConfig, FactStatus,
    Orchestrator, RunReport, StopReason, TaskRecord, save_board,
};
use harness_protocol::now_unix_ms;
use harness_server::{
    ChatMessageRecord, CoreSseEvent, DispatcherTunables, SessionHandle, SessionStatus,
    WorkbenchContext,
};
use tracing::Instrument;

use crate::flags::CandidateFlagStore;
use crate::projection::BoardProjector;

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
        if let Err(err) = save_board(&SolveRunner::board_path(&self.session), board) {
            tracing::warn!(error = %err, "failed to persist blackboard snapshot");
        }
        let projected = BoardProjector::board(board);
        let plan = BoardProjector::plan(board);
        let jobs = BoardProjector::jobs(board);
        let progress = BoardProjector::progress(board, false);
        let step = u32::try_from(board.revision).unwrap_or(u32::MAX);
        let mut ctx_pct = 0;
        let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
        self.session.update_snapshot(|s| {
            s.board = projected.clone();
            s.plan.clone_from(&plan);
            s.jobs.clone_from(&jobs);
            s.step = step;
            s.progress = progress;
            let mut flags = CandidateFlagStore::read(s);
            if CandidateFlagStore::merge_board(&mut flags, board) {
                CandidateFlagStore::write(s, &flags);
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
            CandidateFlagStore::emit_updated(&self.session, &flags);
        }
    }
}

/// Manages spawning, persisting, updating, and finalizing autonomous blackboard solve tasks.
pub(crate) struct SolveRunner;

impl SolveRunner {
    pub(crate) fn board_path(session: &SessionHandle) -> PathBuf {
        session.session_dir().join("board.json")
    }

    pub(crate) fn spawn(ctx: WorkbenchContext, session: &SessionHandle, mut board: Board) {
        let _ = session.abort_active_task();
        let cancel = session.reset_cancel();
        ctx.set_active_background_session(session.public_id().to_owned());
        let tunables = ctx.dispatcher_defaults();

        let short_sess = session
            .public_id()
            .strip_prefix("sess_")
            .and_then(|s| s.get(..8))
            .unwrap_or(session.public_id());
        let span = tracing::info_span!("solve", sess = %short_sess);
        let session_task = session.clone();
        let handle = tokio::spawn(
            async move {
                tracing::info!("starting blackboard solve session");
                let Some(orchestrator) = ctx.root_scope().resolve::<dyn Orchestrator>() else {
                    ctx.clear_active_background_session(session_task.public_id());
                    session_task.clear_task_handle();
                    session_task.finish_with_error(
                        "orch.blackboard plugin is not enabled in current profile",
                    );
                    return;
                };

                let config = Self::build_dispatcher_config(&session_task, &tunables);
                let result = tokio::select! {
                    () = cancel.cancelled() => {
                        if let Err(err) = save_board(&Self::board_path(&session_task), &board) {
                            tracing::warn!(error = %err, "failed to persist blackboard snapshot");
                        }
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
                    Ok(report) => Self::apply_report(&session_task, &report),
                    Err(err) => session_task.finish_with_error(&err.to_string()),
                }
            }
            .instrument(span),
        );
        session.set_task_handle(handle);
    }

    pub(crate) fn push_board_update_and_maybe_restart(
        ctx: WorkbenchContext,
        session: &SessionHandle,
        board: Board,
        should_restart: bool,
    ) {
        if let Err(err) = save_board(&Self::board_path(session), &board) {
            tracing::warn!(error = %err, "failed to persist blackboard snapshot");
        }
        let projected = BoardProjector::board(&board);
        let plan = BoardProjector::plan(&board);
        let jobs = BoardProjector::jobs(&board);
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
            Self::spawn(ctx, session, board);
        }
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

    fn apply_report(session: &SessionHandle, report: &RunReport) {
        if let Err(err) = save_board(&Self::board_path(session), &report.board) {
            tracing::warn!(error = %err, "failed to persist blackboard snapshot");
        }
        let projected = BoardProjector::board(&report.board);
        let plan = BoardProjector::plan(&report.board);
        let outcome = SolveOutcomeSummary::from_report(report);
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
            let mut flags = CandidateFlagStore::read(s);
            if CandidateFlagStore::merge_board(&mut flags, &report.board) {
                CandidateFlagStore::write(s, &flags);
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
            CandidateFlagStore::emit_updated(session, &flags);
        }
        session.emit(CoreSseEvent::SessionStatus {
            session_id: session.public_id().to_owned(),
            status: outcome.status,
        });
        session.record_audit(outcome.audit_event, outcome.audit_detail);
    }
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

impl SolveOutcomeSummary {
    pub(crate) fn from_report(report: &RunReport) -> Self {
        let completed =
            report.stop_reason == StopReason::Completed || report.board.completion.is_some();
        let progress = BoardProjector::progress(&report.board, completed);
        let (failed_tasks, error_counts, formatted_errors) =
            Self::collect_task_errors(&report.tasks);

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
            return Self {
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
            return Self {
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
        Self {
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

    fn collect_task_errors(tasks: &[TaskRecord]) -> (usize, Vec<(String, usize)>, Vec<String>) {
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
}

#[cfg(test)]
mod tests {
    use harness_orch_blackboard::TaskKind;

    use super::*;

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

        let outcome = SolveOutcomeSummary::from_report(&report);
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
        let done_outcome = SolveOutcomeSummary::from_report(&done_report);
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
        let paused_outcome = SolveOutcomeSummary::from_report(&paused_report);
        assert_eq!(paused_outcome.status, SessionStatus::Paused);
        assert_eq!(paused_outcome.progress, 0);
        assert_eq!(paused_outcome.message_tag.as_deref(), Some("未收敛"));
        assert_eq!(paused_outcome.audit_event, "SolveStopped");
    }
}
