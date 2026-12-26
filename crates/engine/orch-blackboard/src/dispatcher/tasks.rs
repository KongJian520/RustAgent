//! Worker execution and structured outcome application for the blackboard dispatcher.

use std::time::{Duration, Instant};

use harness_protocol::{ControlPriority, ControlSource, ProtocolError, ToolProgressKind};

use super::Dispatcher;
use super::budget::{conclude_timeout, dispatch_timeout};
use crate::parse::{
    BootstrapOutcome, CompletionDraft, ExploreOutcome, ReasonOutcome, RetractDraft,
    parse_bootstrap, parse_explore, parse_reason,
};
use crate::prompts;
use crate::{
    CompletionVerdict, IntentPlanSpec, OrchestrationError, TaskExecutor, TaskKind, TaskRecord,
    TaskRequest,
};

pub(crate) fn is_transient_provider_error(err: &ProtocolError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    [
        "http 503",
        "no_healthy_account",
        "all accounts are temporarily unavailable",
        "http 429",
        "rate limit",
        "overloaded",
        "temporarily unavailable",
        "http 502",
        "http 504",
    ]
    .iter()
    .any(|needle| msg.contains(needle))
}

pub(crate) async fn call_executor<E: TaskExecutor + ?Sized>(
    executor: &E,
    request: TaskRequest,
) -> (Result<String, ProtocolError>, u64) {
    let started = Instant::now();
    let timeout = request.timeout;
    let conclude = request.conclude_timeout;
    let result = if let Some(limit) = timeout {
        // Give the executor its task budget plus its declared conclude budget and a small
        // grace for scope cleanup/interceptor disposal. The outer guard must never cut a
        // running conclude phase short.
        let guard = limit
            .saturating_add(conclude.unwrap_or(Duration::ZERO))
            .saturating_add(Duration::from_secs(15));
        match tokio::time::timeout(guard, executor.execute(request)).await {
            Ok(result) => result,
            Err(_) => Err(ProtocolError::Tool {
                tool: "blackboard-dispatcher".into(),
                call_id: None,
                message: format!(
                    "task exceeded its {:.1}s timeout (executor did not return)",
                    limit.as_secs_f64()
                ),
            }),
        }
    } else {
        executor.execute(request).await
    };
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    (result, elapsed_ms)
}

impl<E: TaskExecutor + ?Sized> Dispatcher<'_, E> {
    pub(super) async fn execute_bootstrap(
        &mut self,
    ) -> Result<(TaskRecord, bool), OrchestrationError> {
        let kind = TaskKind::Bootstrap;
        let mut prompt = prompts::bootstrap_prompt(self.board);
        prompts::append_prompt_hints(
            &mut prompt,
            self.config.prompt_advisor.as_deref(),
            self.board,
        );
        let (result, elapsed_ms) = call_executor(
            self.executor,
            TaskRequest {
                project_id: self.board.project_id.clone(),
                kind,
                prompt,
                timeout: dispatch_timeout(self.config, self.budget.deadline(), kind),
                conclude_timeout: conclude_timeout(self.config, kind),
                provider: self.config.bootstrap_provider.clone(),
                live_clues: self.live_clues.clone(),
            },
        )
        .await;
        let mut record = Self::empty_record(kind, None, elapsed_ms);
        let mut transient = false;
        match result {
            Err(err) => {
                transient = is_transient_provider_error(&err);
                record.error = Some(err.to_string());
            }
            Ok(raw) => {
                record.raw_output = Some(raw.clone());
                match parse_bootstrap(&raw) {
                    Ok(BootstrapOutcome::Complete(completion)) => {
                        let _ = self.try_complete(completion, &mut record)?;
                    }
                    Ok(BootstrapOutcome::Fact(fact)) => {
                        let created = self
                            .board
                            .add_fact(
                                fact.description,
                                fact.evidence,
                                vec!["f1".into()],
                                &self.config.worker_name,
                            )
                            .map_err(OrchestrationError::Board)?;
                        if !fact.tags.is_empty() {
                            self.board.tag_fact(&created.id, fact.tags);
                        }
                        record.ok = true;
                    }
                    Ok(BootstrapOutcome::Noop) => record.ok = true,
                    Err(err) => record.error = Some(format!("parse error: {err}")),
                }
            }
        }
        Ok((record, transient))
    }

    pub(super) async fn execute_reason(
        &mut self,
        skeptic_mode: bool,
    ) -> Result<(TaskRecord, bool, bool), OrchestrationError> {
        let kind = TaskKind::Reason;
        let prompt = prompts::reason_prompt_with_skeptic(
            self.board,
            self.config.max_intents_per_reason,
            skeptic_mode,
        );
        let (mut result, mut elapsed_ms) = call_executor(
            self.executor,
            TaskRequest {
                project_id: self.board.project_id.clone(),
                kind,
                prompt: prompt.clone(),
                timeout: dispatch_timeout(self.config, self.budget.deadline(), kind),
                conclude_timeout: conclude_timeout(self.config, kind),
                provider: self.config.reason_provider.clone(),
                live_clues: None,
            },
        )
        .await;
        if result.as_ref().is_err_and(Self::is_task_timeout) {
            let retry_timeout = dispatch_timeout(self.config, self.budget.deadline(), kind);
            if retry_timeout.is_some_and(|timeout| timeout >= Duration::from_secs(5)) {
                tracing::warn!("reason timed out; retrying once in a fresh session");
                let (retry_result, retry_elapsed_ms) = call_executor(
                    self.executor,
                    TaskRequest {
                        project_id: self.board.project_id.clone(),
                        kind,
                        prompt,
                        timeout: retry_timeout,
                        conclude_timeout: conclude_timeout(self.config, kind),
                        provider: self.config.reason_provider.clone(),
                        live_clues: None,
                    },
                )
                .await;
                result = retry_result;
                elapsed_ms = elapsed_ms.saturating_add(retry_elapsed_ms);
            }
        }
        let mut record = Self::empty_record(kind, None, elapsed_ms);
        let mut re_reason = false;
        let mut transient = false;
        match result {
            Err(err) => {
                transient = is_transient_provider_error(&err);
                record.error = Some(err.to_string());
            }
            Ok(raw) => {
                record.raw_output = Some(raw.clone());
                re_reason = self.apply_reason_output(&raw, &mut record)?;
            }
        }
        Ok((record, re_reason, transient))
    }

    pub(super) fn apply_explore_outcome(
        &mut self,
        intent_id: &str,
        result: Result<String, ProtocolError>,
        elapsed_ms: u64,
    ) -> Result<(TaskRecord, bool), OrchestrationError> {
        let mut record =
            Self::empty_record(TaskKind::Explore, Some(intent_id.to_owned()), elapsed_ms);
        let mut transient = false;
        match result {
            Err(err) if is_transient_provider_error(&err) => {
                transient = true;
                record.error = Some(err.to_string());
                let _ = self
                    .board
                    .release_intent(intent_id, &self.config.worker_name)
                    .map_err(OrchestrationError::Board)?;
                tracing::warn!(
                    intent_id,
                    error = %err,
                    "released intent back to open after transient provider error"
                );
            }
            Err(err) => {
                record.error = Some(err.to_string());
                self.board
                    .abandon_intent(
                        intent_id,
                        &self.config.worker_name,
                        &format!("worker error: {err}"),
                    )
                    .map_err(OrchestrationError::Board)?;
            }
            Ok(raw) => {
                record.raw_output = Some(raw.clone());
                match parse_explore(&raw) {
                    Ok(ExploreOutcome::Fact { fact, retract }) => {
                        let created = self
                            .board
                            .conclude_intent(
                                intent_id,
                                &self.config.worker_name,
                                fact.description,
                                fact.evidence,
                            )
                            .map_err(OrchestrationError::Board)?;
                        if !fact.tags.is_empty() {
                            self.board.tag_fact(&created.id, fact.tags);
                        }
                        let (_, rejected) = self.apply_retracts(&retract, Some(&created.id));
                        if !rejected.is_empty() {
                            record.error =
                                Some(format!("rejected retracts: {}", rejected.join("; ")));
                        }
                        record.ok = true;
                    }
                    Ok(ExploreOutcome::Abandon { reason, retract }) => {
                        self.board
                            .abandon_intent(intent_id, &self.config.worker_name, &reason)
                            .map_err(OrchestrationError::Board)?;
                        let (_, rejected) = self.apply_retracts(&retract, None);
                        if !rejected.is_empty() {
                            record.error =
                                Some(format!("rejected retracts: {}", rejected.join("; ")));
                        }
                        record.ok = true;
                    }
                    Err(err) => {
                        record.error = Some(format!("parse error: {err}"));
                        self.board
                            .abandon_intent(
                                intent_id,
                                &self.config.worker_name,
                                &format!("unparseable worker output: {err}"),
                            )
                            .map_err(OrchestrationError::Board)?;
                    }
                }
            }
        }
        Ok((record, transient))
    }

    fn apply_reason_output(
        &mut self,
        raw: &str,
        record: &mut TaskRecord,
    ) -> Result<bool, OrchestrationError> {
        let mut re_reason = false;
        match parse_reason(raw) {
            Ok(ReasonOutcome::Complete(completion)) => {
                let rejected = self.try_complete(completion, record)?;
                re_reason = rejected && self.board.next_open_intent().is_none();
            }
            Ok(ReasonOutcome::Intents { retract, intents }) => {
                let (_, mut rejected) = self.apply_retracts(&retract, None);
                let mut added = 0usize;
                for draft in intents {
                    if added >= self.config.max_intents_per_reason {
                        break;
                    }
                    match self.board.add_intent_with_plan(
                        draft.from,
                        draft.description,
                        &self.config.worker_name,
                        IntentPlanSpec {
                            lane: draft.lane,
                            after: draft.after,
                            waiting_on: draft.waiting_on,
                            plan_item_id: draft.plan_item_id,
                        },
                    ) {
                        Ok(_) => added += 1,
                        Err(err) if err.contains("duplicate") => {}
                        Err(err) => rejected.push(err),
                    }
                }
                if !rejected.is_empty() {
                    record.error = Some(format!("rejected updates: {}", rejected.join("; ")));
                }
                record.ok = true;
            }
            Ok(ReasonOutcome::Retract(retract)) => {
                let (retired, rejected) = self.apply_retracts(&retract, None);
                if !rejected.is_empty() {
                    record.error = Some(format!("rejected retracts: {}", rejected.join("; ")));
                }
                re_reason = retired > 0 && self.board.next_open_intent().is_none();
                record.ok = true;
            }
            Ok(ReasonOutcome::ClearWaiting(intent_ids)) => {
                let mut rejected = Vec::new();
                for intent_id in intent_ids {
                    if let Err(err) = self.board.clear_intent_waiting(&intent_id) {
                        rejected.push(err);
                    }
                }
                if !rejected.is_empty() {
                    record.error = Some(format!("rejected wait clears: {}", rejected.join("; ")));
                }
                record.ok = true;
            }
            Ok(ReasonOutcome::Noop) => record.ok = true,
            Err(err) => record.error = Some(format!("parse error: {err}")),
        }
        Ok(re_reason)
    }

    fn try_complete(
        &mut self,
        completion: CompletionDraft,
        record: &mut TaskRecord,
    ) -> Result<bool, OrchestrationError> {
        let (completed, _) = self.sync_completion_guard()?;
        if completed {
            record.ok = true;
            return Ok(false);
        }
        if let Some(guard) = &self.config.completion_guard
            && let CompletionVerdict::Reject(reason) = guard.validate_completion(self.board)
        {
            let _ = self.board.add_hint(&reason, "system");
            self.record_goal_event(
                ToolProgressKind::Stalled,
                format!("Completion claim rejected: {reason}"),
            );
            self.notify_control(
                ControlSource::Orchestrator,
                ControlPriority::High,
                format!("Completion claim rejected: {reason}"),
                "blackboard:completion-rejected",
            );
            record.error = Some(format!("completion rejected: {reason}"));
            record.ok = true;
            return Ok(true);
        }
        self.board
            .complete(
                completion.from,
                completion.description,
                &self.config.worker_name,
            )
            .map_err(OrchestrationError::Board)?;
        record.ok = true;
        Ok(false)
    }

    fn apply_retracts(
        &mut self,
        retracts: &[RetractDraft],
        superseded_by: Option<&str>,
    ) -> (usize, Vec<String>) {
        let mut retired = 0usize;
        let mut rejected = Vec::new();
        for draft in retracts {
            match self
                .board
                .retire_fact(&draft.id, &draft.reason, superseded_by.map(str::to_owned))
            {
                Ok(true) => {
                    retired += 1;
                    tracing::info!(
                        project = %self.board.project_id,
                        fact_id = %draft.id,
                        superseded_by = superseded_by.unwrap_or("-"),
                        reason = %draft.reason,
                        "retired disproven blackboard fact"
                    );
                }
                Ok(false) => {}
                Err(err) => rejected.push(err),
            }
        }
        (retired, rejected)
    }

    fn empty_record(kind: TaskKind, intent_id: Option<String>, elapsed_ms: u64) -> TaskRecord {
        TaskRecord {
            kind,
            intent_id,
            ok: false,
            error: None,
            raw_output: None,
            elapsed_ms,
        }
    }

    fn is_task_timeout(err: &ProtocolError) -> bool {
        err.to_string().contains("timed out after")
    }
}
