//! Cyber-specific HTTP routes registered by [`crate::SolveDriver`].

use std::future::{ready, Ready};

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use harness_domain_cyber::CandidateFlagItem;
use harness_orch_blackboard::{load_board, save_board};
use harness_server::{CoreSseEvent, LaneStatus, WorkbenchContext};

use crate::flags::{FlagReviewer, ReviewFlagRequest};
use crate::monitor::{
    get_benchmark_board, get_benchmark_run, get_container_logs, list_benchmark_runs,
};
use crate::solve::SolveRunner;

/// Builds the Axum router exposing Cyber lane and candidate-flag endpoints.
pub(crate) struct CyberRoutes;

impl CyberRoutes {
    pub(crate) fn router(ctx: WorkbenchContext) -> Router {
        Router::new()
            .route(
                "/sessions/{id}/lanes/{lane_id}/clear-wait",
                post(Self::clear_lane_wait),
            )
            .route(
                "/sessions/{id}/flags/{flag_id}/review",
                post(Self::review_candidate_flag),
            )
            .route("/cyber/runs", get(list_benchmark_runs))
            .route("/cyber/runs/{run_id}", get(get_benchmark_run))
            .route(
                "/cyber/runs/{run_id}/boards/{challenge}",
                get(get_benchmark_board),
            )
            .route("/cyber/containers/{name}/logs", get(get_container_logs))
            .with_state(ctx)
    }

    fn clear_lane_wait(
        State(ctx): State<WorkbenchContext>,
        AxumPath((id, lane_id)): AxumPath<(String, String)>,
    ) -> Ready<Result<StatusCode, StatusCode>> {
        ready(Self::clear_lane_wait_inner(&ctx, &id, &lane_id))
    }

    fn clear_lane_wait_inner(
        ctx: &WorkbenchContext,
        id: &str,
        lane_id: &str,
    ) -> Result<StatusCode, StatusCode> {
        let session = ctx.session(id).ok_or(StatusCode::NOT_FOUND)?;

        let target_lane = lane_id.strip_prefix("lane-").unwrap_or(lane_id);
        let path = SolveRunner::board_path(&session);
        if let Ok(mut persisted) = load_board(&path) {
            for intent in &mut persisted.intents {
                let matches_lane = intent.lane.as_deref().unwrap_or("default") == target_lane;
                if matches_lane && intent.waiting_on.is_some() {
                    intent.waiting_on = None;
                }
            }
            if let Err(err) = save_board(&path, &persisted) {
                tracing::warn!(error = %err, "failed to persist blackboard snapshot");
            }
        }

        session.update_snapshot(|s| {
            for lane in &mut s.board.lanes {
                if lane.id == lane_id {
                    lane.waiting_on = None;
                    lane.status = LaneStatus::Ready;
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

    fn review_candidate_flag(
        State(ctx): State<WorkbenchContext>,
        AxumPath((id, flag_id)): AxumPath<(String, String)>,
        Json(req): Json<ReviewFlagRequest>,
    ) -> Ready<Result<Json<Vec<CandidateFlagItem>>, StatusCode>> {
        let result = ctx
            .session(&id)
            .ok_or(StatusCode::NOT_FOUND)
            .and_then(|session| FlagReviewer::review(ctx, &session, &flag_id, &req))
            .map(Json);
        ready(result)
    }
}
