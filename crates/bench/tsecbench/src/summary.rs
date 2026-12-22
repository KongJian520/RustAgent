//! Run summary, per-challenge telemetry, snapshot persistence, and multi-flag budget scaling.

use std::path::{Path, PathBuf};

use harness_orch_blackboard::{FactStatus, IntentStatus, RunReport, StopReason, TaskKind};
use serde::{Deserialize, Serialize};

/// Per-challenge blackboard and budget telemetry captured for benchmark analysis.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeTelemetry {
    /// Initial per-challenge budget in seconds before any verified-flag extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_secs: Option<u64>,
    /// Number of verified-flag budget extension units granted during this run.
    #[serde(default)]
    pub budget_extensions: u64,
    /// Fixed seconds added to the budget for retrieved official hints.
    #[serde(default)]
    pub hint_budget_extension_secs: u64,
    /// Effective per-challenge budget in seconds after flag and hint extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_budget_secs: Option<u64>,
    /// Whether a non-empty official hint was fetched during this run.
    #[serde(default)]
    pub hint_used: bool,
    /// Number of `Reason` tasks dispatched.
    pub reason_tasks: usize,
    /// Number of `Explore` tasks dispatched.
    pub explore_tasks: usize,
    /// Number of worker tasks that failed or returned an unparseable result.
    pub failed_tasks: usize,
    /// Active confirmed facts on the final board.
    pub facts_active: usize,
    /// Retired/retracted facts on the final board.
    pub facts_retired: usize,
    /// Concluded intents on the final board.
    pub intents_concluded: usize,
    /// Abandoned intents on the final board.
    pub intents_abandoned: usize,
}

impl ChallengeTelemetry {
    /// Extracts compact per-challenge counts from a completed dispatcher [`RunReport`].
    #[must_use]
    pub fn from_report(report: &RunReport, budget_secs: Option<u64>) -> Self {
        let reason_tasks = report
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Reason)
            .count();
        let explore_tasks = report
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Explore)
            .count();
        let failed_tasks = report.tasks.iter().filter(|task| !task.ok).count();
        let facts_active = report
            .board
            .facts
            .iter()
            .filter(|fact| fact.status == FactStatus::Active)
            .count();
        let facts_retired = report
            .board
            .facts
            .iter()
            .filter(|fact| fact.status == FactStatus::Retired)
            .count();
        let intents_concluded = report
            .board
            .intents
            .iter()
            .filter(|intent| intent.status == IntentStatus::Concluded)
            .count();
        let intents_abandoned = report
            .board
            .intents
            .iter()
            .filter(|intent| intent.status == IntentStatus::Abandoned)
            .count();
        Self {
            budget_secs,
            budget_extensions: 0,
            hint_budget_extension_secs: 0,
            effective_budget_secs: budget_secs,
            hint_used: false,
            reason_tasks,
            explore_tasks,
            failed_tasks,
            facts_active,
            facts_retired,
            intents_concluded,
            intents_abandoned,
        }
    }

    /// Attaches verified-flag budget extension counts, hint usage, and hint budget bonus.
    #[must_use]
    pub fn with_budget_and_hint(
        mut self,
        budget_extensions: u64,
        hint_used: bool,
        hint_budget_extension_secs: u64,
    ) -> Self {
        self.budget_extensions = budget_extensions;
        self.hint_budget_extension_secs = hint_budget_extension_secs;
        self.effective_budget_secs = self.budget_secs.map(|base| {
            base.saturating_add(base.saturating_mul(budget_extensions))
                .saturating_add(hint_budget_extension_secs)
        });
        self.hint_used = hint_used;
        self
    }
}

/// Result for one challenge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeOutcome {
    /// Challenge identifier.
    pub unique_code: String,
    /// Whether the platform reports all flags as credited.
    pub solved: bool,
    /// Number of credited flags after the attempt.
    pub correct_flag_count: i64,
    /// Total number of flags in the challenge.
    pub flag_count: i64,
    /// Why the dispatcher stopped (if it got to run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// Number of worker tasks dispatched.
    pub tasks_run: usize,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
    /// Error encountered while starting, solving, or closing, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Path of the saved board snapshot, if one was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_path: Option<PathBuf>,
    /// Per-challenge blackboard and budget telemetry, when the dispatcher ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<ChallengeTelemetry>,
}

/// Aggregate result of one driver invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TsecBenchSummary {
    /// Start timestamp in Unix epoch milliseconds.
    pub started_at_ms: i64,
    /// Finished timestamp in Unix epoch milliseconds.
    pub finished_at_ms: i64,
    /// Total wall-clock duration in milliseconds.
    pub total_elapsed_ms: u64,
    /// Per-challenge outcomes in processing order.
    pub outcomes: Vec<ChallengeOutcome>,
    /// Whether a shutdown signal requested an early stop.
    #[serde(default)]
    pub cancelled: bool,
    /// Optional git commit SHA recorded from `HARNESS_GIT_SHA` / `GIT_SHA` for run provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    /// Optional container image digest recorded from `HARNESS_IMAGE_DIGEST` / `IMAGE_DIGEST`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
}

pub(crate) fn read_non_empty_env(keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}

/// Helper saving a summary next to the per-challenge snapshots.
///
/// # Errors
///
/// Returns filesystem or serialization errors.
pub fn save_summary(state_dir: &Path, summary: &TsecBenchSummary) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(state_dir)?;
    let path = state_dir.join("summary.json");
    let bytes = serde_json::to_vec_pretty(summary).map_err(std::io::Error::other)?;
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Legacy upfront budget scaling helper retained for comparison with older runs.
///
/// The driver now starts with the base budget and extends it by the base amount each time
/// a newly verified flag is credited; this helper is no longer used by the driver.
#[must_use]
pub fn scale_challenge_budget(base_secs: Option<u64>, flag_count: i64) -> Option<u64> {
    let base = base_secs?;
    let extra_flags = u64::try_from(flag_count.saturating_sub(1))
        .unwrap_or(0)
        .min(4);
    Some(base.saturating_add(extra_flags.saturating_mul(base / 2)))
}

#[cfg(test)]
mod tests {
    use harness_orch_blackboard::{Board, TaskRecord};

    use super::*;

    #[test]
    fn scales_budget_for_multi_flag_challenges_with_cap() {
        assert_eq!(scale_challenge_budget(None, 5), None);
        assert_eq!(scale_challenge_budget(Some(900), 0), Some(900));
        assert_eq!(scale_challenge_budget(Some(900), 1), Some(900));
        assert_eq!(scale_challenge_budget(Some(900), 2), Some(1350));
        assert_eq!(scale_challenge_budget(Some(900), 3), Some(1800));
        assert_eq!(scale_challenge_budget(Some(900), 5), Some(2700));
        assert_eq!(scale_challenge_budget(Some(900), 9), Some(2700));
    }

    #[test]
    fn telemetry_counts_facts_intents_and_tasks_from_report() {
        let mut board = Board::new("p1", "origin", "goal");
        let f2 = board
            .add_fact(
                "temp hypothesis",
                vec!["cmd".into()],
                vec!["f1".into()],
                "w",
            )
            .expect("f2");
        board
            .retire_fact(&f2.id, "disproven", None)
            .expect("retire f2");
        let i1 = board
            .add_intent(vec!["f1".into()], "try a", "w")
            .expect("i1");
        board
            .claim_intent(&i1.id, "w", 1, 60_000)
            .expect("claim i1");
        board
            .abandon_intent(&i1.id, "w", "dead end")
            .expect("abandon");

        let report = RunReport {
            board,
            stop_reason: StopReason::NoProgress,
            elapsed_ms: 0,
            tasks: vec![
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: true,
                    error: None,
                    raw_output: None,
                    elapsed_ms: 10,
                },
                TaskRecord {
                    kind: TaskKind::Explore,
                    intent_id: Some("i1".into()),
                    ok: false,
                    error: Some("timeout".into()),
                    raw_output: None,
                    elapsed_ms: 20,
                },
            ],
        };
        let telemetry =
            ChallengeTelemetry::from_report(&report, Some(1800)).with_budget_and_hint(2, true, 300);
        assert_eq!(telemetry.budget_secs, Some(1800));
        assert_eq!(telemetry.budget_extensions, 2);
        assert_eq!(telemetry.hint_budget_extension_secs, 300);
        assert_eq!(telemetry.effective_budget_secs, Some(5700));
        assert!(telemetry.hint_used);
        assert_eq!(telemetry.reason_tasks, 1);
        assert_eq!(telemetry.explore_tasks, 1);
        assert_eq!(telemetry.failed_tasks, 1);
        assert_eq!(telemetry.facts_active, 1);
        assert_eq!(telemetry.facts_retired, 1);
        assert_eq!(telemetry.intents_concluded, 0);
        assert_eq!(telemetry.intents_abandoned, 1);
    }
}
