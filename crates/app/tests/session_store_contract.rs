use std::sync::Arc;

use harness_core::sessions::{MemorySessionStore, SqliteSessionStore};
use harness_core::{
    CompactionRecord, ContentPart, Message, ModelId, ModelRef, PresetId, ProviderId, SessionEvent,
    SessionId, SessionStatus, SessionStore, SessionStoreError, SessionSummary, TokenUsage,
    ToolCall, TurnId, TurnOutcome, TurnStatus, TurnSummary,
};
use jiff::Timestamp;
use tempfile::tempdir;

fn make_summary(id: &str) -> SessionSummary {
    make_summary_with_preset(id, PresetId::default())
}

fn make_summary_with_preset(id: &str, preset_id: PresetId) -> SessionSummary {
    let now = Timestamp::from_millisecond(1_700_000_000_000).expect("timestamp");
    SessionSummary {
        id: SessionId::new(id).expect("session id"),
        preset_id,
        workspace_root: std::path::PathBuf::from("."),
        system_prompt_override: None,
        title: Some(format!("Title {id}")),
        status: SessionStatus::Active,
        turn_status: TurnStatus::Idle,
        model: ModelRef::new(
            ProviderId::new("openai").expect("provider"),
            ModelId::new("gpt-test").expect("model"),
        ),
        created_at: now,
        updated_at: now,
    }
}

const LEGACY_V1_SEED: &str = "
PRAGMA user_version = 1;
CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT,
    status TEXT NOT NULL,
    turn_status TEXT NOT NULL,
    active_turn_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    messages_json TEXT NOT NULL
);
CREATE TABLE session_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    created_at_ms INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    event_json TEXT NOT NULL
);
INSERT INTO sessions VALUES (
    'legacy-1', 'Old', 'active', 'completed', NULL, 'openai', 'gpt-4.1', 1000, 1000, 1, '[]'
);
";

const LEGACY_V2_SEED: &str = r#"
PRAGMA user_version = 2;
CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT,
    status TEXT NOT NULL,
    turn_status TEXT NOT NULL,
    active_turn_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    messages_json TEXT NOT NULL,
    usage_json TEXT
);
CREATE TABLE session_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    created_at_ms INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    event_json TEXT NOT NULL
);
CREATE INDEX idx_session_events_session_seq ON session_events(session_id, seq);
INSERT INTO sessions (
    id, title, status, turn_status, active_turn_id, provider_id, model_id,
    created_at_ms, updated_at_ms, last_seq, messages_json, usage_json
) VALUES (
    'legacy-v2', 'Old', 'active', 'completed', NULL, 'openai', 'gpt-4.1',
    1000, 1000, 1, '[]', NULL
);
INSERT INTO session_events (
    seq, session_id, turn_id, created_at_ms, event_type, event_json
) VALUES (
    1, 'legacy-v2', NULL, 1000, 'session_created',
    '{"type":"session_created","provider_id":"openai","model_id":"gpt-4.1","title":"Old"}'
);
"#;

const LEGACY_V3_SEED: &str = r#"
PRAGMA user_version = 3;
CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT,
    status TEXT NOT NULL,
    turn_status TEXT NOT NULL,
    active_turn_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    messages_json TEXT NOT NULL,
    usage_json TEXT,
    preset_id TEXT NOT NULL DEFAULT 'standard'
);
CREATE TABLE session_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    created_at_ms INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    event_json TEXT NOT NULL
);
CREATE INDEX idx_session_events_session_seq ON session_events(session_id, seq);
INSERT INTO sessions (
    id, title, status, turn_status, active_turn_id, provider_id, model_id,
    created_at_ms, updated_at_ms, last_seq, messages_json, usage_json, preset_id
) VALUES (
    'legacy-v3', 'Old V3', 'active', 'completed', NULL, 'openai', 'gpt-4.1',
    1000, 1000, 1,
    '[{"role":"user","parts":[{"type":"text","text":"legacy hello"}]}]',
    NULL, 'minimal'
);
INSERT INTO session_events (
    seq, session_id, turn_id, created_at_ms, event_type, event_json
) VALUES (
    1, 'legacy-v3', NULL, 1000, 'session_created',
    '{"type":"session_created","provider_id":"openai","model_id":"gpt-4.1","preset_id":"minimal","title":"Old V3"}'
);
"#;

async fn assert_store_contract<S: SessionStore>(store: S) {
    let s1 = SessionId::new("contract-1").expect("s1");
    let s2 = SessionId::new("contract-2").expect("s2");
    assert_crud_and_projections(&store, &s1).await;
    assert_terminal_statuses(&store, &s2).await;
    assert_delete_and_pagination(&store, &s2).await;
    assert_compaction_projection(&store).await;
}

async fn assert_crud_and_projections<S: SessionStore>(store: &S, s1: &SessionId) {
    let missing = SessionId::new("missing").expect("missing");
    let t1 = TurnId::new("turn-1").expect("t1");

    // Missing session behaviors.
    assert!(store.load_session(&missing).await.expect("load").is_none());
    assert!(matches!(
        store.delete_session(&missing).await,
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        store
            .append_event(
                &missing,
                SessionEvent::TurnCancelled {
                    turn_id: t1.clone()
                }
            )
            .await,
        Err(SessionStoreError::NotFound(_))
    ));

    // Create + duplicate conflict.
    let e1 = store
        .create_session(make_summary("contract-1"))
        .await
        .expect("create s1");
    let e2 = store
        .create_session(make_summary_with_preset(
            "contract-2",
            PresetId::new("minimal").expect("preset id"),
        ))
        .await
        .expect("create s2");
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 1);
    assert!(matches!(
        store.create_session(make_summary("contract-1")).await,
        Err(SessionStoreError::AlreadyExists(_))
    ));

    assert_preset_projections(store).await;

    // Atomic append + projection updates across turns.
    let e3 = store
        .append_event(
            s1,
            SessionEvent::TurnStarted {
                turn_id: t1.clone(),
                user_message: Message::user("hello"),
            },
        )
        .await
        .expect("turn started");
    let e4 = store
        .append_event(
            s1,
            SessionEvent::MessageAdded {
                turn_id: t1.clone(),
                message: Message::assistant(vec![ContentPart::Text("hi".to_owned())]),
            },
        )
        .await
        .expect("message added");
    let e5 = store
        .append_event(
            s1,
            SessionEvent::TurnCompleted {
                turn_id: t1.clone(),
                outcome: TurnOutcome::Completed(TurnSummary {
                    final_text: "hi".to_owned(),
                    steps_executed: 1,
                    usage: TokenUsage {
                        prompt_tokens: 5,
                        completion_tokens: 2,
                        total_tokens: 7,
                        ..TokenUsage::default()
                    },
                }),
            },
        )
        .await
        .expect("turn completed");
    assert_eq!((e3.seq, e4.seq, e5.seq), (2, 3, 4));

    let record = store.load_session(s1).await.expect("load").expect("exists");
    assert_eq!(record.last_seq, 4);
    assert_eq!(record.summary.turn_status, TurnStatus::Completed);
    assert_eq!(record.messages.len(), 2);
    assert_eq!(record.messages[0].text(), "hello");
    assert_eq!(record.messages[1].text(), "hi");
    assert!(record.compaction.is_none());
}

async fn assert_preset_projections<S: SessionStore>(store: &S) {
    let list = store.list_sessions().await.expect("list");
    assert_eq!(list.len(), 2);
    let mut presets: Vec<(String, String)> = list
        .iter()
        .map(|summary| {
            (
                summary.id.as_str().to_owned(),
                summary.preset_id.as_str().to_owned(),
            )
        })
        .collect();
    presets.sort();
    assert_eq!(
        presets,
        vec![
            ("contract-1".to_owned(), "standard".to_owned()),
            ("contract-2".to_owned(), "minimal".to_owned()),
        ]
    );
    let s2_record = store
        .load_session(&SessionId::new("contract-2").expect("s2 id"))
        .await
        .expect("load s2")
        .expect("s2 exists");
    assert_eq!(s2_record.summary.preset_id.as_str(), "minimal");
}

async fn assert_terminal_statuses<S: SessionStore>(store: &S, s2: &SessionId) {
    let t2 = TurnId::new("turn-2").expect("t2");
    // Cancelled and failed terminal states on s2.
    let e6 = store
        .append_event(
            s2,
            SessionEvent::TurnStarted {
                turn_id: t2.clone(),
                user_message: Message::user("stop me"),
            },
        )
        .await
        .expect("s2 start");
    let e7 = store
        .append_event(
            s2,
            SessionEvent::TurnCancelled {
                turn_id: t2.clone(),
            },
        )
        .await
        .expect("s2 cancel");
    assert_eq!((e6.seq, e7.seq), (2, 3));
    assert_eq!(
        store
            .load_session(s2)
            .await
            .expect("load")
            .expect("exists")
            .summary
            .turn_status,
        TurnStatus::Cancelled
    );

    let e8 = store
        .append_event(
            s2,
            SessionEvent::TurnFailed {
                turn_id: t2,
                error: "boom".to_owned(),
            },
        )
        .await
        .expect("s2 fail");
    assert_eq!(e8.seq, 4);
    assert_eq!(
        store
            .load_session(s2)
            .await
            .expect("load")
            .expect("exists")
            .summary
            .turn_status,
        TurnStatus::Failed
    );
}

async fn assert_delete_and_pagination<S: SessionStore>(store: &S, s2: &SessionId) {
    // Delete retains durable event history and advances this session's seq.
    let e9 = store.delete_session(s2).await.expect("delete s2");
    assert_eq!(e9.seq, 5);
    assert!(store.load_session(s2).await.expect("load").is_none());

    // Session-local pagination retains deleted session events.
    let page1 = store.list_events(s2, 0, 4).await.expect("page 1");
    assert_eq!(page1.high_water_seq, 5);
    assert!(page1.has_more);
    assert!(!page1.resync_required);
    assert_eq!(
        page1.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    let page2 = store.list_events(s2, 4, 10).await.expect("page 2");
    assert_eq!(page2.high_water_seq, 5);
    assert!(!page2.has_more);
    assert_eq!(
        page2.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![5]
    );

    let s1 = SessionId::new("contract-1").expect("s1");
    let s1_events = store.list_events(&s1, 0, 10).await.expect("s1 events");
    assert_eq!(
        s1_events.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert!(matches!(
        page2.events.last().map(|e| &e.event),
        Some(SessionEvent::SessionDeleted)
    ));
}

async fn assert_compaction_projection<S: SessionStore>(store: &S) {
    let s1 = SessionId::new("contract-1").expect("s1");
    let before = store
        .load_session(&s1)
        .await
        .expect("load")
        .expect("exists");
    assert!(before.compaction.is_none());
    assert_eq!(before.messages.len(), 2);

    let event = SessionEvent::ContextCompacted {
        summary: "Earlier turns summary".to_owned(),
        compacted_messages: 1,
        tokens_before: 1_500,
        tokens_after: 400,
    };
    let envelope = store
        .append_event(&s1, event.clone())
        .await
        .expect("append compaction event");
    assert_eq!(envelope.seq, 5);
    assert_eq!(envelope.event, event);

    let record = store
        .load_session(&s1)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(
        record.compaction,
        Some(CompactionRecord {
            summary: "Earlier turns summary".to_owned(),
            compacted_messages: 1,
            tokens_before: 1_500,
            tokens_after: 400,
        })
    );
    // Compaction never rewrites durable history.
    assert_eq!(record.messages, before.messages);
    assert_eq!(record.last_seq, 5);

    let events = store.list_events(&s1, 0, 20).await.expect("events");
    let last = events.events.last().expect("last event");
    assert_eq!(last.seq, 5);
    assert_eq!(last.event, event);
}

#[tokio::test]
async fn memory_store_satisfies_contract() {
    assert_store_contract(MemorySessionStore::new()).await;
}

#[tokio::test]
async fn sqlite_store_satisfies_contract() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("sessions.db");
    let store = SqliteSessionStore::open(&path)
        .await
        .expect("open sqlite store");
    assert_store_contract(store).await;
}

async fn assert_session_update_projection<S: SessionStore>(store: &S) {
    let id = SessionId::new("update-1").expect("session id");
    store
        .create_session(make_summary("update-1"))
        .await
        .expect("create session");
    let new_model = ModelRef::new(
        ProviderId::new("openai").expect("provider"),
        ModelId::new("gpt-other").expect("model"),
    );
    let preset = PresetId::new("minimal").expect("preset");
    let event = SessionEvent::SessionUpdated {
        title: Some("Updated title".to_owned()),
        status: SessionStatus::Archived,
        model: new_model.clone(),
        preset_id: preset.clone(),
        workspace_root: std::path::PathBuf::from("."),
        system_prompt_override: None,
    };
    let envelope = store
        .append_event(&id, event.clone())
        .await
        .expect("append session update");
    assert_eq!(envelope.seq, 2);

    let record = store
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.summary.title.as_deref(), Some("Updated title"));
    assert_eq!(record.summary.status, SessionStatus::Archived);
    assert_eq!(record.summary.model, new_model);
    assert_eq!(record.summary.preset_id, preset);
    let events = store.list_events(&id, 0, 10).await.expect("events");
    assert_eq!(events.events.last().map(|item| &item.event), Some(&event));

    let cleared = SessionEvent::SessionUpdated {
        title: None,
        status: SessionStatus::Active,
        model: new_model.clone(),
        preset_id: PresetId::default(),
        workspace_root: std::path::PathBuf::from("."),
        system_prompt_override: None,
    };
    store.append_event(&id, cleared).await.expect("clear title");
    let record = store
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.summary.title, None);
    assert_eq!(record.summary.status, SessionStatus::Active);
}

#[tokio::test]
async fn memory_store_persists_session_updates() {
    let store = MemorySessionStore::new();
    assert_session_update_projection(&store).await;
}

#[tokio::test]
async fn sqlite_store_persists_session_updates() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("updates.db");
    let store = SqliteSessionStore::open(&path).await.expect("open sqlite");
    assert_session_update_projection(&store).await;
}

async fn assert_list_ordering_and_pagination<S: SessionStore>(store: &S) {
    for (id, updated_ms) in [("a", 1_000_i64), ("b", 3_000), ("c", 2_000)] {
        let mut summary = make_summary(id);
        summary.created_at = Timestamp::from_millisecond(updated_ms).expect("timestamp");
        summary.updated_at = Timestamp::from_millisecond(updated_ms).expect("timestamp");
        store.create_session(summary).await.expect("create session");
    }
    let ordered: Vec<String> = store
        .list_sessions()
        .await
        .expect("list")
        .into_iter()
        .map(|summary| summary.id.as_str().to_owned())
        .collect();
    assert_eq!(ordered, vec!["b", "c", "a"]);
    let page: Vec<String> = store
        .list_sessions_page(1, Some(2))
        .await
        .expect("page")
        .into_iter()
        .map(|summary| summary.id.as_str().to_owned())
        .collect();
    assert_eq!(page, vec!["c", "a"]);
    assert_eq!(
        store
            .list_sessions_page(10, Some(2))
            .await
            .expect("out of range page")
            .len(),
        0
    );
}

#[tokio::test]
async fn memory_store_lists_sessions_by_updated_at_and_paginates() {
    let store = MemorySessionStore::new();
    assert_list_ordering_and_pagination(&store).await;
}

#[tokio::test]
async fn sqlite_store_lists_sessions_by_updated_at_and_paginates() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("ordering.db");
    let store = SqliteSessionStore::open(&path).await.expect("open sqlite");
    assert_list_ordering_and_pagination(&store).await;
}

#[tokio::test]
async fn sqlite_persists_across_restart_and_continues_seq() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("persist.db");
    let s1 = SessionId::new("persist-1").expect("s1");
    let t1 = TurnId::new("turn-1").expect("t1");

    {
        let store = SqliteSessionStore::open(&path).await.expect("open first");
        store
            .create_session(make_summary("persist-1"))
            .await
            .expect("create");
        store
            .append_event(
                &s1,
                SessionEvent::TurnStarted {
                    turn_id: t1.clone(),
                    user_message: Message::user("before restart"),
                },
            )
            .await
            .expect("start");
        store
            .append_event(
                &s1,
                SessionEvent::MessageAdded {
                    turn_id: t1.clone(),
                    message: Message::assistant(vec![ContentPart::Text("saved".to_owned())]),
                },
            )
            .await
            .expect("add");
        store
            .append_event(
                &s1,
                SessionEvent::TurnCompleted {
                    turn_id: t1,
                    outcome: TurnOutcome::Completed(TurnSummary {
                        final_text: "saved".to_owned(),
                        steps_executed: 1,
                        usage: TokenUsage::default(),
                    }),
                },
            )
            .await
            .expect("complete");
    }

    let reopened = SqliteSessionStore::open(&path).await.expect("reopen");
    let record = reopened
        .load_session(&s1)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.last_seq, 4);
    assert_eq!(record.messages.len(), 2);
    assert_eq!(record.messages[0].text(), "before restart");
    assert_eq!(record.messages[1].text(), "saved");

    let next = reopened
        .create_session(make_summary("persist-2"))
        .await
        .expect("create after reopen");
    assert_eq!(next.seq, 1);
}

#[tokio::test]
async fn sqlite_recovers_running_turns_as_failed_idempotently() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("recover.db");
    let s1 = SessionId::new("running-1").expect("s1");
    let t1 = TurnId::new("turn-crash").expect("t1");

    {
        let store = SqliteSessionStore::open(&path).await.expect("open first");
        store
            .create_session(make_summary("running-1"))
            .await
            .expect("create");
        store
            .append_event(
                &s1,
                SessionEvent::TurnStarted {
                    turn_id: t1.clone(),
                    user_message: Message::user("interrupted"),
                },
            )
            .await
            .expect("start");
    }

    // First reopen recovers the running turn via a durable TurnFailed event.
    let reopened = SqliteSessionStore::open(&path).await.expect("reopen #1");
    let record = reopened
        .load_session(&s1)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.summary.turn_status, TurnStatus::Failed);
    assert_eq!(record.last_seq, 3);
    let events = reopened.list_events(&s1, 0, 10).await.expect("events");
    assert_eq!(events.events.len(), 3);
    assert!(matches!(
        &events.events[2].event,
        SessionEvent::TurnFailed { turn_id, error }
            if turn_id == &t1 && error == "runtime restarted before turn completed"
    ));
    drop(reopened);

    // Second reopen is idempotent: no duplicate TurnFailed event.
    let reopened_again = SqliteSessionStore::open(&path).await.expect("reopen #2");
    let events_again = reopened_again
        .list_events(&s1, 0, 10)
        .await
        .expect("events again");
    assert_eq!(events_again.events.len(), 3);
}

#[tokio::test]
async fn sqlite_concurrent_appends_produce_unique_monotonic_seqs() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("concurrent.db");
    let store = Arc::new(SqliteSessionStore::open(&path).await.expect("open"));
    let s1 = SessionId::new("conc-1").expect("s1");
    store
        .create_session(make_summary("conc-1"))
        .await
        .expect("create");

    let mut handles = Vec::new();
    for i in 0..16 {
        let store = Arc::clone(&store);
        let s1 = s1.clone();
        handles.push(tokio::spawn(async move {
            let turn_id = TurnId::new(format!("turn-{i}")).expect("turn id");
            store
                .append_event(
                    &s1,
                    SessionEvent::MessageAdded {
                        turn_id,
                        message: Message::user(format!("msg-{i}")),
                    },
                )
                .await
                .expect("append")
                .seq
        }));
    }

    let mut seqs = Vec::new();
    for handle in handles {
        seqs.push(handle.await.expect("join"));
    }
    seqs.sort_unstable();
    let expected: Vec<u64> = (2..=17).collect();
    assert_eq!(seqs, expected);
}

#[tokio::test]
async fn sqlite_recovery_repairs_incomplete_tool_calls_before_turn_failed() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("recover-tool.db");
    let session_id = SessionId::new("crash-tool").expect("session id");
    let turn_id = TurnId::new("turn-crash-tool").expect("turn id");

    {
        let store = SqliteSessionStore::open(&path).await.expect("open first");
        store
            .create_session(make_summary("crash-tool"))
            .await
            .expect("create");
        store
            .append_event(
                &session_id,
                SessionEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    user_message: Message::user("read something"),
                },
            )
            .await
            .expect("start");
        store
            .append_event(
                &session_id,
                SessionEvent::MessageAdded {
                    turn_id: turn_id.clone(),
                    message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                        call_id: "call-1".to_owned(),
                        name: "read".to_owned(),
                        arguments: serde_json::json!({"file_path": "README.md"}),
                    })]),
                },
            )
            .await
            .expect("assistant tool call");
    }

    let reopened = SqliteSessionStore::open(&path).await.expect("reopen");
    let record = reopened
        .load_session(&session_id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.summary.turn_status, TurnStatus::Failed);
    assert_eq!(record.messages.len(), 3);
    assert!(matches!(
        &record.messages[2].parts[0],
        ContentPart::ToolResult {
            call_id,
            name,
            content,
            is_error: true,
        } if call_id == "call-1"
            && name == "read"
            && content == "Tool execution did not complete because the turn was cancelled or failed."
    ));
    assert!(
        harness_core::validate_sequence(&record.messages).is_ok(),
        "recovered history must be structurally valid"
    );

    let events = reopened
        .list_events(&session_id, 0, 10)
        .await
        .expect("events")
        .events;
    assert!(matches!(
        &events[events.len() - 2].event,
        SessionEvent::MessageAdded { .. }
    ));
    assert!(matches!(
        &events[events.len() - 1].event,
        SessionEvent::TurnFailed { turn_id: failed_id, .. } if failed_id == &turn_id
    ));
}

#[tokio::test]
async fn sqlite_migrates_v1_schema_and_persists_usage_across_restart() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("legacy-v1.db");
    let s1 = SessionId::new("legacy-1").expect("s1");

    // Seed an authentic v1 database without `usage_json`.
    {
        let conn = rusqlite::Connection::open(&path).expect("open raw v1");
        conn.execute_batch(LEGACY_V1_SEED).expect("seed v1");
    }

    {
        let store = SqliteSessionStore::open(&path).await.expect("migrate v1");
        let loaded = store
            .load_session(&s1)
            .await
            .expect("load migrated")
            .expect("exists");
        assert_eq!(loaded.summary.preset_id, PresetId::default());
        assert_eq!(loaded.usage.total, TokenUsage::default());
        assert!(loaded.usage.last_context.is_none());
        assert!(loaded.compaction.is_none());

        let t1 = TurnId::new("turn-1").expect("t1");
        let model_a = ModelRef::new(
            ProviderId::new("openai").expect("p"),
            ModelId::new("model-a").expect("m"),
        );
        let model_b = ModelRef::new(
            ProviderId::new("openai").expect("p"),
            ModelId::new("model-b").expect("m"),
        );

        store
            .append_event(
                &s1,
                SessionEvent::ModelUsageRecorded {
                    turn_id: t1.clone(),
                    model: model_a,
                    usage: TokenUsage {
                        prompt_tokens: 2_000,
                        completion_tokens: 300,
                        total_tokens: 2_300,
                        cached_tokens: 1_200,
                        cache_creation_tokens: 300,
                        reasoning_tokens: 50,
                    },
                },
            )
            .await
            .expect("usage 1");
        store
            .append_event(
                &s1,
                SessionEvent::ModelUsageRecorded {
                    turn_id: t1,
                    model: model_b.clone(),
                    usage: TokenUsage {
                        prompt_tokens: 8_000,
                        completion_tokens: 400,
                        total_tokens: 8_400,
                        cached_tokens: 6_000,
                        cache_creation_tokens: 200,
                        reasoning_tokens: 100,
                    },
                },
            )
            .await
            .expect("usage 2");
    }

    let reopened = SqliteSessionStore::open(&path).await.expect("reopen v2");
    let record = reopened
        .load_session(&s1)
        .await
        .expect("load v2")
        .expect("exists");
    assert_eq!(
        record.usage.total,
        TokenUsage {
            prompt_tokens: 10_000,
            completion_tokens: 700,
            total_tokens: 10_700,
            cached_tokens: 7_200,
            cache_creation_tokens: 500,
            reasoning_tokens: 150,
        }
    );
    let last = record.usage.last_context.expect("last context");
    assert_eq!(last.model.model_id.as_str(), "model-b");
    assert_eq!(
        last.usage,
        TokenUsage {
            prompt_tokens: 8_000,
            completion_tokens: 400,
            total_tokens: 8_400,
            cached_tokens: 6_000,
            cache_creation_tokens: 200,
            reasoning_tokens: 100,
        }
    );
}

#[tokio::test]
async fn sqlite_migrates_v2_schema_and_preserves_preset_ids_across_restart() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("legacy-v2.db");
    let legacy = SessionId::new("legacy-v2").expect("legacy id");
    let modern = SessionId::new("modern-v3").expect("modern id");

    // Seed an authentic v2 database: usage_json exists but preset_id does not,
    // and the stored session_created event predates preset_id.
    {
        let conn = rusqlite::Connection::open(&path).expect("open raw v2");
        conn.execute_batch(LEGACY_V2_SEED).expect("seed v2");
    }

    {
        let store = SqliteSessionStore::open(&path).await.expect("migrate v2");
        let loaded = store
            .load_session(&legacy)
            .await
            .expect("load migrated")
            .expect("legacy exists");
        assert_eq!(loaded.summary.preset_id, PresetId::default());
        assert_eq!(loaded.summary.title.as_deref(), Some("Old"));
        assert!(loaded.compaction.is_none());

        let legacy_events = store
            .list_events(&legacy, 0, 10)
            .await
            .expect("legacy events");
        assert_eq!(legacy_events.events.len(), 1);
        assert!(matches!(
            &legacy_events.events[0].event,
            SessionEvent::SessionCreated { preset_id, .. } if preset_id == &PresetId::default()
        ));

        let listed = store.list_sessions().await.expect("list migrated");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].preset_id, PresetId::default());

        store
            .create_session(make_summary_with_preset(
                "modern-v3",
                PresetId::new("minimal").expect("preset id"),
            ))
            .await
            .expect("create minimal session");
    }

    // Reopen to verify migrated data and new preset ids persist.
    let reopened = SqliteSessionStore::open(&path).await.expect("reopen v3");
    let legacy_record = reopened
        .load_session(&legacy)
        .await
        .expect("load legacy")
        .expect("legacy exists");
    assert_eq!(legacy_record.summary.preset_id, PresetId::default());
    let modern_record = reopened
        .load_session(&modern)
        .await
        .expect("load modern")
        .expect("modern exists");
    assert_eq!(modern_record.summary.preset_id.as_str(), "minimal");

    let modern_events = reopened
        .list_events(&modern, 0, 10)
        .await
        .expect("modern events");
    assert_eq!(modern_events.events.len(), 1);
    assert!(matches!(
        &modern_events.events[0].event,
        SessionEvent::SessionCreated { preset_id, .. } if preset_id.as_str() == "minimal"
    ));

    let conn = rusqlite::Connection::open(&path).expect("open raw migrated");
    let version: i64 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, 6);
}

#[tokio::test]
async fn sqlite_migrates_v3_schema_and_persists_compaction_across_restart() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("legacy-v3.db");
    let legacy = SessionId::new("legacy-v3").expect("legacy id");
    let compaction_event = SessionEvent::ContextCompacted {
        summary: "legacy compacted".to_owned(),
        compacted_messages: 1,
        tokens_before: 250,
        tokens_after: 80,
    };

    {
        let conn = rusqlite::Connection::open(&path).expect("open raw v3");
        conn.execute_batch(LEGACY_V3_SEED).expect("seed v3");
    }

    {
        let store = SqliteSessionStore::open(&path).await.expect("migrate v3");
        let loaded = store
            .load_session(&legacy)
            .await
            .expect("load migrated")
            .expect("legacy exists");
        assert_eq!(loaded.summary.preset_id.as_str(), "minimal");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text(), "legacy hello");
        assert!(loaded.compaction.is_none());

        let envelope = store
            .append_event(&legacy, compaction_event.clone())
            .await
            .expect("append compaction");
        assert_eq!(envelope.seq, 2);
        let applied = store
            .load_session(&legacy)
            .await
            .expect("load applied")
            .expect("legacy exists");
        assert_eq!(
            applied.messages.len(),
            1,
            "compaction must not alter durable messages"
        );
        assert_eq!(
            applied.compaction,
            Some(CompactionRecord {
                summary: "legacy compacted".to_owned(),
                compacted_messages: 1,
                tokens_before: 250,
                tokens_after: 80,
            })
        );
    }

    let reopened = SqliteSessionStore::open(&path).await.expect("reopen v4");
    let record = reopened
        .load_session(&legacy)
        .await
        .expect("load v4")
        .expect("legacy exists");
    assert_eq!(
        record.compaction.as_ref().map(|c| c.summary.as_str()),
        Some("legacy compacted")
    );
    assert_eq!(record.messages.len(), 1);
    let events = reopened.list_events(&legacy, 0, 10).await.expect("events");
    assert_eq!(events.events.len(), 2);
    assert_eq!(events.events[1].seq, 2);
    assert_eq!(events.events[1].event, compaction_event);

    let conn = rusqlite::Connection::open(&path).expect("open raw migrated");
    let version: i64 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, 6);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "authentic legacy schema fixture and migration assertions belong together"
)]
async fn sqlite_migrates_v4_global_seq_to_per_session_seq() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("legacy-v4.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open raw v4");
        conn.execute_batch(
            r#"
PRAGMA user_version = 4;
CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT,
    status TEXT NOT NULL,
    turn_status TEXT NOT NULL,
    active_turn_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    messages_json TEXT NOT NULL,
    usage_json TEXT,
    preset_id TEXT NOT NULL DEFAULT 'standard',
    compaction_json TEXT
);
CREATE TABLE session_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    created_at_ms INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    event_json TEXT NOT NULL
);
CREATE INDEX idx_session_events_session_seq ON session_events(session_id, seq);
INSERT INTO sessions (
    id, title, status, turn_status, active_turn_id, provider_id, model_id,
    created_at_ms, updated_at_ms, last_seq, messages_json, usage_json,
    preset_id, compaction_json
) VALUES
    ('a', 'A', 'active', 'idle', NULL, 'openai', 'gpt-4.1', 1000, 1000, 5, '[]', NULL, 'standard', NULL),
    ('b', 'B', 'active', 'idle', NULL, 'openai', 'gpt-4.1', 1000, 1000, 4, '[]', NULL, 'standard', NULL);
INSERT INTO session_events (session_id, turn_id, created_at_ms, event_type, event_json) VALUES
    ('a', NULL, 1000, 'session_created', '{"type":"session_created","provider_id":"openai","model_id":"gpt-4.1","preset_id":"standard","title":"A"}'),
    ('b', NULL, 1001, 'session_created', '{"type":"session_created","provider_id":"openai","model_id":"gpt-4.1","preset_id":"standard","title":"B"}'),
    ('a', NULL, 1002, 'message_added', '{"type":"message_added","turn_id":"turn-a","message":{"role":"user","parts":[{"type":"text","text":"a1"}]}}'),
    ('b', NULL, 1003, 'message_added', '{"type":"message_added","turn_id":"turn-b","message":{"role":"user","parts":[{"type":"text","text":"b1"}]}}'),
    ('a', NULL, 1004, 'message_added', '{"type":"message_added","turn_id":"turn-a","message":{"role":"user","parts":[{"type":"text","text":"a2"}]}}');
"#,
        )
        .expect("seed v4");
    }

    let store = SqliteSessionStore::open(&path).await.expect("migrate v4");
    let a = SessionId::new("a").expect("a");
    let b = SessionId::new("b").expect("b");
    let a_events = store.list_events(&a, 0, 10).await.expect("a events");
    assert_eq!(
        a_events.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(a_events.high_water_seq, 3);
    let b_events = store.list_events(&b, 0, 10).await.expect("b events");
    assert_eq!(
        b_events.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(b_events.high_water_seq, 2);
    assert_eq!(
        store
            .load_session(&a)
            .await
            .expect("load a")
            .expect("a")
            .last_seq,
        3
    );
    assert_eq!(
        store
            .load_session(&b)
            .await
            .expect("load b")
            .expect("b")
            .last_seq,
        2
    );
    let migrated_a = store
        .load_session(&a)
        .await
        .expect("load a")
        .expect("a exists");
    assert_eq!(
        migrated_a.summary.workspace_root,
        std::fs::canonicalize(".").expect("canonical cwd")
    );
    assert_eq!(migrated_a.summary.system_prompt_override, None);
    assert!(matches!(
        &a_events.events[0].event,
        SessionEvent::SessionCreated { workspace_root, .. } if workspace_root.as_path() == std::path::Path::new(".")
    ));

    let next = store
        .append_event(
            &a,
            SessionEvent::MessageAdded {
                turn_id: TurnId::new("turn-a").expect("turn id"),
                message: Message::user("a3"),
            },
        )
        .await
        .expect("append after migration");
    assert_eq!(next.seq, 4);
}
