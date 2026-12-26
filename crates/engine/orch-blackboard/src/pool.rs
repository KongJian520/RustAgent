//! Adaptive concurrent exploration pool for the blackboard dispatcher.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt};
use harness_protocol::{now_unix_ms, ProtocolError};
use tokio::sync::watch;

use crate::dispatcher::{call_executor, conclude_timeout, dispatch_timeout};
use crate::prompts;
use crate::status::{announce_dispatch, DispatchChoice};
use crate::{Board, DispatcherConfig, OrchestrationError, TaskExecutor, TaskKind, TaskRequest};

pub(crate) type ExploreCompletion = (String, Result<String, ProtocolError>, u64);
type ExploreFuture<'a> = Pin<Box<dyn Future<Output = ExploreCompletion> + Send + 'a>>;

fn claim_next_explore(
    board: &mut Board,
    config: &DispatcherConfig,
) -> Result<Option<(String, String)>, OrchestrationError> {
    let Some(intent_id) = board
        .next_claimable_intent(config.max_in_progress_per_lane)
        .map(|intent| intent.id.clone())
    else {
        return Ok(None);
    };
    let claimed = board
        .claim_intent_with_limit(
            &intent_id,
            &config.worker_name,
            now_unix_ms(),
            config.intent_lease_ms,
            config.max_in_progress_per_lane,
        )
        .map_err(OrchestrationError::Board)?;
    let mut prompt =
        prompts::explore_prompt(board, &claimed.id, &claimed.from, &claimed.description);
    prompts::append_prompt_hints(&mut prompt, config.prompt_advisor.as_deref(), board);
    Ok(Some((intent_id, prompt)))
}

fn dispatch_explore<'a, E: TaskExecutor + ?Sized>(
    executor: &'a E,
    config: &'a DispatcherConfig,
    project_id: &str,
    intent_id: String,
    prompt: String,
    timeout: Option<Duration>,
    live_clues: Option<watch::Receiver<Vec<String>>>,
) -> ExploreFuture<'a> {
    let project_id = project_id.to_owned();
    let provider = config.explore_provider.clone();
    Box::pin(async move {
        let (result, elapsed_ms) = call_executor(
            executor,
            TaskRequest {
                project_id,
                kind: TaskKind::Explore,
                prompt,
                timeout,
                conclude_timeout: conclude_timeout(config, TaskKind::Explore),
                provider,
                live_clues,
            },
        )
        .await;
        (intent_id, result, elapsed_ms)
    })
}

pub(crate) fn adjust_explore_concurrency(
    current: usize,
    config: &DispatcherConfig,
    futile_rounds: &mut u32,
    produced_fact: bool,
    remaining_budget: Option<Duration>,
) -> usize {
    let ceiling = config.max_parallel_explores.max(1);
    let mut next = current.clamp(1, ceiling);
    if produced_fact {
        *futile_rounds = 0;
    } else {
        *futile_rounds = futile_rounds.saturating_add(1);
    }
    let low_budget = config.time_budget_secs.is_some_and(|budget| {
        remaining_budget.is_some_and(|remaining| remaining <= Duration::from_secs(budget / 5))
    });
    if low_budget && next > 1 {
        return 1;
    }
    let half_budget = config.time_budget_secs.is_some_and(|budget| {
        remaining_budget.is_some_and(|remaining| remaining <= Duration::from_secs(budget / 2))
    });
    let futile_ready = config.escalate_after_futile_rounds > 0
        && *futile_rounds >= config.escalate_after_futile_rounds;
    if next < ceiling && (futile_ready || half_budget) {
        next += 1;
        *futile_rounds = 0;
    }
    next
}

pub(crate) struct ExplorePool<'a, E: TaskExecutor + ?Sized> {
    executor: &'a E,
    config: &'a DispatcherConfig,
    concurrency: usize,
    in_flight: FuturesUnordered<ExploreFuture<'a>>,
}

impl<'a, E: TaskExecutor + ?Sized> ExplorePool<'a, E> {
    pub(crate) fn new(executor: &'a E, config: &'a DispatcherConfig) -> Self {
        let ceiling = config.max_parallel_explores.max(1);
        let concurrency = config.initial_parallel_explores.clamp(1, ceiling);
        Self {
            executor,
            config,
            concurrency,
            in_flight: FuturesUnordered::new(),
        }
    }

    pub(crate) fn adapt(
        &mut self,
        produced_fact: bool,
        futile_rounds: &mut u32,
        remaining_budget: Option<Duration>,
    ) {
        let previous = self.concurrency;
        let next = adjust_explore_concurrency(
            previous,
            self.config,
            futile_rounds,
            produced_fact,
            remaining_budget,
        );
        if next != previous {
            tracing::info!(
                from = previous,
                to = next,
                futile_rounds = *futile_rounds,
                produced_fact,
                "adjusted explore concurrency"
            );
            self.concurrency = next;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.in_flight.is_empty()
    }

    /// Claims open intents and launches explore workers up to the configured cap without
    /// waiting for already in-flight workers.
    pub(crate) fn fill(
        &mut self,
        board: &mut Board,
        iterations: &mut usize,
        tasks_done: usize,
        run_started: Instant,
        budget_deadline: Option<Instant>,
        live_clues: Option<&watch::Receiver<Vec<String>>>,
    ) -> Result<(), OrchestrationError> {
        while self.in_flight.len() < self.concurrency && *iterations < self.config.max_iterations {
            let Some((intent_id, prompt)) = claim_next_explore(board, self.config)? else {
                break;
            };
            *iterations += 1;
            announce_dispatch(
                self.config,
                board,
                &DispatchChoice::Explore(intent_id.clone()),
                tasks_done,
                run_started,
            );
            let timeout = dispatch_timeout(self.config, budget_deadline, TaskKind::Explore);
            let future = dispatch_explore(
                self.executor,
                self.config,
                &board.project_id,
                intent_id,
                prompt,
                timeout,
                live_clues.cloned(),
            );
            self.in_flight.push(future);
        }
        Ok(())
    }

    pub(crate) async fn next(&mut self) -> Option<ExploreCompletion> {
        self.in_flight.next().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_explore_concurrency_escalates_on_futile_rounds_and_respects_budgets() {
        let mut cfg = DispatcherConfig {
            max_parallel_explores: 4,
            initial_parallel_explores: 1,
            escalate_after_futile_rounds: 2,
            ..DispatcherConfig::default()
        };
        let mut futile = 0;
        assert_eq!(
            adjust_explore_concurrency(1, &cfg, &mut futile, false, None),
            1
        );
        assert_eq!(futile, 1);
        assert_eq!(
            adjust_explore_concurrency(1, &cfg, &mut futile, false, None),
            2,
            "two consecutive non-fact completions should escalate by one"
        );
        assert_eq!(futile, 0);
        futile = 3;
        assert_eq!(
            adjust_explore_concurrency(2, &cfg, &mut futile, true, None),
            2,
            "a produced fact must not escalate and resets the futile counter"
        );
        assert_eq!(futile, 0);

        cfg.time_budget_secs = Some(100);
        let mut futile = 0;
        assert_eq!(
            adjust_explore_concurrency(1, &cfg, &mut futile, true, Some(Duration::from_secs(50))),
            2,
            "half of the time budget should raise concurrency"
        );
        assert_eq!(
            adjust_explore_concurrency(4, &cfg, &mut futile, false, Some(Duration::from_secs(20))),
            1,
            "the last 20% of the time budget falls back to a single worker"
        );

        cfg.time_budget_secs = None;
        cfg.escalate_after_futile_rounds = 0;
        let mut futile = 99;
        assert_eq!(
            adjust_explore_concurrency(1, &cfg, &mut futile, false, None),
            1,
            "threshold zero disables futile-round escalation"
        );
    }
}
