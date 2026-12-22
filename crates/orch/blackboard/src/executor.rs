//! [`TaskExecutor`] adapter that runs each blackboard task through an [`AgentRunner`] in a
//! fresh child scope with its own session (so worker transcripts never leak into each other).
//!
//! When a task hits its wall-clock limit the worker scope is cancelled, then a short
//! *conclude phase* runs in the same session with tools blocked, asking the worker to return
//! the JSON contract from evidence it already gathered. This salvages findings that would
//! otherwise be lost with the worker's transcript.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{BoxFuture, InterceptOutcome, Priority, Scope, SlotName, fn_interceptor};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, BeforeToolHook, ModelProvider, ProtocolError, SessionId,
    ToolOutput, ToolRegistry, TurnId, TurnInput, TurnOutcome, record_audit,
};

use crate::parse::{parse_bootstrap, parse_explore, parse_reason};
use crate::provenance::EvidenceObserver;
use crate::{TaskExecutor, TaskKind, TaskRequest};

const REASON_REPAIR_TIMEOUT: Duration = Duration::from_secs(20);

const CONCLUDE_PROMPT: &str = "You have reached the time limit for this task and must stop doing further work.\n\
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

fn validate_task_output(kind: TaskKind, raw: &str) -> Result<(), String> {
    match kind {
        TaskKind::Bootstrap => parse_bootstrap(raw).map(|_| ()),
        TaskKind::Explore => parse_explore(raw).map(|_| ()),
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

fn parse_repair_prompt(kind: TaskKind, error: &str) -> String {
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
}

impl TaskExecutor for RunnerTaskExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            let worker_scope = self
                .scope
                .fork(format!("blackboard:{}", request.kind))
                .map_err(ProtocolError::from)?;
            if let Some(base) = self.scope.resolve::<dyn ToolRegistry>()
                && let Some(scoped) = base.scoped_view()
            {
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
            let observer = match Self::configure_worker_hooks(&worker_scope, request.kind) {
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
                metadata,
            };
            let outcome = if let Some(limit) = request.timeout {
                if let Ok(outcome) =
                    tokio::time::timeout(limit, self.runner.run_turn(&context, turn)).await
                {
                    outcome
                } else {
                    // Stop model/tool work started inside this worker scope and clean it up.
                    worker_scope.cancel_token().cancel();
                    worker_scope.dispose().await;
                    let Some(conclude_timeout) = request.conclude_timeout else {
                        return Err(timed_out(limit));
                    };
                    tracing::warn!(
                        task_kind = %request.kind,
                        "worker task hit its time limit; attempting same-session conclude phase"
                    );
                    // Same session_id => the runner reloads the full prior transcript from
                    // the JSONL event log, while this fresh scope blocks all tool calls.
                    return match self
                        .finish_same_session(
                            context.session_id,
                            context.agent_id,
                            request.kind,
                            provider.as_deref(),
                            conclude_timeout,
                            CONCLUDE_PROMPT.to_owned(),
                        )
                        .await
                    {
                        Ok(summary) => {
                            tracing::info!(
                                task_kind = %request.kind,
                                chars = summary.len(),
                                "conclude phase returned a result"
                            );
                            Ok(summary)
                        }
                        Err(err) => {
                            tracing::warn!(
                                task_kind = %request.kind,
                                error = %err,
                                "conclude phase failed"
                            );
                            Err(err)
                        }
                    };
                }
            } else {
                self.runner.run_turn(&context, turn).await
            };
            worker_scope.dispose().await;
            let meta = OutcomeMeta {
                kind: request.kind,
                prompt: &prompt_snapshot,
                observer: observer.as_ref(),
                conclude_timeout: request.conclude_timeout,
                provider: provider.as_deref(),
            };
            let outcome = outcome?;
            self.normalize_outcome(&context, &meta, outcome).await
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
