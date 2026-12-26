//! Candidate flag persistence, extraction, `report_flag` tool, and human review workflow.

use axum::http::StatusCode;
use harness_domain_cyber::{extract_candidate_flags, CandidateFlagItem, CandidateFlagStatus};
use harness_orch_blackboard::{load_board, Board, FactStatus};
use harness_protocol::{
    now_unix_ms, ConcurrencyClass, ControlPriority, ProtocolError, Tool, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolSpec,
};
use harness_server::{
    CoreSseEvent, ServerSseEvent, SessionHandle, SessionMode, SessionStatus, WorkbenchContext,
    WorkbenchSession,
};
use serde::Deserialize;

use crate::solve::SolveRunner;
use crate::SOLVE_MODE_ID;

const CANDIDATE_FLAGS_KEY: &str = "candidateFlags";

/// Reads, writes, merges, and broadcasts candidate flags stored in [`WorkbenchSession::extra`].
pub(crate) struct CandidateFlagStore;

impl CandidateFlagStore {
    pub(crate) fn read(snap: &WorkbenchSession) -> Vec<CandidateFlagItem> {
        snap.extra
            .get(CANDIDATE_FLAGS_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    pub(crate) fn write(snap: &mut WorkbenchSession, flags: &[CandidateFlagItem]) {
        if let Ok(val) = serde_json::to_value(flags) {
            snap.extra.insert(CANDIDATE_FLAGS_KEY.to_owned(), val);
        }
    }

    pub(crate) fn emit_updated(session: &SessionHandle, flags: &[CandidateFlagItem]) {
        session.emit(ServerSseEvent::custom(
            "flags.updated",
            session.public_id(),
            serde_json::json!({ "flags": flags }),
        ));
    }

    pub(crate) fn merge_text(
        target: &mut Vec<CandidateFlagItem>,
        text: &str,
        source: &str,
    ) -> bool {
        let mut changed = false;
        for value in extract_candidate_flags(text) {
            if target.iter().any(|f| f.value == value) {
                continue;
            }
            let next_idx = target.len() + 1;
            let now = now_unix_ms();
            target.push(CandidateFlagItem {
                id: format!("flag-{next_idx}-{now}"),
                value,
                source: source.to_owned(),
                status: CandidateFlagStatus::Pending,
                note: None,
                detected_at_ms: now,
                reviewed_at_ms: None,
            });
            changed = true;
        }
        changed
    }

    pub(crate) fn merge_board(target: &mut Vec<CandidateFlagItem>, board: &Board) -> bool {
        let mut changed = false;
        for fact in &board.facts {
            if fact.status == FactStatus::Retired {
                continue;
            }
            let src = format!("fact:{}", fact.id);
            if Self::merge_text(target, &fact.description, &src) {
                changed = true;
            }
            for ev in &fact.evidence {
                if Self::merge_text(target, ev, &src) {
                    changed = true;
                }
            }
        }
        if let Some(comp) = &board.completion
            && Self::merge_text(target, &comp.description, "completion")
        {
            changed = true;
        }
        changed
    }
}

/// Request payload for `POST /sessions/{id}/flags/{flag_id}/review`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewFlagRequest {
    action: String,
    #[serde(default)]
    continue_solving: Option<bool>,
    #[serde(default)]
    note: Option<String>,
}

/// Handles human verification or rejection of candidate flags and updates the solve session.
pub(crate) struct FlagReviewer;

impl FlagReviewer {
    pub(crate) fn review(
        ctx: WorkbenchContext,
        session: &SessionHandle,
        flag_id: &str,
        req: &ReviewFlagRequest,
    ) -> Result<Vec<CandidateFlagItem>, StatusCode> {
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
            let mut flags = CandidateFlagStore::read(s);
            if let Some(flag) = flags.iter_mut().find(|f| f.id == flag_id) {
                flag.status = if action == "verify" {
                    CandidateFlagStatus::Verified
                } else {
                    CandidateFlagStatus::Rejected
                };
                flag.note.clone_from(&note);
                flag.reviewed_at_ms = Some(now);
                target_flag = Some(flag.clone());
                CandidateFlagStore::write(s, &flags);
            }
            all_flags = flags;
        });

        let Some(flag) = target_flag else {
            return Err(StatusCode::NOT_FOUND);
        };

        CandidateFlagStore::emit_updated(session, &all_flags);

        if action == "verify" {
            Self::handle_verified(
                ctx,
                session,
                flag,
                note.as_deref(),
                req.continue_solving.unwrap_or(true),
                &session_mode,
                session_status,
            );
        } else {
            Self::handle_rejected(
                ctx,
                session,
                flag,
                note.as_deref(),
                &session_mode,
                session_status,
            );
        }

        Ok(all_flags)
    }

    fn handle_verified(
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
            && let Ok(mut board) = load_board(&SolveRunner::board_path(session))
        {
            let _ = board.add_hint(hint_text, "user");
            let should_restart = !matches!(session_status, SessionStatus::Running);
            if should_restart {
                board.completion = None;
            }
            SolveRunner::push_board_update_and_maybe_restart(ctx, session, board, should_restart);
        }
        session.record_audit("FlagVerifiedContinue", flag.value);
    }

    fn handle_rejected(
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
            && let Ok(mut board) = load_board(&SolveRunner::board_path(session))
        {
            if let Some(fact_id) = flag.source.strip_prefix("fact:") {
                let _ =
                    board.retire_fact(fact_id, format!("用户打回错误 flag: {}", flag.value), None);
            }
            board.completion = None;
            let _ = board.add_hint(feedback, "user");
            let should_restart = !matches!(session_status, SessionStatus::Running);
            SolveRunner::push_board_update_and_maybe_restart(ctx, session, board, should_restart);
        }
        session.record_audit("FlagRejected", flag.value);
    }
}

/// Tool allowing agents to report discovered candidate flags to the workbench user.
pub(crate) struct ReportFlagTool {
    ctx: WorkbenchContext,
}

impl ReportFlagTool {
    pub(crate) const fn new(ctx: WorkbenchContext) -> Self {
        Self { ctx }
    }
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
        let workspace_root = exec_ctx.workspace.root().to_path_buf();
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
            if let Some(session) =
                ctx.resolve_session_for_workspace(Some(session_id), &workspace_root)
            {
                let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                let now = now_unix_ms();
                session.update_snapshot(|s| {
                    let mut flags = CandidateFlagStore::read(s);
                    if let Some(existing) = flags.iter_mut().find(|f| f.value == flag_value) {
                        already_reported = true;
                        if existing.status == CandidateFlagStatus::Rejected {
                            existing.status = CandidateFlagStatus::Pending;
                            existing.source.clone_from(&source_label);
                            existing.detected_at_ms = now;
                            CandidateFlagStore::write(s, &flags);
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
                        CandidateFlagStore::write(s, &flags);
                        updated_flags = Some(flags);
                    }
                });
                if let Some(flags) = updated_flags {
                    CandidateFlagStore::emit_updated(&session, &flags);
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
