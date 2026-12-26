//! Live status snapshot persistence and audit/log emission for the blackboard dispatcher.

use std::time::Instant;

use harness_protocol::now_unix_ms;
use serde::Serialize;

use crate::{Board, DispatcherConfig, StopReason, TaskKind, TaskRecord};

pub(crate) enum DispatchChoice {
    Bootstrap,
    Reason,
    Explore(String),
}

#[derive(Serialize)]
struct StatusSnapshot<'a> {
    project_id: &'a str,
    state: &'a str,
    task_kind: Option<TaskKind>,
    intent_id: Option<&'a str>,
    tasks_done: usize,
    facts: usize,
    intents: usize,
    hints: usize,
    completed: bool,
    elapsed_ms: u64,
    updated_at_ms: i64,
}

fn write_status(
    config: &DispatcherConfig,
    board: &Board,
    state: &str,
    task_kind: Option<TaskKind>,
    intent_id: Option<&str>,
    tasks_done: usize,
    started: Instant,
) {
    if let Some(observer) = &config.board_observer {
        observer.on_board(board);
    }
    let Some(path) = &config.status_file else {
        return;
    };
    let snapshot = StatusSnapshot {
        project_id: &board.project_id,
        state,
        task_kind,
        intent_id,
        tasks_done,
        facts: board.facts.len(),
        intents: board.intents.len(),
        hints: board.hints.len(),
        completed: board.completion.is_some(),
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        updated_at_ms: now_unix_ms(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) else {
        return;
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        tracing::warn!(
            path = %parent.display(),
            error = %err,
            "failed to create status snapshot parent directory"
        );
    }
    let tmp = path.with_extension("json.tmp");
    if let Err(err) = std::fs::write(&tmp, bytes) {
        tracing::warn!(
            path = %tmp.display(),
            error = %err,
            "failed to write temporary status snapshot"
        );
        return;
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        tracing::warn!(
            tmp = %tmp.display(),
            path = %path.display(),
            error = %err,
            "failed to rename status snapshot into place"
        );
        if let Err(remove_err) = std::fs::remove_file(&tmp) {
            tracing::warn!(
                path = %tmp.display(),
                error = %remove_err,
                "failed to remove leftover temporary status snapshot"
            );
        }
    }
}

fn short_project_id(id: &str) -> &str {
    if let Some(rest) = id.strip_prefix("sess_") {
        rest.get(..8).unwrap_or(rest)
    } else {
        id
    }
}

pub(crate) fn announce_dispatch(
    config: &DispatcherConfig,
    board: &Board,
    choice: &DispatchChoice,
    tasks_done: usize,
    run_started: Instant,
) {
    let dispatch_kind = match choice {
        DispatchChoice::Bootstrap => TaskKind::Bootstrap,
        DispatchChoice::Reason => TaskKind::Reason,
        DispatchChoice::Explore(_) => TaskKind::Explore,
    };
    let dispatch_intent = match choice {
        DispatchChoice::Explore(id) => Some(id.clone()),
        DispatchChoice::Bootstrap | DispatchChoice::Reason => None,
    };
    let project = short_project_id(&board.project_id);
    if let Some(intent) = dispatch_intent.as_deref() {
        tracing::info!(
            project = %project,
            task = %dispatch_kind,
            intent = %intent,
            tasks_done,
            facts = board.facts.len(),
            intents = board.intents.len(),
            "dispatching worker task"
        );
    } else {
        tracing::info!(
            project = %project,
            task = %dispatch_kind,
            tasks_done,
            facts = board.facts.len(),
            intents = board.intents.len(),
            "dispatching worker task"
        );
    }
    write_status(
        config,
        board,
        "running_task",
        Some(dispatch_kind),
        dispatch_intent.as_deref(),
        tasks_done,
        run_started,
    );
    harness_protocol::audit::record_audit(
        "dispatcher.dispatch",
        None,
        None,
        None,
        serde_json::json!({
            "project_id": board.project_id,
            "task": dispatch_kind.to_string(),
            "intent_id": dispatch_intent,
            "tasks_done": tasks_done,
            "facts": board.facts.len(),
            "intents": board.intents.len(),
        }),
    );
}

pub(crate) fn announce_stop(
    config: &DispatcherConfig,
    board: &Board,
    stop_reason: StopReason,
    tasks_done: usize,
    run_started: Instant,
) {
    let final_state = match stop_reason {
        StopReason::Completed => "completed",
        StopReason::NoProgress => "no_progress",
        StopReason::MaxIterations => "max_iterations",
        StopReason::TimeBudget => "time_budget",
    };
    tracing::info!(
        project = %short_project_id(&board.project_id),
        stop = %final_state,
        tasks = tasks_done,
        facts = board.facts.len(),
        intents = board.intents.len(),
        "dispatcher stopped"
    );
    write_status(
        config,
        board,
        final_state,
        None,
        None,
        tasks_done,
        run_started,
    );
    harness_protocol::audit::record_audit(
        "dispatcher.stopped",
        None,
        None,
        None,
        serde_json::json!({
            "project_id": board.project_id,
            "stop_reason": format!("{stop_reason:?}"),
            "tasks_done": tasks_done,
            "facts": board.facts.len(),
            "intents": board.intents.len(),
        }),
    );
}

pub(crate) fn log_task_finished(
    config: &DispatcherConfig,
    board: &Board,
    record: &TaskRecord,
    tasks_done: usize,
    run_started: Instant,
) {
    let project = short_project_id(&board.project_id);
    if let Some(err) = record.error.as_deref() {
        tracing::warn!(
            project = %project,
            task = %record.kind,
            elapsed_ms = record.elapsed_ms,
            facts = board.facts.len(),
            intents = board.intents.len(),
            error = %err,
            "worker task failed"
        );
    } else {
        tracing::info!(
            project = %project,
            task = %record.kind,
            ok = record.ok,
            elapsed_ms = record.elapsed_ms,
            facts = board.facts.len(),
            intents = board.intents.len(),
            "worker task finished"
        );
    }
    write_status(
        config,
        board,
        "between_tasks",
        None,
        None,
        tasks_done,
        run_started,
    );
    harness_protocol::audit::record_audit(
        "dispatcher.task_finished",
        None,
        None,
        None,
        serde_json::json!({
            "project_id": board.project_id,
            "task": record.kind.to_string(),
            "intent_id": record.intent_id,
            "ok": record.ok,
            "elapsed_ms": record.elapsed_ms,
            "error": record.error,
            "tasks_done": tasks_done,
            "facts": board.facts.len(),
        }),
    );
}
