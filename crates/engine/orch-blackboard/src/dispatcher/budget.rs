//! Time-budget tracking and per-task timeout calculations for the blackboard dispatcher.

use std::time::{Duration, Instant};

use crate::{DispatcherConfig, TaskKind};

pub(super) fn task_timeout_secs(config: &DispatcherConfig, kind: TaskKind) -> Option<u64> {
    let raw = match kind {
        TaskKind::Bootstrap => config.bootstrap_timeout_secs,
        TaskKind::Reason => config.reason_timeout_secs,
        TaskKind::Explore => config.explore_timeout_secs,
    };
    raw.filter(|secs| *secs > 0)
}

pub(crate) fn dispatch_timeout(
    config: &DispatcherConfig,
    budget_deadline: Option<Instant>,
    kind: TaskKind,
) -> Option<Duration> {
    let remaining =
        budget_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
    match (remaining, task_timeout_secs(config, kind)) {
        (Some(rem), Some(task)) => Some(rem.min(Duration::from_secs(task))),
        (Some(rem), None) => Some(rem),
        (None, Some(task)) => Some(Duration::from_secs(task)),
        (None, None) => None,
    }
}

pub(crate) fn conclude_timeout(config: &DispatcherConfig, kind: TaskKind) -> Option<Duration> {
    let raw = match kind {
        TaskKind::Bootstrap => config.bootstrap_conclude_timeout_secs,
        TaskKind::Reason => None,
        TaskKind::Explore => config.explore_conclude_timeout_secs,
    };
    raw.filter(|secs| *secs > 0).map(Duration::from_secs)
}

pub(super) struct BudgetTracker {
    run_started: Instant,
    deadline: Option<Instant>,
}

impl BudgetTracker {
    pub(super) fn new(config: &DispatcherConfig) -> Self {
        let run_started = Instant::now();
        let deadline = config
            .time_budget_secs
            .and_then(|budget| run_started.checked_add(Duration::from_secs(budget)));
        Self {
            run_started,
            deadline,
        }
    }

    pub(super) fn run_started(&self) -> Instant {
        self.run_started
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }

    pub(super) fn is_exhausted(&self) -> bool {
        self.deadline.is_some_and(|dl| Instant::now() >= dl)
    }

    pub(super) fn within_budget(&self) -> bool {
        self.deadline.is_none_or(|dl| Instant::now() < dl)
    }

    pub(super) fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.run_started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(super) fn apply_extensions(&mut self, config: &DispatcherConfig) {
        let Some(guard) = &config.completion_guard else {
            return;
        };
        let units = guard.drain_budget_extensions();
        if let Some(extension_secs) = config.time_budget_extension_secs {
            self.extend_secs(extension_secs.saturating_mul(units));
        }
        self.extend_secs(guard.drain_budget_extension_secs());
    }

    fn extend_secs(&mut self, secs: u64) {
        if secs == 0 {
            return;
        }
        let Some(current) = self.deadline.as_mut() else {
            return;
        };
        if let Some(extended) = current.checked_add(Duration::from_secs(secs)) {
            *current = extended;
        }
    }

    #[cfg(test)]
    pub(super) fn with_deadline(deadline: Option<Instant>) -> Self {
        Self {
            run_started: Instant::now(),
            deadline,
        }
    }

    #[cfg(test)]
    pub(super) fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }
}
