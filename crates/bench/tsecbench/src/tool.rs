//! `submit_flag` and `get_hint` tools backed by `TSecBench` API responses and blackboard progress.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use harness_kernel::BoxFuture;
use harness_orch_blackboard::{Board, CompletionGuard, CompletionVerdict, ExternalFact};
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec, ToolStatus,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;

use crate::client::{SubmitResult, TSecBenchClient};

/// Name of the tool registered for the duration of one challenge.
pub const SUBMIT_FLAG_TOOL: &str = "submit_flag";
/// Name of the tool for requesting the platform hint for a challenge.
pub const GET_HINT_TOOL: &str = "get_hint";

/// Cached outcome of a `get_hint` API call for one challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CachedHint {
    /// Platform returned a non-empty official hint.
    Available(String),
    /// Platform reported no hint is available for this challenge.
    Unavailable,
}

impl CachedHint {
    fn as_deref(&self) -> Option<&str> {
        match self {
            Self::Available(text) => Some(text.as_str()),
            Self::Unavailable => None,
        }
    }
}

#[derive(Debug)]
struct ChallengeFlagState {
    expected_flags: i64,
    correct_flags: i64,
    pending_facts: Vec<ExternalFact>,
    pending_extensions: u64,
    extensions_granted: u64,
    cached_hint: Option<CachedHint>,
    hint_used: bool,
    clues: Vec<String>,
}

/// Per-challenge [`CompletionGuard`] backed by verified `submit_flag` and `get_hint` responses.
///
/// Automatically feeds verified flag acceptances and retrieved official hints onto the
/// blackboard, broadcasts live clues to in-flight workers, short-circuits the dispatcher
/// once all flags are accepted, and blocks premature completion claims while flags remain
/// unsubmitted.
#[derive(Debug)]
pub struct ChallengeFlagGuard {
    unique_code: String,
    state: Mutex<ChallengeFlagState>,
    clue_tx: watch::Sender<Vec<String>>,
}

impl ChallengeFlagGuard {
    fn new(
        unique_code: impl Into<String>,
        expected_flags: i64,
        initial_correct_flags: i64,
    ) -> Self {
        let expected_flags = expected_flags.max(0);
        let correct_flags = initial_correct_flags.clamp(0, expected_flags);
        let (clue_tx, _) = watch::channel(Vec::new());
        Self {
            unique_code: unique_code.into(),
            state: Mutex::new(ChallengeFlagState {
                expected_flags,
                correct_flags,
                pending_facts: Vec::new(),
                pending_extensions: 0,
                extensions_granted: 0,
                cached_hint: None,
                hint_used: false,
                clues: Vec::new(),
            }),
            clue_tx,
        }
    }

    fn publish_clue(
        state: &mut ChallengeFlagState,
        clue_tx: &watch::Sender<Vec<String>>,
        clue: String,
    ) {
        state.clues.push(clue);
        let _ = clue_tx.send(state.clues.clone());
    }

    /// Records a verified `submit_flag` acceptance for this challenge.
    pub fn record_accepted(&self, result: &SubmitResult) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if result.total_flag_count > state.expected_flags {
            state.expected_flags = result.total_flag_count;
        }
        let previous_correct = state.correct_flags;
        let next_correct = state.correct_flags.max(result.correct_flag_count);
        let progressed = next_correct > state.correct_flags || state.correct_flags == 0;
        state.correct_flags = next_correct;
        let newly_credited = next_correct.saturating_sub(previous_correct);
        if newly_credited > 0 {
            let units = u64::try_from(newly_credited).unwrap_or(u64::MAX);
            state.pending_extensions = state.pending_extensions.saturating_add(units);
            state.extensions_granted = state.extensions_granted.saturating_add(units);
        }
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
            state.pending_facts.push(ExternalFact::new(
                description.clone(),
                evidence,
                vec!["flag".into()],
            ));
            Self::publish_clue(&mut state, &self.clue_tx, description);
        }
    }

    /// Returns the cached hint response if `get_hint` was already called for this challenge.
    #[must_use]
    pub fn cached_hint(&self) -> Option<CachedHint> {
        self.state.lock().ok().and_then(|s| s.cached_hint.clone())
    }

    /// Records the result of a `get_hint` API call, writing non-empty hints to the board
    /// as a pinned `hint`-tagged fact and broadcasting them to in-flight workers.
    pub fn record_hint(&self, hint: Option<String>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.cached_hint.is_some() {
            return;
        }
        let cached = match hint
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
        {
            Some(text) => {
                state.hint_used = true;
                let description = format!("Official hint for `{}`: {text}", self.unique_code);
                let evidence = vec![format!("get_hint unique_code={}", self.unique_code)];
                state.pending_facts.push(ExternalFact::new(
                    description.clone(),
                    evidence,
                    vec!["hint".into()],
                ));
                Self::publish_clue(&mut state, &self.clue_tx, description);
                CachedHint::Available(text)
            }
            None => CachedHint::Unavailable,
        };
        state.cached_hint = Some(cached);
    }

    /// Total number of verified-flag budget extension units granted during this challenge.
    #[must_use]
    pub fn extensions_granted(&self) -> u64 {
        self.state
            .lock()
            .ok()
            .map_or(0, |state| state.extensions_granted)
    }

    /// Whether a non-empty official hint was fetched during this challenge.
    #[must_use]
    pub fn hint_used(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.hint_used)
    }
}

impl CompletionGuard for ChallengeFlagGuard {
    fn drain_external_facts(&self) -> Vec<ExternalFact> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut state.pending_facts)
    }

    fn live_clue_receiver(&self) -> Option<watch::Receiver<Vec<String>>> {
        Some(self.clue_tx.subscribe())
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

    fn drain_budget_extensions(&self) -> u64 {
        let Ok(mut state) = self.state.lock() else {
            return 0;
        };
        std::mem::take(&mut state.pending_extensions)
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
        initial_correct_flags: i64,
    ) -> Arc<ChallengeFlagGuard> {
        let code = unique_code.into();
        let guard = Arc::new(ChallengeFlagGuard::new(
            code.clone(),
            expected_flags,
            initial_correct_flags,
        ));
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

    /// Returns the cached hint response for `unique_code`, if already fetched.
    #[must_use]
    pub fn cached_hint(&self, unique_code: &str) -> Option<CachedHint> {
        let guard = self
            .guards
            .lock()
            .ok()
            .and_then(|map| map.get(unique_code).cloned())?;
        guard.cached_hint()
    }

    /// Records the result of a `get_hint` call on the active guard for `unique_code`, if any.
    pub fn record_hint(&self, unique_code: &str, hint: Option<String>) {
        let guard = self
            .guards
            .lock()
            .ok()
            .and_then(|map| map.get(unique_code).cloned());
        if let Some(guard) = guard {
            guard.record_hint(hint);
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

/// Tool that requests the official hint for a `TSecBench` challenge.
///
/// The platform deducts a fraction of the challenge score when a hint is viewed; when
/// attached to a [`FlagProgressRegistry`], fetched hints are cached per challenge, written
/// directly to the blackboard as `hint`-tagged facts, and broadcast to in-flight workers.
#[derive(Clone)]
pub struct GetHintTool {
    client: TSecBenchClient,
    unique_code: Option<String>,
    progress: Option<FlagProgressRegistry>,
}

impl GetHintTool {
    /// Creates a hint tool bound to one challenge.
    #[must_use]
    pub fn new(client: TSecBenchClient, unique_code: impl Into<String>) -> Self {
        Self {
            client,
            unique_code: Some(unique_code.into()),
            progress: None,
        }
    }

    /// Creates a hint tool that accepts the challenge `unique_code` with each call.
    #[must_use]
    pub fn for_any_challenge(client: TSecBenchClient) -> Self {
        Self {
            client,
            unique_code: None,
            progress: None,
        }
    }

    /// Attaches a [`FlagProgressRegistry`] so fetched hints are cached, written to the
    /// board as `hint`-tagged facts, and broadcast to running workers.
    #[must_use]
    pub fn with_progress(mut self, progress: FlagProgressRegistry) -> Self {
        self.progress = Some(progress);
        self
    }
}

fn format_hint_output(unique_code: &str, hint: Option<&str>, from_cache: bool) -> ToolOutput {
    match hint.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) if from_cache => {
            ToolOutput::ok(format!("hint for `{unique_code}` (cached):\n{text}"))
        }
        Some(text) => ToolOutput::ok(format!(
            "hint for `{unique_code}`:\n{text}\n(viewing this hint reduced the challenge score; recorded on blackboard)"
        )),
        None => ToolOutput::ok(format!(
            "no hint is available for challenge `{unique_code}`"
        )),
    }
}

#[derive(Deserialize)]
struct GetHintArgs {
    #[serde(default)]
    unique_code: Option<String>,
}

impl Tool for GetHintTool {
    fn spec(&self) -> ToolSpec {
        let (description, input_schema) = if self.unique_code.is_some() {
            (
                "Request the official hint for the current TSecBench challenge. Viewing a hint \
                 reduces this challenge's score according to the platform's hint cost ratio; \
                 use it only when stuck. Returns the hint text."
                    .to_owned(),
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            )
        } else {
            (
                "Request the official hint for a TSecBench challenge. Pass the challenge's \
                 `unique_code` (shown in your task prompt). Viewing a hint reduces this \
                 challenge's score according to the platform's hint cost ratio; use it only \
                 when stuck. Completed challenges cannot request hints."
                    .to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "unique_code": {"type": "string", "description": "Challenge identifier from your task prompt, e.g. e1-01."}
                    },
                    "required": ["unique_code"],
                    "additionalProperties": false
                }),
            )
        };
        ToolSpec {
            name: GET_HINT_TOOL.into(),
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
            let args: GetHintArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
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
            if let Some(progress) = &self.progress
                && let Some(cached) = progress.cached_hint(&unique_code)
            {
                return Ok(format_hint_output(&unique_code, cached.as_deref(), true));
            }
            match self.client.get_hint(&unique_code).await {
                Ok(result) => {
                    if let Some(progress) = &self.progress {
                        progress.record_hint(&unique_code, result.hint.clone());
                    }
                    Ok(format_hint_output(
                        &unique_code,
                        result.hint.as_deref(),
                        false,
                    ))
                }
                Err(err) => Ok(ToolOutput::error(format!("get_hint failed: {err}"))),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harness_protocol::{AgentId, SessionId, ToolCallId, WorkspaceAccess};
    use harness_tools_local::LocalWorkspace;

    #[test]
    fn flag_progress_guard_tracks_partial_and_complete_submissions() {
        let registry = FlagProgressRegistry::default();
        let guard = registry.register("b-01", 3, 0);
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
        assert!(facts[0].description.contains("1/3"));
        assert_eq!(facts[0].tags, vec!["flag".to_owned()]);
        assert_eq!(guard.drain_budget_extensions(), 1);
        assert_eq!(guard.drain_budget_extensions(), 0);
        assert_eq!(guard.extensions_granted(), 1);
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
        assert_eq!(guard.drain_budget_extensions(), 2);
        assert_eq!(guard.extensions_granted(), 3);
        assert_eq!(guard.validate_completion(&board), CompletionVerdict::Allow);
        registry.unregister("b-01");
    }

    #[test]
    fn flag_progress_guard_records_caches_and_broadcasts_hints() {
        let registry = FlagProgressRegistry::default();
        let guard = registry.register("a-05", 1, 0);
        let rx = guard.live_clue_receiver().expect("watch receiver");
        assert_eq!(rx.borrow().len(), 0);
        assert!(!guard.hint_used());

        registry.record_hint("a-05", Some("Check the config endpoint.".into()));
        assert!(guard.hint_used());
        assert_eq!(
            registry.cached_hint("a-05"),
            Some(CachedHint::Available(
                "Check the config endpoint.".to_owned()
            ))
        );
        let facts = guard.drain_external_facts();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].tags, vec!["hint".to_owned()]);
        assert!(facts[0].description.contains("Check the config endpoint."));
        assert_eq!(rx.borrow().len(), 1);

        // Recording a second hint is ignored because the first is cached.
        registry.record_hint("a-05", Some("ignored".into()));
        assert_eq!(guard.drain_external_facts().len(), 0);
        assert_eq!(rx.borrow().len(), 1);
        registry.unregister("a-05");
    }

    #[test]
    fn flag_progress_guard_only_extends_for_newly_credited_flags() {
        let registry = FlagProgressRegistry::default();
        let guard = registry.register("b-02", 6, 1);
        assert_eq!(guard.drain_budget_extensions(), 0);

        registry.record_accepted(
            "b-02",
            &SubmitResult {
                correct: true,
                awarded: 10,
                cumulative_score: 10,
                correct_flag_count: 2,
                total_flag_count: 6,
                matched_flag_index: Some(1),
            },
        );
        assert_eq!(guard.drain_budget_extensions(), 1);

        registry.record_accepted(
            "b-02",
            &SubmitResult {
                correct: true,
                awarded: 10,
                cumulative_score: 20,
                correct_flag_count: 2,
                total_flag_count: 6,
                matched_flag_index: Some(1),
            },
        );
        assert_eq!(guard.drain_budget_extensions(), 0);
        registry.unregister("b-02");
    }

    #[test]
    fn hint_tool_spec_requires_unique_code_only_for_shared_mode() {
        let client = TSecBenchClient::new("http://127.0.0.1:1", "token");
        let shared = GetHintTool::for_any_challenge(client.clone());
        assert_eq!(shared.spec().name, GET_HINT_TOOL);
        assert_eq!(
            shared.spec().input_schema["required"],
            json!(["unique_code"])
        );
        let bound = GetHintTool::new(client, "demo-01");
        assert!(bound.spec().input_schema.get("required").is_none());
    }

    #[tokio::test]
    async fn hint_tool_rejects_missing_unique_code_without_network() {
        let client = TSecBenchClient::new("http://127.0.0.1:1", "token");
        let tool = GetHintTool::for_any_challenge(client);
        let workspace = std::env::temp_dir().join(format!(
            "harness-hint-tool-{}",
            harness_protocol::SessionId::new()
        ));
        let view = Arc::new(
            LocalWorkspace::new(&workspace, WorkspaceAccess::ReadWrite).expect("workspace"),
        );
        let ctx = ToolExecContext {
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            workspace: view,
            cancel: tokio_util::sync::CancellationToken::new(),
            output_sink: None,
        };
        let call = ToolInvocation {
            call_id: ToolCallId::new("call-hint"),
            tool: GET_HINT_TOOL.into(),
            arguments: json!({}),
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            mutability: ToolMutability::Network,
        };
        let output = tool.execute(call, ctx).await.expect("execute");
        assert_eq!(output.status, ToolStatus::Error);
        assert!(output.content.contains("unique_code"), "{}", output.content);
        let _ = std::fs::remove_dir_all(&workspace);
    }
}
