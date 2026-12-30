//! End-to-end compaction tests across runtime, persistence, HTTP, SSE, and config.

use std::collections::VecDeque;
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::CONTENT_TYPE};
use futures::{StreamExt as _, stream};
use harness_app::api::router;
use harness_app::config::{CompactionConfig, Config};
use harness_app::state::AppState;
use harness_core::agent::{compute_usable_input_budget, trim_messages_for_budget};
use harness_core::compaction::{
    COMPACTION_SYSTEM_PROMPT, ConversationCompactor, ModelCompactor, SUMMARY_PREFIX,
    build_effective_messages, estimate_messages_tokens,
};
use harness_core::presets::PresetRegistry;
use harness_core::provider::{ModelDescriptor, Provider, ProviderConfigStore, ProviderProtocol};
use harness_core::sessions::{
    EventHub, HubEvent, MemorySessionStore, SessionRuntime, SessionRuntimeError,
};
use harness_core::{
    ChatModel, CompactionRecord, ContentPart, ContextBudget, CredentialStore, FinishReason,
    MemoryCredentialStore, Message, ModelError, ModelId, ModelOptions, ModelRef, ModelRequest,
    ModelResponse, ModelStream, ModelStreamEvent, PresetId, ProviderId, Role, SessionEvent,
    SessionId, SessionRecord, SessionStatus, SessionStore, SessionSummary, TokenUsage, TurnStatus,
    validate_sequence,
};
use jiff::Timestamp;
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::{Notify, broadcast};
use tower::ServiceExt as _;

fn model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("openai").expect("provider id"),
        ModelId::new("gpt-test").expect("model id"),
    )
}

fn session_summary(id: &str) -> SessionSummary {
    let now = Timestamp::now();
    SessionSummary {
        id: SessionId::new(id).expect("session id"),
        preset_id: PresetId::default(),
        workspace_root: std::path::PathBuf::from("."),
        extra_roots: Vec::new(),
        system_prompt_override: None,
        title: Some(format!("Session {id}")),
        status: SessionStatus::Active,
        turn_status: TurnStatus::Idle,
        model: model_ref(),
        created_at: now,
        updated_at: now,
    }
}

fn compaction_config(enabled: bool, threshold_percent: u8, keep: usize) -> CompactionConfig {
    CompactionConfig {
        enabled,
        threshold_percent,
        keep_recent_turns: keep,
    }
}

fn text_stream(text: &str) -> ModelStream {
    let text = text.to_owned();
    let response = ModelResponse {
        message: Message::assistant(vec![ContentPart::Text(text.clone())]),
        usage: Some(TokenUsage {
            prompt_tokens: 3,
            completion_tokens: 2,
            total_tokens: 5,
            ..TokenUsage::default()
        }),
        finish_reason: Some(FinishReason::Completed),
    };
    Box::pin(stream::iter(vec![
        Ok(ModelStreamEvent::TextDelta(text)),
        Ok(ModelStreamEvent::End(response)),
    ]))
}

fn as_chat_model(model: &Arc<TestModel>) -> Arc<dyn ChatModel> {
    let chat_model: Arc<dyn ChatModel> = model.clone();
    chat_model
}

/// Scripted chat model that answers compaction requests with queued summaries
/// and turn requests with deterministic `reply:<last user text>` replies.
struct TestModel {
    summaries: Mutex<VecDeque<String>>,
    fail_compaction: AtomicBool,
    compaction_requests: Mutex<Vec<ModelRequest>>,
    turn_requests: Mutex<Vec<ModelRequest>>,
}

impl TestModel {
    fn new(summaries: &[&str]) -> Self {
        Self {
            summaries: Mutex::new(summaries.iter().map(|text| (*text).to_owned()).collect()),
            fail_compaction: AtomicBool::new(false),
            compaction_requests: Mutex::new(Vec::new()),
            turn_requests: Mutex::new(Vec::new()),
        }
    }

    fn fail_compaction(&self) {
        self.fail_compaction.store(true, Ordering::SeqCst);
    }

    fn compaction_requests(&self) -> Vec<ModelRequest> {
        self.compaction_requests.lock().expect("lock").clone()
    }

    fn turn_requests(&self) -> Vec<ModelRequest> {
        self.turn_requests.lock().expect("lock").clone()
    }
}

#[async_trait]
impl ChatModel for TestModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        if request.system.as_deref() == Some(COMPACTION_SYSTEM_PROMPT) {
            self.compaction_requests.lock().expect("lock").push(request);
            if self.fail_compaction.load(Ordering::SeqCst) {
                return Err(ModelError::Upstream);
            }
            let summary = self
                .summaries
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or_else(|| "default compaction summary".to_owned());
            return Ok(text_stream(&summary));
        }
        let reply = format!(
            "reply:{}",
            request.messages.last().map_or_default(Message::text)
        );
        self.turn_requests.lock().expect("lock").push(request);
        Ok(text_stream(&reply))
    }
}

struct Fixture {
    runtime: Arc<SessionRuntime>,
    store: Arc<MemorySessionStore>,
    hub: EventHub,
    _workspace: TempDir,
}

fn fixture_with_presets(
    model: &Arc<TestModel>,
    presets: &Arc<PresetRegistry>,
    workspace: TempDir,
    providers: Option<Arc<ProviderConfigStore>>,
    config: CompactionConfig,
) -> Fixture {
    let store = Arc::new(MemorySessionStore::new());
    let hub = EventHub::default();
    let compactor: Arc<dyn ConversationCompactor> =
        Arc::new(ModelCompactor::new(as_chat_model(model)));
    let mut runtime = SessionRuntime::with_presets(Arc::clone(presets), store.clone(), hub.clone())
        .with_compactor(compactor)
        .with_compaction_config(config);
    if let Some(providers) = providers {
        runtime = runtime.with_providers(providers);
    }
    Fixture {
        runtime: Arc::new(runtime),
        store,
        hub,
        _workspace: workspace,
    }
}

fn build_fixture(
    model: &Arc<TestModel>,
    providers: Option<Arc<ProviderConfigStore>>,
    config: CompactionConfig,
) -> Fixture {
    let workspace = tempfile::tempdir().expect("workspace");
    let presets = Arc::new(PresetRegistry::new(
        as_chat_model(model),
        ModelOptions::default(),
        Some("preset system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    fixture_with_presets(model, &presets, workspace, providers, config)
}

fn providers_with_budget(
    dir: &TempDir,
    context_window: u64,
    max_output_tokens: u64,
) -> Arc<ProviderConfigStore> {
    let providers = Arc::new(ProviderConfigStore::new(dir.path()));
    let model_id = ModelId::new("gpt-test").expect("model id");
    providers
        .create(Provider {
            id: ProviderId::new("openai").expect("provider id"),
            name: "OpenAI".to_owned(),
            protocol: ProviderProtocol::OpenAiChat,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            credential_id: None,
            default_model: Some(model_id.clone()),
            models: vec![ModelDescriptor {
                id: model_id,
                name: "GPT Test".to_owned(),
                enabled: true,
                context_window: Some(context_window),
                max_output_tokens: Some(max_output_tokens),
                input_modalities: None,
            }],
        })
        .expect("create provider");
    providers
}

async fn wait_for_messages(
    runtime: &SessionRuntime,
    id: &SessionId,
    messages: usize,
) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(record) = runtime.load_session(id).await.expect("load session")
                && record.messages.len() == messages
                && record.summary.turn_status == TurnStatus::Completed
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for completed turn")
}

async fn run_turn(
    runtime: &SessionRuntime,
    id: &SessionId,
    text: &str,
    expected_messages: usize,
) -> SessionRecord {
    runtime
        .submit(id, Message::user(text), None)
        .await
        .expect("submit turn");
    wait_for_messages(runtime, id, expected_messages).await
}

async fn next_durable_event(rx: &mut broadcast::Receiver<HubEvent>) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(HubEvent::Durable(envelope)) => return envelope.event,
                Ok(
                    HubEvent::Delta(_)
                    | HubEvent::ApprovalRequested(_)
                    | HubEvent::ApprovalResolved { .. },
                ) => {}
                Err(error) => panic!("hub receive failed: {error}"),
            }
        }
    })
    .await
    .expect("timed out waiting for durable event")
}

async fn four_turn_fixture_with_compaction() -> (Fixture, Arc<TestModel>, SessionId, SessionRecord)
{
    let model = Arc::new(TestModel::new(&["summary: earlier work"]));
    let fixture = build_fixture(&model, None, compaction_config(false, 85, 1));
    let id = SessionId::new("manual-1").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("manual-1"))
        .await
        .expect("create session");
    for turn in 0..4 {
        run_turn(
            &fixture.runtime,
            &id,
            &format!("turn-{turn}"),
            (turn + 1) * 2,
        )
        .await;
    }
    let before = fixture
        .runtime
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    (fixture, model, id, before)
}

#[tokio::test]
async fn manual_compact_records_event_and_tokens() {
    let (fixture, model, id, before) = four_turn_fixture_with_compaction().await;
    assert!(before.compaction.is_none());
    assert_eq!(before.messages.len(), 8);

    let mut rx = fixture.hub.subscribe();
    let outcome = fixture.runtime.compact(&id).await.expect("compact");
    assert_eq!(outcome.session_id, id);
    assert_eq!(outcome.summary, "summary: earlier work");
    assert_eq!(outcome.compacted_messages, 6);

    let after = fixture
        .runtime
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(
        after.messages, before.messages,
        "durable history must be retained"
    );
    let expected_before = estimate_messages_tokens(&before.messages);
    let expected_after = estimate_messages_tokens(&build_effective_messages(
        &before.messages,
        Some("summary: earlier work"),
        6,
    ));
    assert_eq!(outcome.tokens_before, expected_before);
    assert_eq!(outcome.tokens_after, expected_after);
    assert!(outcome.tokens_after < outcome.tokens_before);
    let expected_record = CompactionRecord {
        summary: "summary: earlier work".to_owned(),
        compacted_messages: 6,
        tokens_before: expected_before,
        tokens_after: expected_after,
    };
    assert_eq!(after.compaction, Some(expected_record.clone()));

    let event = next_durable_event(&mut rx).await;
    let expected_event = SessionEvent::ContextCompacted {
        summary: "summary: earlier work".to_owned(),
        compacted_messages: 6,
        tokens_before: expected_before,
        tokens_after: expected_after,
    };
    assert_eq!(event, expected_event);
    let events = fixture
        .store
        .list_events(&id, 0, 100)
        .await
        .expect("events");
    assert_eq!(events.events.last().map(|env| &env.event), Some(&event));

    let compaction_requests = model.compaction_requests();
    assert_eq!(compaction_requests.len(), 1);
    let request = &compaction_requests[0];
    assert_eq!(request.system.as_deref(), Some(COMPACTION_SYSTEM_PROMPT));
    assert_eq!(request.tools.len(), 0);
    assert_eq!(request.messages.len(), 1);
    let prompt = request.messages[0].text();
    for needle in ["turn-0", "turn-1", "turn-2"] {
        assert!(prompt.contains(needle), "transcript missing {needle}");
    }
    assert!(!prompt.contains("turn-3"));

    // Nothing new can be compacted until another turn is added.
    assert!(matches!(
        fixture.runtime.compact(&id).await,
        Err(SessionRuntimeError::NothingToCompact(_))
    ));
}

#[tokio::test]
async fn manual_compaction_chunks_transcript_to_fit_context_budget() {
    let model = Arc::new(TestModel::new(&["chunked summary"]));
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let providers = providers_with_budget(&providers_dir, 3000, 100);
    let fixture = build_fixture(&model, Some(providers), compaction_config(false, 85, 1));
    let id = SessionId::new("chunk-1").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("chunk-1"))
        .await
        .expect("create session");
    let long = "x".repeat(3000);
    for turn in 0..4 {
        run_turn(
            &fixture.runtime,
            &id,
            &format!("turn-{turn}:{long}"),
            (turn + 1) * 2,
        )
        .await;
    }

    let outcome = fixture.runtime.compact(&id).await.expect("compact");
    assert_eq!(outcome.compacted_messages, 6);
    let requests = model.compaction_requests();
    assert!(
        requests.len() > 1,
        "large transcript must be split into multiple compaction requests, got {}",
        requests.len()
    );
    let usable = compute_usable_input_budget(
        &ContextBudget::new(3000, Some(100)),
        &ModelOptions::default(),
    );
    for (index, request) in requests.iter().enumerate() {
        let (_, estimate) = trim_messages_for_budget(
            &request.messages,
            request.system.as_deref(),
            &request.tools,
            &request.options,
            None,
            1.0,
        )
        .expect("estimate compaction request");
        assert!(
            estimate.raw_estimated_input_tokens <= usable,
            "compaction request {index} estimated {} tokens > usable budget {usable}",
            estimate.raw_estimated_input_tokens
        );
    }
}

#[tokio::test]
async fn next_turn_uses_summary_system_message_and_keeps_full_history() {
    let (fixture, model, id, _) = four_turn_fixture_with_compaction().await;
    fixture.runtime.compact(&id).await.expect("compact");
    let after_turn = run_turn(&fixture.runtime, &id, "turn-4", 10).await;
    assert_eq!(after_turn.messages.len(), 10);
    assert_eq!(after_turn.messages[6].text(), "turn-3");
    assert_eq!(after_turn.messages[8].text(), "turn-4");
    assert_eq!(
        after_turn.compaction.as_ref().map(|c| c.compacted_messages),
        Some(6)
    );
    let turn_requests = model.turn_requests();
    let request = turn_requests.last().expect("turn request");
    assert_eq!(request.system.as_deref(), Some("preset system prompt"));
    assert_eq!(request.messages.len(), 4);
    assert_eq!(request.messages[0].role, Role::System);
    assert!(request.messages[0].text().starts_with(SUMMARY_PREFIX));
    assert!(request.messages[0].text().contains("summary: earlier work"));
    assert_eq!(request.messages[1].text(), "turn-3");
    assert_eq!(request.messages[2].text(), "reply:turn-3");
    assert_eq!(request.messages[3].text(), "turn-4");
    assert!(validate_sequence(&request.messages).is_ok());
}

#[tokio::test]
async fn repeated_compaction_advances_cutoff_and_passes_previous_summary() {
    let model = Arc::new(TestModel::new(&["summary-v1", "summary-v2"]));
    let fixture = build_fixture(&model, None, compaction_config(false, 85, 1));
    let id = SessionId::new("repeat-1").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("repeat-1"))
        .await
        .expect("create session");
    for turn in 0..4 {
        run_turn(
            &fixture.runtime,
            &id,
            &format!("turn-{turn}"),
            (turn + 1) * 2,
        )
        .await;
    }
    let first = fixture.runtime.compact(&id).await.expect("first compact");
    assert_eq!(
        (first.summary.as_str(), first.compacted_messages),
        ("summary-v1", 6)
    );

    for turn in 4..6 {
        run_turn(
            &fixture.runtime,
            &id,
            &format!("turn-{turn}"),
            (turn + 1) * 2,
        )
        .await;
    }
    let before_second = fixture
        .runtime
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(before_second.messages.len(), 12);

    let second = fixture.runtime.compact(&id).await.expect("second compact");
    assert_eq!(
        (second.summary.as_str(), second.compacted_messages),
        ("summary-v2", 10)
    );
    assert!(second.compacted_messages > first.compacted_messages);
    let expected_before = estimate_messages_tokens(&build_effective_messages(
        &before_second.messages,
        Some("summary-v1"),
        6,
    ));
    let expected_after = estimate_messages_tokens(&build_effective_messages(
        &before_second.messages,
        Some("summary-v2"),
        10,
    ));
    assert_eq!(
        (second.tokens_before, second.tokens_after),
        (expected_before, expected_after)
    );

    let after_second = fixture
        .runtime
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(after_second.messages.len(), 12);
    assert_eq!(
        after_second
            .compaction
            .as_ref()
            .map(|c| (c.summary.as_str(), c.compacted_messages)),
        Some(("summary-v2", 10))
    );

    let requests = model.compaction_requests();
    assert_eq!(requests.len(), 2);
    let request = &requests[1];
    assert_eq!(request.messages.len(), 2);
    assert!(request.messages[0].text().contains("summary-v1"));
    let transcript = request.messages[1].text();
    assert!(transcript.contains("turn-3"));
    assert!(transcript.contains("turn-4"));
    assert!(!transcript.contains("turn-5"));

    let events = fixture
        .store
        .list_events(&id, 0, 100)
        .await
        .expect("events");
    let summaries: Vec<&str> = events
        .events
        .iter()
        .filter_map(|envelope| match &envelope.event {
            SessionEvent::ContextCompacted { summary, .. } => Some(summary.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(summaries, vec!["summary-v1", "summary-v2"]);
}

#[tokio::test]
async fn manual_compact_requires_compactor_and_existing_compactable_turns() {
    let model = Arc::new(TestModel::new(&["summary"]));
    let presets = Arc::new(PresetRegistry::new(
        as_chat_model(&model),
        ModelOptions::default(),
        Some("preset system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    let agent = presets
        .agent_for(&PresetId::default())
        .expect("standard agent");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, Arc::clone(&store), EventHub::default());
    let id = SessionId::new("no-compactor").expect("session id");
    runtime
        .create_session(session_summary("no-compactor"))
        .await
        .expect("create session");
    assert!(matches!(
        runtime.compact(&id).await,
        Err(SessionRuntimeError::CompactionUnavailable)
    ));
    let missing = SessionId::new("missing").expect("session id");
    assert!(matches!(
        runtime.compact(&missing).await,
        Err(SessionRuntimeError::NotFound(_))
    ));

    let fixture = build_fixture(&model, None, compaction_config(false, 85, 1));
    let short = SessionId::new("short-1").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("short-1"))
        .await
        .expect("create short session");
    run_turn(&fixture.runtime, &short, "only-turn", 2).await;
    assert!(matches!(
        fixture.runtime.compact(&short).await,
        Err(SessionRuntimeError::NothingToCompact(_))
    ));
}

fn auto_threshold(presets: &PresetRegistry) -> u8 {
    let fixed_tokens = presets
        .fixed_context_tokens(&PresetId::default())
        .expect("fixed prompt tokens");
    let predicted = vec![
        Message::user("turn-0"),
        Message::assistant(vec![ContentPart::Text("reply:turn-0".to_owned())]),
        Message::user("turn-1"),
        Message::assistant(vec![ContentPart::Text("reply:turn-1".to_owned())]),
        Message::user("turn-2"),
    ];
    let messages_only = estimate_messages_tokens(&predicted);
    let usable = compute_usable_input_budget(
        &ContextBudget::new(2000, Some(100)),
        &ModelOptions::default(),
    );
    let threshold =
        u8::try_from(messages_only.saturating_mul(100) / usable + 1).expect("threshold fits u8");
    assert!(threshold <= 100);
    // Messages alone stay under the threshold; fixed prompt + tool tokens push
    // the estimate over it, proving the fixed overhead is counted.
    assert!(
        u128::from(messages_only).saturating_mul(100)
            <= u128::from(usable).saturating_mul(u128::from(threshold))
    );
    assert!(
        u128::from(messages_only.saturating_add(fixed_tokens)).saturating_mul(100)
            > u128::from(usable).saturating_mul(u128::from(threshold))
    );
    threshold
}

async fn auto_scenario() -> (
    Arc<TestModel>,
    SessionRecord,
    SessionRecord,
    Vec<SessionEvent>,
) {
    let model = Arc::new(TestModel::new(&["auto summary"]));
    let workspace = tempfile::tempdir().expect("workspace");
    let presets = Arc::new(PresetRegistry::new(
        as_chat_model(&model),
        ModelOptions::default(),
        Some("preset system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    let threshold = auto_threshold(&presets);
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let providers = providers_with_budget(&providers_dir, 2000, 100);
    let fixture = fixture_with_presets(
        &model,
        &presets,
        workspace,
        Some(providers),
        compaction_config(true, threshold, 1),
    );
    let id = SessionId::new("auto-1").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("auto-1"))
        .await
        .expect("create session");
    run_turn(&fixture.runtime, &id, "turn-0", 2).await;
    run_turn(&fixture.runtime, &id, "turn-1", 4).await;
    let before = fixture
        .runtime
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert!(before.compaction.is_none());
    assert_eq!(
        model.compaction_requests().len(),
        0,
        "no eligible cutoff before the third turn"
    );

    let mut rx = fixture.hub.subscribe();
    let after = run_turn(&fixture.runtime, &id, "turn-2", 6).await;
    let first = next_durable_event(&mut rx).await;
    let second = next_durable_event(&mut rx).await;
    (model, before, after, vec![first, second])
}

#[tokio::test]
async fn automatic_compaction_triggers_before_turn_when_threshold_exceeded() {
    let (_model, before, after, events) = auto_scenario().await;
    assert!(
        matches!(events[0], SessionEvent::ContextCompacted { .. }),
        "compaction event must precede TurnStarted, got {:?}",
        events[0]
    );
    assert!(
        matches!(events[1], SessionEvent::TurnStarted { .. }),
        "expected TurnStarted after compaction, got {:?}",
        events[1]
    );
    assert_eq!(
        after.messages.len(),
        6,
        "durable history keeps the compacted messages"
    );
    let expected_before = estimate_messages_tokens(&before.messages);
    let expected_after = estimate_messages_tokens(&build_effective_messages(
        &before.messages,
        Some("auto summary"),
        2,
    ));
    assert_eq!(
        after.compaction,
        Some(CompactionRecord {
            summary: "auto summary".to_owned(),
            compacted_messages: 2,
            tokens_before: expected_before,
            tokens_after: expected_after,
        })
    );
    assert_eq!(
        events[0],
        SessionEvent::ContextCompacted {
            summary: "auto summary".to_owned(),
            compacted_messages: 2,
            tokens_before: expected_before,
            tokens_after: expected_after,
        }
    );
}

#[tokio::test]
async fn automatic_compaction_requests_use_provider_max_tokens_and_summary_prefix() {
    let (model, _before, _after, _events) = auto_scenario().await;
    let requests = model.compaction_requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.options.max_tokens, Some(100));
    assert_eq!(request.messages.len(), 1);
    let prompt = request.messages[0].text();
    assert!(prompt.contains("turn-0"));
    assert!(prompt.contains("reply:turn-0"));
    assert!(!prompt.contains("turn-1"));

    let turn_requests = model.turn_requests();
    let request = turn_requests.last().expect("turn request");
    assert_eq!(request.messages.len(), 4);
    assert_eq!(request.messages[0].role, Role::System);
    assert!(request.messages[0].text().contains("auto summary"));
    assert_eq!(request.messages[1].text(), "turn-1");
    assert_eq!(request.messages[2].text(), "reply:turn-1");
    assert_eq!(request.messages[3].text(), "turn-2");
    assert!(validate_sequence(&request.messages).is_ok());
}

#[tokio::test]
async fn automatic_compaction_failure_logs_and_turn_continues_uncompacted() {
    let model = Arc::new(TestModel::new(&["unused"]));
    model.fail_compaction();
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let providers = providers_with_budget(&providers_dir, 2000, 100);
    let fixture = build_fixture(&model, Some(providers), compaction_config(true, 1, 1));
    let id = SessionId::new("auto-fail").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("auto-fail"))
        .await
        .expect("create session");
    run_turn(&fixture.runtime, &id, "turn-0", 2).await;
    run_turn(&fixture.runtime, &id, "turn-1", 4).await;

    let mut rx = fixture.hub.subscribe();
    let after = run_turn(&fixture.runtime, &id, "turn-2", 6).await;
    assert_eq!(after.summary.turn_status, TurnStatus::Completed);
    assert!(after.compaction.is_none());
    assert_eq!(after.messages.len(), 6);
    let first = next_durable_event(&mut rx).await;
    assert!(
        matches!(first, SessionEvent::TurnStarted { .. }),
        "failed compaction must not emit ContextCompacted, got {first:?}"
    );
    assert_eq!(model.compaction_requests().len(), 1);
    let turn_requests = model.turn_requests();
    assert_eq!(turn_requests.len(), 3);
    let request = turn_requests.last().expect("turn request");
    assert_eq!(request.messages.len(), 5);
    assert_eq!(request.messages[0].text(), "turn-0");
    assert!(request.messages.iter().all(|m| m.role != Role::System));
}

#[tokio::test]
async fn stop_cancels_hanging_manual_compaction() {
    let started = Arc::new(Notify::new());
    let model: Arc<dyn ChatModel> = Arc::new(HangingModel {
        started: Arc::clone(&started),
    });
    let presets = Arc::new(PresetRegistry::new(
        Arc::clone(&model),
        ModelOptions::default(),
        Some("preset system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    let store = Arc::new(MemorySessionStore::new());
    let compactor: Arc<dyn ConversationCompactor> = Arc::new(ModelCompactor::new(model));
    let runtime = Arc::new(
        SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
            .with_compactor(compactor)
            .with_compaction_config(compaction_config(false, 85, 1)),
    );
    let id = SessionId::new("hang-compact").expect("session id");
    runtime
        .create_session(session_summary("hang-compact"))
        .await
        .expect("create session");
    for turn in 0..2 {
        let turn_id = harness_core::TurnId::new(format!("turn-{turn}")).expect("turn id");
        runtime
            .store()
            .append_event(
                &id,
                SessionEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    user_message: Message::user(format!("turn-{turn}")),
                },
            )
            .await
            .expect("turn started");
        runtime
            .store()
            .append_event(
                &id,
                SessionEvent::MessageAdded {
                    turn_id: turn_id.clone(),
                    message: Message::assistant(vec![ContentPart::Text(format!("reply-{turn}"))]),
                },
            )
            .await
            .expect("assistant message");
        runtime
            .store()
            .append_event(
                &id,
                SessionEvent::TurnCompleted {
                    turn_id,
                    outcome: harness_core::TurnOutcome::Completed(harness_core::TurnSummary {
                        final_text: format!("reply-{turn}"),
                        steps_executed: 1,
                        usage: TokenUsage::default(),
                    }),
                },
            )
            .await
            .expect("turn completed");
    }

    let compact_runtime = Arc::clone(&runtime);
    let compact_id = id.clone();
    let compact_task = tokio::spawn(async move { compact_runtime.compact(&compact_id).await });
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("compaction model should start");
    tokio::time::timeout(Duration::from_secs(2), runtime.stop(&id))
        .await
        .expect("stop must not be blocked by compaction")
        .expect("stop succeeds");
    let result = tokio::time::timeout(Duration::from_secs(2), compact_task)
        .await
        .expect("compact task should finish")
        .expect("join compact task");
    assert!(
        matches!(
            result,
            Err(SessionRuntimeError::Compaction(
                harness_core::AgentError::Cancelled
            ))
        ),
        "unexpected compact result: {result:?}"
    );
}

#[tokio::test]
async fn disabled_automatic_compaction_never_calls_compactor() {
    let model = Arc::new(TestModel::new(&["unused"]));
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let providers = providers_with_budget(&providers_dir, 2000, 100);
    let fixture = build_fixture(&model, Some(providers), compaction_config(false, 1, 1));
    let id = SessionId::new("auto-disabled").expect("session id");
    fixture
        .runtime
        .create_session(session_summary("auto-disabled"))
        .await
        .expect("create session");
    for turn in 0..3 {
        run_turn(
            &fixture.runtime,
            &id,
            &format!("turn-{turn}"),
            (turn + 1) * 2,
        )
        .await;
    }
    assert_eq!(model.compaction_requests().len(), 0);
    let record = fixture
        .runtime
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert!(record.compaction.is_none());
    assert_eq!(record.messages.len(), 6);
}

struct AppFixture {
    router: Router,
    model: Arc<TestModel>,
    _workspace: TempDir,
    _providers_dir: TempDir,
}

fn make_app(model: Arc<TestModel>, with_compactor: bool, config: CompactionConfig) -> AppFixture {
    let workspace = tempfile::tempdir().expect("workspace");
    let presets = Arc::new(PresetRegistry::new(
        as_chat_model(&model),
        ModelOptions::default(),
        Some("preset system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    let agent = presets
        .agent_for(&PresetId::default())
        .expect("standard agent");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let mut runtime =
        SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
            .with_compaction_config(config);
    if with_compactor {
        let compactor: Arc<dyn ConversationCompactor> =
            Arc::new(ModelCompactor::new(as_chat_model(&model)));
        runtime = runtime.with_compactor(compactor);
    }
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let state = AppState::with_presets(agent, presets, providers, credentials, Arc::new(runtime));
    AppFixture {
        router: router(state),
        model,
        _workspace: workspace,
        _providers_dir: providers_dir,
    }
}

struct HangingModel {
    started: Arc<Notify>,
}

#[async_trait]
impl ChatModel for HangingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.started.notify_one();
        Ok(Box::pin(stream::pending()))
    }
}

struct HangingApp {
    router: Router,
    started: Arc<Notify>,
    _workspace: TempDir,
    _providers_dir: TempDir,
}

fn make_hanging_app() -> HangingApp {
    let started = Arc::new(Notify::new());
    let model: Arc<dyn ChatModel> = Arc::new(HangingModel {
        started: Arc::clone(&started),
    });
    let workspace = tempfile::tempdir().expect("workspace");
    let presets = Arc::new(PresetRegistry::new(
        Arc::clone(&model),
        ModelOptions::default(),
        Some("preset system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    let agent = presets
        .agent_for(&PresetId::default())
        .expect("standard agent");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let compactor: Arc<dyn ConversationCompactor> =
        Arc::new(ModelCompactor::new(Arc::clone(&model)));
    let runtime = Arc::new(
        SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
            .with_compactor(compactor)
            .with_compaction_config(compaction_config(false, 85, 1)),
    );
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let state = AppState::with_presets(agent, presets, providers, credentials, runtime);
    HangingApp {
        router: router(state),
        started,
        _workspace: workspace,
        _providers_dir: providers_dir,
    }
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, "Bearer test-password");
    let request_body = if let Some(json) = body {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Body::from(json.to_owned())
    } else {
        Body::empty()
    };
    let response = router
        .clone()
        .oneshot(builder.body(request_body).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, value)
}

async fn read_sse_frames(body: Body, count: usize) -> Vec<String> {
    let mut stream = body.into_data_stream();
    let mut buf = String::new();
    let mut frames = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while frames.len() < count {
            while let Some(pos) = buf.find("\n\n") {
                let frame = buf[..pos].to_owned();
                buf.drain(..pos + 2);
                if !frame.trim().is_empty() && !frame.starts_with(':') {
                    frames.push(frame);
                }
                if frames.len() == count {
                    return;
                }
            }
            let chunk = stream.next().await.expect("sse chunk").expect("sse ok");
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("timed out waiting for sse frames");
    frames
}

async fn http_wait_for_completed(router: &Router, id: &str, messages: usize) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (status, detail) =
                send_json(router, Method::GET, &format!("/api/sessions/{id}"), None).await;
            assert_eq!(status, StatusCode::OK);
            if detail["summary"]["turn_status"] == "completed"
                && detail["messages"]
                    .as_array()
                    .is_some_and(|items| items.len() == messages)
            {
                return detail;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for completed HTTP turn")
}

#[tokio::test]
async fn http_compact_endpoint_returns_contract_and_emits_sse_event() {
    let long_turn = "conversation details that make compaction save tokens ".repeat(2);
    let app = make_app(
        Arc::new(TestModel::new(&["http summary"])),
        true,
        compaction_config(false, 85, 1),
    );
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"http-compact","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, initial) =
        send_json(&app.router, Method::GET, "/api/sessions/http-compact", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(initial.get("compaction").is_some_and(Value::is_null));
    let (status, nothing) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/http-compact/compact",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(nothing["error"]["code"], "nothing_to_compact");

    for (turn, expected) in [(0, 2), (1, 4)] {
        let (status, _) = send_json(
            &app.router,
            Method::POST,
            "/api/sessions/http-compact/inbox",
            Some(&format!(
                r#"{{"content":"turn-{turn}: {}"}}"#,
                long_turn.trim()
            )),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        http_wait_for_completed(&app.router, "http-compact", expected).await;
    }

    let (status, compacted) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/http-compact/compact",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(compacted.as_object().expect("JSON object").len(), 5);
    assert_eq!(compacted["session_id"], "http-compact");
    assert_eq!(compacted["summary"], "http summary");
    assert_eq!(compacted["compacted_messages"], 2);
    let tokens_before = compacted["tokens_before"].as_u64().expect("tokens_before");
    let tokens_after = compacted["tokens_after"].as_u64().expect("tokens_after");
    assert!(tokens_after < tokens_before);

    let (status, detail) =
        send_json(&app.router, Method::GET, "/api/sessions/http-compact", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["compaction"]["summary"], "http summary");
    assert_eq!(detail["compaction"]["compacted_messages"], 2);
    assert_eq!(detail["compaction"]["tokens_before"], tokens_before);
    assert_eq!(detail["compaction"]["tokens_after"], tokens_after);
    assert_eq!(detail["messages"].as_array().expect("messages").len(), 4);

    // Durable SSE replay carries context_compacted without a turn_id.
    let request = Request::builder()
        .uri("/api/sessions/http-compact/events?after_seq=0")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let frames = read_sse_frames(response.into_body(), 10).await;
    let last = frames.last().expect("last frame");
    assert!(last.contains("event: session_event"));
    assert!(last.contains("\"type\":\"context_compacted\""));
    assert!(last.contains("\"summary\":\"http summary\""));
    assert!(last.contains("\"compacted_messages\":2"));
    assert!(last.contains(&format!("\"tokens_before\":{tokens_before}")));
    assert!(last.contains(&format!("\"tokens_after\":{tokens_after}")));
    assert!(!last.contains("turn_id"));

    // A later turn is sent with the persisted summary prefix.
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/http-compact/inbox",
        Some(&format!(r#"{{"content":"turn-2: {}"}}"#, long_turn.trim())),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    http_wait_for_completed(&app.router, "http-compact", 6).await;
    let requests = app.model.turn_requests();
    let request = requests.last().expect("turn request");
    assert_eq!(request.messages.len(), 4);
    assert_eq!(request.messages[0].role, Role::System);
    assert!(request.messages[0].text().contains("http summary"));
    assert!(request.messages[1].text().starts_with("turn-1: "));
    assert!(request.messages[3].text().starts_with("turn-2: "));
}

#[tokio::test]
async fn http_compact_error_mappings() {
    let unavailable = make_app(
        Arc::new(TestModel::new(&[])),
        false,
        compaction_config(false, 85, 1),
    );
    let (status, _) = send_json(
        &unavailable.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"unavail-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, error) = send_json(
        &unavailable.router,
        Method::POST,
        "/api/sessions/unavail-1/compact",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error["error"]["code"], "compaction_unavailable");
    let (status, error) = send_json(
        &unavailable.router,
        Method::POST,
        "/api/sessions/missing/compact",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["error"]["code"], "session_not_found");

    let busy = make_hanging_app();
    let (status, _) = send_json(
        &busy.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"busy-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send_json(
        &busy.router,
        Method::POST,
        "/api/sessions/busy-1/inbox",
        Some(r#"{"content":"hang"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    busy.started.notified().await;
    let (status, error) = send_json(
        &busy.router,
        Method::POST,
        "/api/sessions/busy-1/compact",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"]["code"], "session_busy");
    let (status, _) = send_json(
        &busy.router,
        Method::POST,
        "/api/sessions/busy-1/control",
        Some(r#"{"action":"stop"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

fn config_with_compaction(dir: &Path, db_path: &Path) -> Config {
    let credential_path = dir
        .join("credentials.toml")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let providers_dir = dir
        .join("providers.d")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let database_path = db_path.to_string_lossy().replace('\\', "\\\\");
    let presets_path = dir
        .join("presets.toml")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let raw = format!(
        r#"
ip = "127.0.0.1"
port = 18080

[log]
filter = "info"

[auth]
password = "test-password"

[credentials]
path = "{credential_path}"

[providers]
dir = "{providers_dir}"

[presets]
path = "{presets_path}"

[session]
database_path = "{database_path}"

[agent]
max_steps = 4
# This fixture scripts exactly two streaming turns plus one compaction call.
generate_titles = false

[compaction]
keep_recent_turns = 1
"#,
    );
    Config::from_toml(&raw).expect("valid config")
}

fn spawn_mock_responses_server(requests: usize, text: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
    let port = listener.local_addr().expect("local addr").port();
    thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            let request = read_http_request(&mut stream);
            let body = request
                .split_once("\r\n\r\n")
                .and_then(|(_, body)| serde_json::from_str::<Value>(body).ok());
            let streams = body
                .as_ref()
                .and_then(|body| body.get("stream"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // Turn calls stream over SSE; compaction uses the native
            // non-streaming `complete` path, which expects one JSON response.
            let (content_type, payload) = if streams {
                (
                    "text/event-stream",
                    format!(
                        "data: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp-1\",\"object\":\"response\",\"status\":\"in_progress\"}}}}\n\n\
                         data: {{\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"{text}\"}}\n\n\
                         data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp-1\",\"object\":\"response\",\"model\":\"test-model\",\"status\":\"completed\",\"output\":[{{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{text}\"}}]}}],\"usage\":{{\"input_tokens\":5,\"output_tokens\":2,\"total_tokens\":7}}}}}}\n\n"
                    ),
                )
            } else {
                (
                    "application/json",
                    format!(
                        "{{\"id\":\"resp-compact\",\"object\":\"response\",\"model\":\"test-model\",\"status\":\"completed\",\"output\":[{{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{text}\"}}]}}],\"usage\":{{\"input_tokens\":5,\"output_tokens\":2,\"total_tokens\":7}}}}"
                    ),
                )
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
            let _ = stream.shutdown(Shutdown::Both);
        }
    });
    port
}

fn read_http_request(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = stream.read(&mut buffer).expect("read request");
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        if let Some(pos) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&data[..pos]);
            let content_len = headers
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if data.len() >= pos + 4 + content_len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

#[tokio::test]
async fn app_state_from_config_wires_compactor_for_manual_compact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("compaction.sqlite3");
    let port = spawn_mock_responses_server(3, "configured-reply");
    let config = config_with_compaction(dir.path(), &db_path);
    let state = AppState::from_config(config)
        .await
        .expect("configured app state");
    let app = router(state);
    let (status, _) = send_json(
        &app,
        Method::PUT,
        "/api/credentials/mock-key",
        Some(r#"{"value":"sk-test-secret"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let provider_body = format!(
        r#"{{"id":"mock-openai","name":"Mock OpenAI","protocol":"openai_responses","base_url":"http://127.0.0.1:{port}/v1/","credential_id":"mock-key","default_model":"test-model","models":[{{"id":"test-model","name":"Test Model","enabled":true}}]}}"#
    );
    let (status, _) = send_json(&app, Method::POST, "/api/providers", Some(&provider_body)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send_json(
        &app,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"cfg-compact","provider_id":"mock-openai","model":"test-model"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    for (turn, expected) in [(0, 2), (1, 4)] {
        let (status, _) = send_json(
            &app,
            Method::POST,
            "/api/sessions/cfg-compact/inbox",
            Some(&format!(r#"{{"content":"turn-{turn}"}}"#)),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        http_wait_for_completed(&app, "cfg-compact", expected).await;
    }
    let (status, compacted) = send_json(
        &app,
        Method::POST,
        "/api/sessions/cfg-compact/compact",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(compacted["summary"], "configured-reply");
    assert_eq!(compacted["compacted_messages"], 2);
    let (status, detail) = send_json(&app, Method::GET, "/api/sessions/cfg-compact", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["compaction"]["summary"], "configured-reply");
    assert_eq!(detail["compaction"]["compacted_messages"], 2);
}
