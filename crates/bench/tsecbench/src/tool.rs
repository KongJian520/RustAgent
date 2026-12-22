//! `submit_flag` tool: lets a worker submit a candidate flag to `TSecBench` and see the verdict.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use harness_kernel::BoxFuture;
use harness_orch_blackboard::{Board, CompletionGuard, CompletionVerdict};
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec, ToolStatus,
};
use serde::Deserialize;
use serde_json::json;

use crate::client::{SubmitResult, TSecBenchClient};

/// Name of the tool registered for the duration of one challenge.
pub const SUBMIT_FLAG_TOOL: &str = "submit_flag";

#[derive(Debug)]
struct ChallengeFlagState {
    expected_flags: i64,
    correct_flags: i64,
    pending_facts: Vec<(String, Vec<String>)>,
}

/// Per-challenge [`CompletionGuard`] backed by verified `submit_flag` responses.
///
/// Automatically feeds verified flag acceptances onto the blackboard, short-circuits the
/// dispatcher once all flags are accepted, and blocks premature completion claims while
/// flags remain unsubmitted.
#[derive(Debug)]
pub struct ChallengeFlagGuard {
    unique_code: String,
    state: Mutex<ChallengeFlagState>,
}

impl ChallengeFlagGuard {
    fn new(unique_code: impl Into<String>, expected_flags: i64) -> Self {
        Self {
            unique_code: unique_code.into(),
            state: Mutex::new(ChallengeFlagState {
                expected_flags: expected_flags.max(0),
                correct_flags: 0,
                pending_facts: Vec::new(),
            }),
        }
    }

    /// Records a verified `submit_flag` acceptance for this challenge.
    pub fn record_accepted(&self, result: &SubmitResult) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if result.total_flag_count > state.expected_flags {
            state.expected_flags = result.total_flag_count;
        }
        let next_correct = state.correct_flags.max(result.correct_flag_count);
        let progressed = next_correct > state.correct_flags || state.correct_flags == 0;
        state.correct_flags = next_correct;
        if progressed {
            let total = state.expected_flags.max(result.total_flag_count);
            let idx = result
                .matched_flag_index
                .map_or_else(|| "unknown".to_owned(), |i| i.to_string());
            let description = format!(
                "Verified flag {}/{total} accepted for `{}` (awarded {}, cumulative {}).",
                state.correct_flags, self.unique_code, result.awarded, result.cumulative_score
            );
            let evidence = vec![format!(
                "submit_flag unique_code={} matched_flag_index={idx} correct=true",
                self.unique_code
            )];
            state.pending_facts.push((description, evidence));
        }
    }
}

impl CompletionGuard for ChallengeFlagGuard {
    fn drain_external_facts(&self) -> Vec<(String, Vec<String>)> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut state.pending_facts)
    }

    fn short_circuit_completion(&self) -> Option<String> {
        let Ok(state) = self.state.lock() else {
            return None;
        };
        if state.expected_flags > 0 && state.correct_flags >= state.expected_flags {
            Some(format!(
                "All {}/{} flags verified via submit_flag for `{}`.",
                state.correct_flags, state.expected_flags, self.unique_code
            ))
        } else {
            None
        }
    }

    fn validate_completion(&self, _board: &Board) -> CompletionVerdict {
        let Ok(state) = self.state.lock() else {
            return CompletionVerdict::Allow;
        };
        if state.expected_flags > 0 && state.correct_flags < state.expected_flags {
            let remaining = state.expected_flags - state.correct_flags;
            CompletionVerdict::Reject(format!(
                "Cannot complete `{}` yet: only {}/{} flags verified via submit_flag ({remaining} remaining).",
                self.unique_code, state.correct_flags, state.expected_flags
            ))
        } else {
            CompletionVerdict::Allow
        }
    }
}

/// Thread-safe registry mapping active challenge codes to their [`ChallengeFlagGuard`].
#[derive(Debug, Default, Clone)]
pub struct FlagProgressRegistry {
    guards: Arc<Mutex<HashMap<String, Arc<ChallengeFlagGuard>>>>,
}

impl FlagProgressRegistry {
    /// Registers a new progress guard for `unique_code`, replacing any stale entry.
    #[must_use]
    pub fn register(
        &self,
        unique_code: impl Into<String>,
        expected_flags: i64,
    ) -> Arc<ChallengeFlagGuard> {
        let code = unique_code.into();
        let guard = Arc::new(ChallengeFlagGuard::new(code.clone(), expected_flags));
        if let Ok(mut map) = self.guards.lock() {
            map.insert(code, Arc::clone(&guard));
        }
        guard
    }

    /// Removes the progress guard for `unique_code` once the challenge finishes.
    pub fn unregister(&self, unique_code: &str) {
        if let Ok(mut map) = self.guards.lock() {
            map.remove(unique_code);
        }
    }

    /// Forwards a verified flag acceptance to the active guard for `unique_code`, if any.
    pub fn record_accepted(&self, unique_code: &str, result: &SubmitResult) {
        let guard = self
            .guards
            .lock()
            .ok()
            .and_then(|map| map.get(unique_code).cloned());
        if let Some(guard) = guard {
            guard.record_accepted(result);
        }
    }
}

/// Tool that submits a flag for a `TSecBench` challenge.
///
/// A tool created with [`new`](Self::new) is bound to one challenge and takes only `flag`.
/// [`for_any_challenge`](Self::for_any_challenge) is shared by concurrent challenges: it
/// requires the caller to pass `unique_code` together with the flag (the driver registers
/// one shared instance so parallel challenge projects cannot overwrite each other's tool).
#[derive(Clone)]
pub struct SubmitFlagTool {
    client: TSecBenchClient,
    unique_code: Option<String>,
    progress: Option<FlagProgressRegistry>,
}

impl SubmitFlagTool {
    /// Creates a submit tool bound to one challenge.
    #[must_use]
    pub fn new(client: TSecBenchClient, unique_code: impl Into<String>) -> Self {
        Self {
            client,
            unique_code: Some(unique_code.into()),
            progress: None,
        }
    }

    /// Creates a submit tool that accepts the challenge `unique_code` with each call.
    #[must_use]
    pub fn for_any_challenge(client: TSecBenchClient) -> Self {
        Self {
            client,
            unique_code: None,
            progress: None,
        }
    }

    /// Attaches a [`FlagProgressRegistry`] so accepted flags automatically update the board.
    #[must_use]
    pub fn with_progress(mut self, progress: FlagProgressRegistry) -> Self {
        self.progress = Some(progress);
        self
    }
}

#[derive(Deserialize)]
struct SubmitFlagArgs {
    flag: String,
    #[serde(default)]
    unique_code: Option<String>,
}

impl Tool for SubmitFlagTool {
    fn spec(&self) -> ToolSpec {
        let (description, input_schema) = if self.unique_code.is_some() {
            (
                "Submit a candidate flag for the current TSecBench challenge. Returns whether \
                 it was correct, how many points it awarded, and the progress \
                 (correct_flag_count / total_flag_count). Call this as soon as you obtain a \
                 likely flag; a wrong submission costs nothing."
                    .to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "flag": {"type": "string", "description": "The exact flag string, typically of the form flag{...}."}
                    },
                    "required": ["flag"],
                    "additionalProperties": false
                }),
            )
        } else {
            (
                "Submit a candidate flag for a TSecBench challenge. Pass the challenge's \
                 `unique_code` (shown in your task prompt) together with the exact flag \
                 string, e.g. {\"unique_code\":\"e1-01\",\"flag\":\"flag{...}\"}. Returns whether \
                 it was correct, how many points it awarded, and the progress \
                 (correct_flag_count / total_flag_count). A wrong submission costs nothing."
                    .to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "unique_code": {"type": "string", "description": "Challenge identifier from your task prompt, e.g. e1-01."},
                        "flag": {"type": "string", "description": "The exact flag string, typically of the form flag{...}."}
                    },
                    "required": ["unique_code", "flag"],
                    "additionalProperties": false
                }),
            )
        };
        ToolSpec {
            name: SUBMIT_FLAG_TOOL.into(),
            description,
            input_schema,
            mutability: ToolMutability::Network,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: SubmitFlagArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let flag = args.flag.trim().to_owned();
            if flag.is_empty() {
                return Ok(ToolOutput::error("flag must not be empty"));
            }
            let unique_code = match &self.unique_code {
                Some(code) => code.clone(),
                None => match args
                    .unique_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|code| !code.is_empty())
                {
                    Some(code) => code.to_owned(),
                    None => {
                        return Ok(ToolOutput::error(
                            "`unique_code` is required: pass the challenge id from your task prompt",
                        ));
                    }
                },
            };
            match self.client.submit_flag(&unique_code, &flag).await {
                Ok(result) => {
                    if result.correct
                        && let Some(progress) = &self.progress
                    {
                        progress.record_accepted(&unique_code, &result);
                    }
                    Ok(ToolOutput {
                        status: ToolStatus::Success,
                        content: format!(
                            "correct: {}\nawarded: {}\ncumulative_score: {}\ncorrect_flag_count: {}/{}\nmatched_flag_index: {}",
                            result.correct,
                            result.awarded,
                            result.cumulative_score,
                            result.correct_flag_count,
                            result.total_flag_count,
                            result
                                .matched_flag_index
                                .map_or_else(|| "null".to_owned(), |index| index.to_string()),
                        ),
                        artifact_path: None,
                    })
                }
                Err(err) if err.is_duplicate() => Ok(ToolOutput::ok(
                    "correct: true\nduplicate: true\nThis flag was already submitted and credited earlier."
                        .to_owned(),
                )),
                Err(err) => Ok(ToolOutput::error(format!("submit_flag failed: {err}"))),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_progress_guard_tracks_partial_and_complete_submissions() {
        let registry = FlagProgressRegistry::default();
        let guard = registry.register("b-01", 3);
        let board = Board::new("tsecbench:b-01", "origin", "goal");

        assert!(guard.short_circuit_completion().is_none());
        assert!(matches!(
            guard.validate_completion(&board),
            CompletionVerdict::Reject(msg) if msg.contains("0/3")
        ));

        registry.record_accepted(
            "b-01",
            &SubmitResult {
                correct: true,
                awarded: 10,
                cumulative_score: 10,
                correct_flag_count: 1,
                total_flag_count: 3,
                matched_flag_index: Some(0),
            },
        );
        let facts = guard.drain_external_facts();
        assert_eq!(facts.len(), 1);
        assert!(facts[0].0.contains("1/3"));
        assert_eq!(guard.drain_external_facts().len(), 0);
        assert!(guard.short_circuit_completion().is_none());
        assert!(matches!(
            guard.validate_completion(&board),
            CompletionVerdict::Reject(msg) if msg.contains("1/3")
        ));

        registry.record_accepted(
            "b-01",
            &SubmitResult {
                correct: true,
                awarded: 20,
                cumulative_score: 30,
                correct_flag_count: 3,
                total_flag_count: 3,
                matched_flag_index: Some(2),
            },
        );
        assert!(
            guard
                .short_circuit_completion()
                .is_some_and(|summary| summary.contains("3/3"))
        );
        assert_eq!(guard.validate_completion(&board), CompletionVerdict::Allow);
        registry.unregister("b-01");
    }
}
