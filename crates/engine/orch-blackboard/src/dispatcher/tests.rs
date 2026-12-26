use std::sync::Arc;
use std::time::{Duration, Instant};

use harness_protocol::ProtocolError;

use super::budget::{conclude_timeout, task_timeout_secs, BudgetTracker};
use super::tasks::is_transient_provider_error;
use super::{Dispatcher, LoopState};
use crate::{Board, DispatcherConfig, IntentPlanSpec, TaskExecutor, TaskKind, TaskRequest};

#[test]
fn task_timeout_defaults_are_per_kind_and_reason_has_no_conclude() {
    let cfg = DispatcherConfig::default();
    assert_eq!(task_timeout_secs(&cfg, TaskKind::Bootstrap), Some(180));
    assert_eq!(task_timeout_secs(&cfg, TaskKind::Reason), Some(120));
    assert_eq!(task_timeout_secs(&cfg, TaskKind::Explore), Some(420));
    assert_eq!(
        conclude_timeout(&cfg, TaskKind::Bootstrap),
        Some(Duration::from_secs(30))
    );
    assert_eq!(conclude_timeout(&cfg, TaskKind::Reason), None);
    assert_eq!(
        conclude_timeout(&cfg, TaskKind::Explore),
        Some(Duration::from_secs(120))
    );
}

#[test]
fn detects_transient_provider_errors() {
    let err = ProtocolError::Tool {
        tool: "model".into(),
        call_id: None,
        message: "HTTP 503 Service Unavailable: no_healthy_account".into(),
    };
    assert!(is_transient_provider_error(&err));

    let err_429 = ProtocolError::Tool {
        tool: "model".into(),
        call_id: None,
        message: "HTTP 429 rate limit exceeded".into(),
    };
    assert!(is_transient_provider_error(&err_429));

    let permanent = ProtocolError::Tool {
        tool: "model".into(),
        call_id: None,
        message: "invalid schema in tool call".into(),
    };
    assert!(!is_transient_provider_error(&permanent));
}

#[derive(Debug)]
struct ExtensionGuard(std::sync::atomic::AtomicU64);

impl crate::CompletionGuard for ExtensionGuard {
    fn drain_budget_extensions(&self) -> u64 {
        self.0.swap(0, std::sync::atomic::Ordering::SeqCst)
    }
}

#[test]
fn verified_progress_extends_the_deadline_by_the_configured_amount() {
    let guard = Arc::new(ExtensionGuard(std::sync::atomic::AtomicU64::new(2)));
    let cfg = DispatcherConfig {
        time_budget_secs: Some(900),
        time_budget_extension_secs: Some(900),
        completion_guard: Some(Arc::clone(&guard) as Arc<dyn crate::CompletionGuard>),
        ..DispatcherConfig::default()
    };
    let before = Instant::now() + Duration::from_secs(100);
    let mut budget = BudgetTracker::with_deadline(Some(before));
    budget.apply_extensions(&cfg);
    assert_eq!(
        budget.deadline().expect("deadline").duration_since(before),
        Duration::from_secs(1800)
    );
    let extended = budget.deadline();
    budget.apply_extensions(&cfg);
    assert_eq!(
        budget.deadline(),
        extended,
        "extension units must be drained once"
    );
}

#[derive(Debug)]
struct FixedExtensionGuard(std::sync::atomic::AtomicU64);

impl crate::CompletionGuard for FixedExtensionGuard {
    fn drain_budget_extension_secs(&self) -> u64 {
        self.0.swap(0, std::sync::atomic::Ordering::SeqCst)
    }
}

#[test]
fn fixed_budget_extension_secs_add_directly_to_the_deadline() {
    let guard = Arc::new(FixedExtensionGuard(std::sync::atomic::AtomicU64::new(300)));
    let cfg = DispatcherConfig {
        time_budget_secs: Some(900),
        time_budget_extension_secs: Some(900),
        completion_guard: Some(Arc::clone(&guard) as Arc<dyn crate::CompletionGuard>),
        ..DispatcherConfig::default()
    };
    let before = Instant::now() + Duration::from_secs(100);
    let mut budget = BudgetTracker::with_deadline(Some(before));
    budget.apply_extensions(&cfg);
    assert_eq!(
        budget.deadline().expect("deadline").duration_since(before),
        Duration::from_secs(300)
    );
    let extended = budget.deadline();
    budget.apply_extensions(&cfg);
    assert_eq!(
        budget.deadline(),
        extended,
        "fixed extension seconds must be drained once"
    );
}

#[derive(Debug, Default)]
struct HintRecordingGuard {
    hint: std::sync::Mutex<Option<String>>,
    pending_secs: std::sync::atomic::AtomicU64,
}

impl crate::CompletionGuard for HintRecordingGuard {
    fn accept_hint(&self, hint: Option<String>) {
        if let Some(text) = hint.filter(|text| !text.trim().is_empty()) {
            *self.hint.lock().expect("hint lock") = Some(text);
            self.pending_secs
                .store(300, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn drain_budget_extension_secs(&self) -> u64 {
        self.pending_secs
            .swap(0, std::sync::atomic::Ordering::SeqCst)
    }
}

#[derive(Debug, Default)]
struct CountingHintProvider {
    calls: std::sync::atomic::AtomicUsize,
}

impl crate::HintProvider for CountingHintProvider {
    fn fetch_hint(
        &self,
        _project_id: &str,
    ) -> harness_kernel::BoxFuture<'_, Result<Option<String>, ProtocolError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Some("check the configuration endpoint".into()))
        })
    }
}

struct NoopExecutor;

impl TaskExecutor for NoopExecutor {
    fn execute(
        &self,
        _request: TaskRequest,
    ) -> harness_kernel::BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async { Ok(String::new()) })
    }
}

#[tokio::test]
async fn harness_fetches_hint_once_when_stalled_or_low_on_budget() {
    let guard = Arc::new(HintRecordingGuard::default());
    let provider = Arc::new(CountingHintProvider::default());
    let cfg = DispatcherConfig {
        time_budget_secs: Some(900),
        time_budget_extension_secs: Some(900),
        hint_provider: Some(provider.clone()),
        completion_guard: Some(guard.clone()),
        ..DispatcherConfig::default()
    };
    let mut board = Board::new("tsecbench:demo", "origin", "goal");
    let executor = NoopExecutor;
    let mut dispatcher = Dispatcher::new(&executor, &cfg, &mut board);

    dispatcher.fetch_hint_once().await;
    assert_eq!(
        provider.calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a fresh challenge with plenty of budget must not fetch a hint"
    );

    let before = Instant::now() + Duration::from_secs(200);
    dispatcher.budget.set_deadline(Some(before));
    dispatcher.fetch_hint_once().await;
    assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        guard.hint.lock().expect("hint lock").as_deref(),
        Some("check the configuration endpoint")
    );
    let (completed, _) = dispatcher.sync_guard_and_extend().expect("sync");
    assert!(!completed);
    assert_eq!(
        dispatcher
            .budget
            .deadline()
            .expect("deadline")
            .duration_since(before),
        Duration::from_secs(300),
        "a successful harness hint extends the deadline by the guard's fixed seconds"
    );

    dispatcher.fetch_hint_once().await;
    assert_eq!(
        provider.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the harness must request at most one hint per dispatcher run"
    );
}

#[test]
fn resuming_with_blocked_intent_or_new_hint_triggers_reason() {
    let cfg = DispatcherConfig::default();

    // Case 1: Only blocked open intent exists (waiting_on set) -> must NOT skip Reason.
    let mut blocked_board = Board::new("sess-blocked", "origin", "goal");
    blocked_board
        .add_intent_with_plan(
            vec!["f1".into()],
            "waiting on external job",
            "worker",
            IntentPlanSpec {
                waiting_on: Some("job:1".into()),
                ..IntentPlanSpec::default()
            },
        )
        .expect("add blocked intent");
    let blocked_state = LoopState::new(&cfg, &blocked_board);
    assert_eq!(
        blocked_state.last_reason_revision, None,
        "blocked open intents are not claimable and must trigger Reason instead of 0-task NoProgress"
    );

    // Case 2: Claimable open intent exists, then user injects a fresh hint -> must wake Reason.
    let mut hinted_board = Board::new("sess-hint", "origin", "goal");
    hinted_board
        .add_intent(vec!["f1".into()], "old direction", "worker")
        .expect("add open intent");
    let before_hint_state = LoopState::new(&cfg, &hinted_board);
    assert_eq!(
        before_hint_state.last_reason_revision,
        Some(hinted_board.revision)
    );
    hinted_board
        .add_hint("没有得到最终flag，继续执行", "user")
        .expect("add user hint");
    let after_hint_state = LoopState::new(&cfg, &hinted_board);
    assert_eq!(
        after_hint_state.last_reason_revision, None,
        "a newly injected user hint must wake Reason to replan"
    );
}
