//! [`TaskExecutor`] adapter that runs each blackboard task through an [`AgentRunner`] in a
//! fresh child scope with its own session (so worker transcripts never leak into each other).
//!
//! When a task hits its wall-clock limit the worker scope is cancelled, then a short
//! *conclude phase* runs in the same session with tools blocked, asking the worker to return
//! the JSON contract from evidence it already gathered. This salvages findings that would
//! otherwise be lost with the worker's transcript.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{fn_interceptor, BoxFuture, InterceptOutcome, Priority, Scope, SlotName};
use harness_protocol::{
    record_audit, AfterToolHook, AgentContext, AgentId, AgentRunner, BeforeToolHook, ModelProvider,
    ProtocolError, SessionId, ToolCapability, ToolOutput, ToolRegistry, ToolResultContext, TurnId,
    TurnInput, TurnOutcome,
};
use tokio::sync::watch;

use crate::parse::{parse_bootstrap, parse_explore, parse_reason, ParseError};
use crate::provenance::EvidenceObserver;
use crate::{TaskExecutor, TaskKind, TaskRequest};

const REASON_REPAIR_TIMEOUT: Duration = Duration::from_secs(20);

const CONCLUDE_PROMPT: &str =
    "You have reached the time limit for this task and must stop doing further work.\n\
Do NOT call any tools; tool use is disabled for this phase.\n\
Your conversation so far is preserved above. Re-read the task instructions and the output \
contract of your original task. Based only on evidence you already gathered, return immediately \
with the single required raw JSON object for that contract (for example a confirmed fact, a \
completion claim, new intents, or the contract's no-op/abandon form if nothing was confirmed). \
Do not include commentary or markdown fences.";

const MAX_STEPS_PROMPT: &str = "You have reached the maximum number of steps for this task and must stop doing further work.\n\
Do NOT call any tools; tool use is disabled for this phase.\n\
Your conversation so far is preserved above. Re-read the task instructions and the output \
contract of your original task. Based only on evidence you already gathered, return immediately \
with the single required raw JSON object for that contract (for example a confirmed fact, a \
completion claim, new intents, or the contract's no-op/abandon form if nothing was confirmed). \
Do not include commentary or markdown fences.";

fn timed_out(limit: Duration) -> ProtocolError {
    ProtocolError::Tool {
        tool: "blackboard-dispatcher".into(),
        call_id: None,
        message: format!(
            "worker task timed out after {:.1}s and was cancelled",
            limit.as_secs_f64()
        ),
    }
}

fn is_empty_explore_object(raw: &str) -> bool {
    let trimmed = raw.trim();
    let candidate = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|rest| rest.trim().strip_suffix("```"))
        .map_or(trimmed, str::trim);
    serde_json::from_str::<serde_json::Value>(candidate)
        .ok()
        .and_then(|value| value.as_object().map(serde_json::Map::is_empty))
        .unwrap_or(false)
}

fn validate_task_output(kind: TaskKind, raw: &str) -> Result<(), ParseError> {
    match kind {
        TaskKind::Bootstrap => parse_bootstrap(raw).map(|_| ()),
        TaskKind::Explore => {
            if is_empty_explore_object(raw) {
                return Err(ParseError::InvalidShape {
                    kind: "explore",
                    expected: "a confirmed fact or {\"abandon\":true,\"reason\":\"...\"} (empty {} is invalid)",
                });
            }
            parse_explore(raw).map(|_| ())
        }
        TaskKind::Reason => parse_reason(raw).map(|_| ()),
    }
}

fn emit_provenance_audit(
    context: &AgentContext,
    kind: TaskKind,
    prompt: &str,
    raw: &str,
    observer: Option<&EvidenceObserver>,
) {
    let Some(observer) = observer else {
        return;
    };
    for warning in observer.inspect_output(kind, prompt, raw) {
        tracing::warn!(
            task_kind = %kind,
            warning_kind = warning.kind,
            detail = %warning.detail,
            "blackboard provenance shadow-audit warning (would_reject)"
        );
        record_audit(
            "blackboard.provenance_warning",
            Some(context.session_id),
            Some(context.agent_id),
            Some(context.scope.id()),
            serde_json::json!({
                "task_kind": kind.to_string(),
                "warning_kind": warning.kind,
                "detail": warning.detail,
            }),
        );
    }
}

fn install_clue_broadcast(
    scope: &Scope,
    rx: watch::Receiver<Vec<String>>,
) -> Result<(), ProtocolError> {
    let seen = Arc::new(AtomicUsize::new(rx.borrow().len()));
    let interceptor = fn_interceptor::<AfterToolHook, _>(move |mut ctx: ToolResultContext| {
        let rx = rx.clone();
        let seen = Arc::clone(&seen);
        Box::pin(async move {
            let new_clues: Vec<String> = {
                let latest = rx.borrow();
                let prev = seen.load(Ordering::Relaxed);
                if latest.len() > prev {
                    seen.store(latest.len(), Ordering::Relaxed);
                    latest[prev..].to_vec()
                } else {
                    Vec::new()
                }
            };
            if !new_clues.is_empty() {
                tracing::info!(
                    tool = %ctx.invocation.tool,
                    count = new_clues.len(),
                    "broadcast new blackboard clue into in-flight worker"
                );
                ctx.output.content.push_str("\n\n[new blackboard clue] ");
                ctx.output.content.push_str(&new_clues.join(" | "));
            }
            Ok(InterceptOutcome::Continue(ctx))
        })
    });
    scope
        .intercept::<AfterToolHook>(Priority::NORMAL, Arc::new(interceptor))
        .map(|_| ())
        .map_err(ProtocolError::from)
}

fn parse_repair_prompt(kind: TaskKind, error: &ParseError) -> String {
    format!(
        "Your previous output could not be accepted ({error}). Do NOT call any tools.\n\
         Return ONLY a single valid JSON object matching the {kind} output contract.\n\
         Explore: {{\"fact\":{{\"description\":\"...\",\"evidence\":[\"...\"]}}}} or {{\"abandon\":true,\"reason\":\"...\"}} (optional \"retract\").\n\
         Reason: {{\"intents\":[{{\"from\":[\"f1\"],\"description\":\"...\"}}]}} or {{\"complete\":...}} or {{\"retract\":[...]}} or {{}}.\n\
         Bootstrap: {{\"fact\":...}} / {{\"complete\":...}} / {{\"noop\":true}}. No commentary or markdown fences."
    )
}

struct OutcomeMeta<'a> {
    kind: TaskKind,
    prompt: &'a str,
    observer: Option<&'a EvidenceObserver>,
    conclude_timeout: Option<Duration>,
    provider: Option<&'a str>,
}

enum TurnRun {
    Completed(TurnOutcome),
    Concluded(String),
}

/// Executes tasks with the kernel's configured [`AgentRunner`] (typically `runner.react`).
#[derive(Clone)]
pub struct RunnerTaskExecutor {
    scope: Scope,
    runner: Arc<dyn AgentRunner>,
    role: String,
}

impl RunnerTaskExecutor {
    /// Creates an executor forking worker scopes from `scope` and calling `runner`.
    #[must_use]
    pub fn new(scope: Scope, runner: Arc<dyn AgentRunner>) -> Self {
        Self {
            scope,
            runner,
            role: "blackboard-worker".into(),
        }
    }

    /// Overrides the logical role label recorded in agent contexts.
    #[must_use]
    pub fn with_role(mut self, role: impl Into<String>) -> Self {
        self.role = role.into();
        self
    }

    fn bind_provider(&self, scope: &Scope, provider: Option<&str>) -> Result<(), ProtocolError> {
        let Some(name) = provider else {
            return Ok(());
        };
        let slot = SlotName::try_new(name).map_err(ProtocolError::from)?;
        let model = self.scope.resolve_named::<dyn ModelProvider>(&slot).ok_or_else(|| {
            ProtocolError::Tool {
                tool: "blackboard-dispatcher".into(),
                call_id: None,
                message: format!(
                    "model provider slot `{name}` is not registered (configure \"provider.openai\" providers or another plugin)"
                ),
            }
        })?;
        scope.provide_local::<dyn ModelProvider>(model)?;
        Ok(())
    }

    fn configure_worker_hooks(
        scope: &Scope,
        kind: TaskKind,
        live_clues: Option<watch::Receiver<Vec<String>>>,
    ) -> Result<Option<EvidenceObserver>, ProtocolError> {
        match kind {
            TaskKind::Reason => {
                let deny_tools = fn_interceptor::<BeforeToolHook, _>(|_invocation| {
                    Box::pin(async {
                        Ok(InterceptOutcome::ShortCircuit(ToolOutput::denied(
                            "Tool use is disabled during REASON. Read the board snapshot and \
                             return the required JSON object directly.",
                        )))
                    })
                });
                scope
                    .intercept::<BeforeToolHook>(Priority::HIGH, Arc::new(deny_tools))
                    .map(|_| None)
                    .map_err(ProtocolError::from)
            }
            TaskKind::Bootstrap | TaskKind::Explore => {
                crate::loop_breaker::install(scope)?;
                if let Some(rx) = live_clues {
                    install_clue_broadcast(scope, rx)?;
                }
                let observer = EvidenceObserver::install(scope)?;
                Ok(Some(observer))
            }
        }
    }

    /// Runs a short same-session turn with tools blocked to force a JSON conclusion.
    async fn finish_same_session(
        &self,
        session_id: SessionId,
        agent_id: AgentId,
        kind: TaskKind,
        provider: Option<&str>,
        conclude_timeout: Duration,
        prompt: String,
    ) -> Result<String, ProtocolError> {
        let scope = self
            .scope
            .fork(format!("blackboard:conclude:{kind}"))
            .map_err(ProtocolError::from)?;
        if let Err(err) = self.bind_provider(&scope, provider) {
            scope.cancel_token().cancel();
            scope.dispose().await;
            return Err(err);
        }
        let deny_tools = fn_interceptor::<BeforeToolHook, _>(|_invocation| {
            Box::pin(async {
                Ok(InterceptOutcome::ShortCircuit(ToolOutput::denied(
                    "Tool use is disabled during the conclude phase. Return the required JSON \
                     object now based on evidence already gathered.",
                )))
            })
        });
        if let Err(err) = scope.intercept::<BeforeToolHook>(Priority::HIGH, Arc::new(deny_tools)) {
            scope.dispose().await;
            return Err(ProtocolError::from(err));
        }

        let context = AgentContext {
            session_id,
            agent_id,
            role: self.role.clone(),
            scope: scope.clone(),
        };
        let input = TurnInput {
            turn_id: TurnId::new(),
            prompt,
            images: Vec::new(),
            metadata: BTreeMap::new(),
        };
        let result =
            tokio::time::timeout(conclude_timeout, self.runner.run_turn(&context, input)).await;
        scope.cancel_token().cancel();
        scope.dispose().await;

        match result {
            Ok(Ok(
                TurnOutcome::Completed(summary) | TurnOutcome::MaxStepsReached { partial: summary },
            )) => {
                if summary.final_text.trim().is_empty() {
                    Err(timed_out(conclude_timeout))
                } else {
                    Ok(summary.final_text)
                }
            }
            Ok(Ok(TurnOutcome::Cancelled { .. })) | Err(_) => Err(timed_out(conclude_timeout)),
            Ok(Err(err)) => Err(err),
            Ok(Ok(other)) => Err(ProtocolError::Tool {
                tool: "blackboard-dispatcher".into(),
                call_id: None,
                message: format!("unexpected conclude outcome: {other:?}"),
            }),
        }
    }

    async fn run_turn_with_timeout(
        &self,
        worker_scope: &Scope,
        context: &AgentContext,
        turn: TurnInput,
        timeout: Option<Duration>,
        meta: &OutcomeMeta<'_>,
    ) -> Result<TurnRun, ProtocolError> {
        let outcome = if let Some(limit) = timeout {
            if let Ok(outcome) =
                tokio::time::timeout(limit, self.runner.run_turn(context, turn)).await
            {
                outcome
            } else {
                worker_scope.cancel_token().cancel();
                worker_scope.dispose().await;
                let Some(conclude_timeout) = meta.conclude_timeout else {
                    return Err(timed_out(limit));
                };
                tracing::warn!(
                    task_kind = %meta.kind,
                    "worker task hit its time limit; attempting same-session conclude phase"
                );
                let summary = self
                    .finish_same_session(
                        context.session_id,
                        context.agent_id,
                        meta.kind,
                        meta.provider,
                        conclude_timeout,
                        CONCLUDE_PROMPT.to_owned(),
                    )
                    .await
                    .inspect(|summary| {
                        tracing::info!(
                            task_kind = %meta.kind,
                            chars = summary.len(),
                            "conclude phase returned a result"
                        );
                    })
                    .inspect_err(|err| {
                        tracing::warn!(
                            task_kind = %meta.kind,
                            error = %err,
                            "conclude phase failed"
                        );
                    })?;
                return Ok(TurnRun::Concluded(summary));
            }
        } else {
            self.runner.run_turn(context, turn).await
        };
        worker_scope.dispose().await;
        outcome.map(TurnRun::Completed)
    }
}

impl TaskExecutor for RunnerTaskExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            let worker_scope = self
                .scope
                .fork(format!("blackboard:{}", request.kind))
                .map_err(ProtocolError::from)?;
            if let Some(base) = self.scope.resolve::<dyn ToolRegistry>() {
                let scoped = if request.kind == TaskKind::Reason {
                    let capability = ToolCapability::none();
                    worker_scope
                        .provide_local::<ToolCapability>(Arc::new(capability.clone()))
                        .map_err(ProtocolError::from)?;
                    base.filtered(capability.filter().clone())
                } else {
                    base.scoped_view().unwrap_or(base)
                };
                worker_scope
                    .provide_local::<dyn ToolRegistry>(scoped)
                    .map_err(ProtocolError::from)?;
            }
            let provider = request.provider.clone();
            if let Err(err) = self.bind_provider(&worker_scope, provider.as_deref()) {
                worker_scope.cancel_token().cancel();
                worker_scope.dispose().await;
                return Err(err);
            }
            let observer = match Self::configure_worker_hooks(
                &worker_scope,
                request.kind,
                request.live_clues.clone(),
            ) {
                Ok(observer) => observer,
                Err(err) => {
                    worker_scope.cancel_token().cancel();
                    worker_scope.dispose().await;
                    return Err(err);
                }
            };
            let context = AgentContext {
                session_id: SessionId::new(),
                agent_id: AgentId::new(),
                role: self.role.clone(),
                scope: worker_scope.clone(),
            };
            let metadata: BTreeMap<String, serde_json::Value> = BTreeMap::from([
                ("task_kind".to_owned(), request.kind.to_string().into()),
                ("project_id".to_owned(), request.project_id.into()),
            ]);
            let prompt_snapshot = request.prompt.clone();
            let turn = TurnInput {
                turn_id: TurnId::new(),
                prompt: request.prompt,
                images: Vec::new(),
                metadata,
            };
            let meta = OutcomeMeta {
                kind: request.kind,
                prompt: &prompt_snapshot,
                observer: observer.as_ref(),
                conclude_timeout: request.conclude_timeout,
                provider: provider.as_deref(),
            };
            match self
                .run_turn_with_timeout(&worker_scope, &context, turn, request.timeout, &meta)
                .await?
            {
                TurnRun::Concluded(summary) => Ok(summary),
                TurnRun::Completed(outcome) => {
                    self.normalize_outcome(&context, &meta, outcome).await
                }
            }
        })
    }
}

impl RunnerTaskExecutor {
    async fn normalize_outcome(
        &self,
        context: &AgentContext,
        meta: &OutcomeMeta<'_>,
        outcome: TurnOutcome,
    ) -> Result<String, ProtocolError> {
        let kind = meta.kind;
        let repair_timeout = meta
            .conclude_timeout
            .map(|timeout| timeout.min(Duration::from_secs(30)))
            .filter(|timeout| !timeout.is_zero())
            .or(match kind {
                TaskKind::Reason => Some(REASON_REPAIR_TIMEOUT),
                TaskKind::Bootstrap | TaskKind::Explore => None,
            });
        match outcome {
            TurnOutcome::Completed(summary) => {
                let text = summary.final_text;
                if let Some(timeout) = repair_timeout
                    && let Err(parse_error) = validate_task_output(kind, &text)
                {
                    tracing::warn!(
                        task_kind = %kind,
                        error = %parse_error,
                        "worker output parse failed; attempting same-session format repair"
                    );
                    match self
                        .finish_same_session(
                            context.session_id,
                            context.agent_id,
                            kind,
                            meta.provider,
                            timeout,
                            parse_repair_prompt(kind, &parse_error),
                        )
                        .await
                    {
                        Ok(repaired) => {
                            emit_provenance_audit(
                                context,
                                kind,
                                meta.prompt,
                                &repaired,
                                meta.observer,
                            );
                            return Ok(repaired);
                        }
                        Err(err) => tracing::warn!(
                            task_kind = %kind,
                            error = %err,
                            "format repair failed; returning original output"
                        ),
                    }
                }
                emit_provenance_audit(context, kind, meta.prompt, &text, meta.observer);
                Ok(text)
            }
            TurnOutcome::MaxStepsReached { partial } => {
                if let Some(timeout) = repair_timeout {
                    tracing::warn!(
                        task_kind = %kind,
                        "worker hit max steps; attempting same-session conclude phase"
                    );
                    match self
                        .finish_same_session(
                            context.session_id,
                            context.agent_id,
                            kind,
                            meta.provider,
                            timeout,
                            MAX_STEPS_PROMPT.to_owned(),
                        )
                        .await
                    {
                        Ok(repaired) => {
                            tracing::info!(
                                task_kind = %kind,
                                chars = repaired.len(),
                                "max-steps conclude phase returned a result"
                            );
                            return Ok(repaired);
                        }
                        Err(err) => tracing::warn!(
                            task_kind = %kind,
                            error = %err,
                            "max-steps conclude phase failed; returning partial output"
                        ),
                    }
                }
                Ok(partial.final_text)
            }
            TurnOutcome::Cancelled { .. } => Err(ProtocolError::Cancelled),
            other => Err(ProtocolError::Tool {
                tool: "blackboard-dispatcher".into(),
                call_id: None,
                message: format!("unexpected turn outcome: {other:?}"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_explore_object_triggers_validation_repair() {
        assert!(validate_task_output(TaskKind::Explore, "{}").is_err());
        assert!(validate_task_output(TaskKind::Explore, "  { } \n").is_err());
        assert!(validate_task_output(TaskKind::Explore, "```json\n{}\n```").is_err());
        assert!(
            validate_task_output(TaskKind::Explore, r#"{"abandon":true,"reason":"dead end"}"#)
                .is_ok()
        );
        assert!(validate_task_output(TaskKind::Reason, "{}").is_ok());
    }
}
