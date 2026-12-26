//! `submit_flag` tool, harness-side hint provider, and blackboard progress tracking backed by
//! `TSecBench` API responses.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use harness_kernel::BoxFuture;
use harness_orch_blackboard::{
    Board, CompletionGuard, CompletionVerdict, ExternalFact, HintProvider,
};
use harness_protocol::sha256::domain_separated_sha256_hex;
use harness_protocol::{
    ConcurrencyClass, EffectClass, ProtocolError, Tool, ToolExecContext, ToolInvocation,
    ToolMutability, ToolOutput, ToolSpec, ToolStatus,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;

use crate::client::{SubmitResult, TSecBenchClient};

/// Name of the tool registered for the duration of one challenge.
pub const SUBMIT_FLAG_TOOL: &str = "submit_flag";
/// Seconds added to the challenge budget when an official hint is retrieved.
pub const HINT_BUDGET_EXTENSION_SECS: u64 = 300;

/// Cached outcome of an official hint API call for one challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CachedHint {
    /// Platform returned a non-empty official hint.
    Available(String),
    /// Platform reported no hint is available for this challenge.
    Unavailable,
}

#[derive(Debug)]
struct ChallengeFlagState {
    expected_flags: i64,
    correct_flags: i64,
    pending_facts: Vec<ExternalFact>,
    pending_extensions: u64,
    extensions_granted: u64,
    pending_extension_secs: u64,
    extension_secs_granted: u64,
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
                pending_extension_secs: 0,
                extension_secs_granted: 0,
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
                state.pending_extension_secs = state
                    .pending_extension_secs
                    .saturating_add(HINT_BUDGET_EXTENSION_SECS);
                state.extension_secs_granted = state
                    .extension_secs_granted
                    .saturating_add(HINT_BUDGET_EXTENSION_SECS);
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

    /// Total fixed extra seconds added to the challenge budget by retrieved hints.
    #[must_use]
    pub fn hint_extension_secs_granted(&self) -> u64 {
        self.state
            .lock()
            .ok()
            .map_or(0, |state| state.extension_secs_granted)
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

    fn drain_budget_extension_secs(&self) -> u64 {
        let Ok(mut state) = self.state.lock() else {
            return 0;
        };
        std::mem::take(&mut state.pending_extension_secs)
    }

    fn accept_hint(&self, hint: Option<String>) {
        self.record_hint(hint);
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

    fn effect_class(&self) -> EffectClass {
        EffectClass::SideEffecting
    }

    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        let session = inv.session_id.to_string();
        let unique_code = self
            .unique_code
            .clone()
            .or_else(|| {
                inv.arguments
                    .get("unique_code")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_default();
        let flag = inv
            .arguments
            .get("flag")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim();
        Some(domain_separated_sha256_hex(
            "harness.submit_flag.v1",
            &[session.as_bytes(), unique_code.as_bytes(), flag.as_bytes()],
        ))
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
                        progress_updates: Vec::new(),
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

/// Harness-owned hint fetcher that calls the `TSecBench` hint API once per dispatcher run.
#[derive(Debug, Clone)]
pub struct PlatformHintProvider {
    client: TSecBenchClient,
}

impl PlatformHintProvider {
    /// Creates a hint provider backed by `client`.
    #[must_use]
    pub fn new(client: TSecBenchClient) -> Self {
        Self { client }
    }
}

impl HintProvider for PlatformHintProvider {
    fn fetch_hint(&self, project_id: &str) -> BoxFuture<'_, Result<Option<String>, ProtocolError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move {
            let unique_code = project_id.strip_prefix("tsecbench:").unwrap_or(&project_id);
            self.client
                .get_hint(unique_code)
                .await
                .map(|result| result.hint)
                .map_err(|err| ProtocolError::Tool {
                    tool: "get_hint".into(),
                    call_id: None,
                    message: format!("TSecBench hint API failed: {err}"),
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        guard.accept_hint(Some("Check the config endpoint.".into()));
        assert!(guard.hint_used());
        assert_eq!(guard.hint_extension_secs_granted(), 300);
        assert_eq!(guard.drain_budget_extension_secs(), 300);
        assert_eq!(guard.drain_budget_extension_secs(), 0);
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
        guard.accept_hint(Some("ignored".into()));
        assert_eq!(guard.drain_external_facts().len(), 0);
        assert_eq!(guard.hint_extension_secs_granted(), 300);
        assert_eq!(guard.drain_budget_extension_secs(), 0);
        assert_eq!(rx.borrow().len(), 1);
        registry.unregister("a-05");
    }

    #[test]
    fn unavailable_hint_does_not_extend_budget() {
        let registry = FlagProgressRegistry::default();
        let guard = registry.register("a-06", 1, 0);
        guard.accept_hint(None);
        assert!(!guard.hint_used());
        assert_eq!(guard.hint_extension_secs_granted(), 0);
        assert_eq!(guard.drain_budget_extension_secs(), 0);
        registry.unregister("a-06");
    }

    #[tokio::test]
    async fn platform_hint_provider_strips_project_prefix_and_returns_hint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let body = r#"{"unique_code":"demo-01","hint":"check the config endpoint"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.expect("write");
        });
        let client = TSecBenchClient::new(format!("http://{addr}"), "token");
        let provider = PlatformHintProvider::new(client);
        let hint = provider
            .fetch_hint("tsecbench:demo-01")
            .await
            .expect("fetch");
        assert_eq!(hint.as_deref(), Some("check the config endpoint"));
        server.await.expect("server");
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
}
