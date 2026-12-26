//! Unit and HTTP integration smoke tests for the workbench server.

use super::driver::ModeRegistry;
use super::*;
use harness_kernel::{PluginConfigEntry, PluginId, ProfileDocument};
use harness_protocol::{now_unix_ms, CredentialInfo, CredentialSource, CredentialStore};
use harness_runtime::{boot_kernel, CREDENTIAL_PLUGIN_ID};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn workbench_http_and_runtime_hot_reconcile_smoke_test() {
    let tmp_state = std::env::temp_dir().join(format!("rustagent-wb-test-{}", now_unix_ms()));
    let mut profile = ProfileDocument::new();
    let mut cred_settings = toml::Table::new();
    cred_settings.insert(
        "path".into(),
        toml::Value::String(
            tmp_state
                .join(".credentials.toml")
                .to_string_lossy()
                .into_owned(),
        ),
    );
    profile.insert(
        PluginId::from_static(CREDENTIAL_PLUGIN_ID),
        PluginConfigEntry::with_settings(cred_settings),
    );
    let kernel = boot_kernel(profile.clone())
        .await
        .expect("boot kernel with local credential store");
    let app = build_router(kernel, profile, tmp_state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    assert_runtime_config_and_credentials(&client, &base, &tmp_state).await;

    let (created_id, del_status) = assert_session_lifecycle(&client, &base, &tmp_state).await;
    assert_eq!(del_status, reqwest::StatusCode::NO_CONTENT);
    assert!(!tmp_state.join(&created_id).exists());

    cancel.cancel();
    let _ = server_task.await;

    let _ = std::fs::remove_dir_all(tmp_state);
}

#[tokio::test]
async fn patch_runtime_config_isolates_provider_api_keys_even_on_colliding_refs() {
    let tmp_state = std::env::temp_dir().join(format!("rustagent-wb-cred-iso-{}", now_unix_ms()));
    let mut profile = ProfileDocument::new();
    let mut cred_settings = toml::Table::new();
    cred_settings.insert(
        "path".into(),
        toml::Value::String(
            tmp_state
                .join(".credentials.toml")
                .to_string_lossy()
                .into_owned(),
        ),
    );
    profile.insert(
        PluginId::from_static(CREDENTIAL_PLUGIN_ID),
        PluginConfigEntry::with_settings(cred_settings),
    );
    let kernel = boot_kernel(profile.clone())
        .await
        .expect("boot kernel with local credential store");
    let app = build_router(Arc::clone(&kernel), profile, tmp_state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    let patch_resp = client
        .patch(format!("{base}/api/runtime/config"))
        .json(&serde_json::json!({
            "defaultProvider": "wb2api",
            "providers": [
                {
                    "name": "wb2api",
                    "baseUrl": "https://api-a.example.com/v1",
                    "defaultModel": "model-a",
                    "apiKeyEnv": "provider.custom-llm.api_key",
                    "apiKey": "sk-alpha-1111111111111111AAAA",
                    "timeoutSecs": 120
                },
                {
                    "name": "zdh",
                    "baseUrl": "https://api-b.example.com/v1",
                    "defaultModel": "model-b",
                    "apiKeyEnv": "provider.custom-llm.api_key",
                    "apiKey": "sk-beta-2222222222222222BBBB",
                    "timeoutSecs": 120
                }
            ]
        }))
        .send()
        .await
        .expect("patch runtime config");
    let status = patch_resp.status();
    let body = patch_resp.text().await.expect("read body");
    assert!(status.is_success(), "patch failed ({status}): {body}");

    let patched: RuntimeConfigUpdateResponse =
        serde_json::from_str(&body).expect("decode response");
    assert_eq!(patched.config.providers.len(), 2);
    let p_a = &patched.config.providers[0];
    let p_b = &patched.config.providers[1];
    assert_ne!(
        p_a.api_key_env, p_b.api_key_env,
        "colliding apiKeyEnv must be split into distinct harness credential slots"
    );
    assert!(p_b.api_key_env.starts_with("harness.cred."));
    assert!(p_a.credential.configured);
    assert!(p_b.credential.configured);

    let store = kernel
        .root_scope()
        .resolve::<dyn CredentialStore>()
        .expect("credential store mounted");
    assert_eq!(
        store.resolve(&p_a.api_key_env).as_deref(),
        Some("sk-alpha-1111111111111111AAAA")
    );
    assert_eq!(
        store.resolve(&p_b.api_key_env).as_deref(),
        Some("sk-beta-2222222222222222BBBB")
    );

    let patch_toml = std::fs::read_to_string(tmp_state.join("profile.patch.toml"))
        .expect("profile.patch.toml exists");
    assert!(!patch_toml.contains("sk-alpha-1111111111111111AAAA"));
    assert!(!patch_toml.contains("sk-beta-2222222222222222BBBB"));

    cancel.cancel();
    let _ = server_task.await;
    let _ = std::fs::remove_dir_all(tmp_state);
}

#[test]
fn mode_registry_registers_default_and_custom_drivers_horizontally() {
    struct ResearchStubDriver;
    impl super::driver::SessionDriver for ResearchStubDriver {
        fn id(&self) -> &'static str {
            "research"
        }
        fn initial_message_tag(&self) -> &'static str {
            "深度调研"
        }
        fn on_create(
            &self,
            _ctx: WorkbenchContext,
            _session: SessionHandle,
            _url: String,
            _prompt: String,
            _defer_start: bool,
        ) {
        }
        fn on_start(
            &self,
            _ctx: WorkbenchContext,
            _session: SessionHandle,
            _attachments_notice: String,
        ) {
        }
        fn on_inbox(
            &self,
            _ctx: WorkbenchContext,
            _session: SessionHandle,
            _intent: SteerIntent,
            _raw_content: String,
            _effective_content: String,
            _attachments: Vec<UploadedFileItem>,
        ) {
        }
    }

    let mut registry = ModeRegistry::new();
    super::modes::register_default_modes(&mut registry);
    assert!(registry.get("chat").is_some());
    assert!(registry.get("solve").is_none());
    assert!(registry.get("research").is_none());

    registry.register(ResearchStubDriver);
    let custom = registry.get("research").expect("custom mode registered");
    assert_eq!(custom.initial_message_tag(), "深度调研");
}

#[test]
fn parse_discovered_models_extracts_deepseek_and_gateway_metadata() {
    let body = r#"{
        "object": "list",
        "data": [
            {
                "id": "deepseek-flash",
                "name": "DeepSeek-V4.1-Flash",
                "context_window": 1048576,
                "max_output_tokens": 393216,
                "input_modalities": ["text", "image"]
            },
            {
                "id": "cn:deepseek-v4.1-flash",
                "name": "DeepSeek-V4.1-Flash",
                "context_length": 1000000,
                "max_output_tokens": 128000,
                "modalities": { "input": ["text", "image"] },
                "supports_images": true
            },
            {
                "id": "cn:deepseek-v3-0324",
                "context_length": 96000,
                "max_output_tokens": 8192
            }
        ]
    }"#;

    let res = super::config::parse_discovered_models(
        "https://api.example.com/v1/models",
        reqwest::StatusCode::OK,
        body,
        None,
        true,
    )
    .expect("parse discovered models");

    assert_eq!(
        res.models,
        vec![
            "cn:deepseek-v3-0324".to_owned(),
            "cn:deepseek-v4.1-flash".to_owned(),
            "deepseek-flash".to_owned(),
        ]
    );
    let ds = res
        .details
        .iter()
        .find(|d| d.id == "deepseek-flash")
        .expect("deepseek-flash metadata");
    assert_eq!(ds.context_window, Some(1_048_576));
    assert_eq!(ds.max_output_tokens, Some(393_216));
    assert_eq!(
        ds.input_modalities,
        Some(vec!["text".to_owned(), "image".to_owned()])
    );

    let gw = res
        .details
        .iter()
        .find(|d| d.id == "cn:deepseek-v4.1-flash")
        .expect("gateway model metadata");
    assert_eq!(gw.context_window, Some(1_000_000));
    assert_eq!(gw.max_output_tokens, Some(128_000));
    assert_eq!(
        gw.input_modalities,
        Some(vec!["text".to_owned(), "image".to_owned()])
    );

    let plain = res
        .details
        .iter()
        .find(|d| d.id == "cn:deepseek-v3-0324")
        .expect("plain model metadata");
    assert_eq!(plain.context_window, Some(96_000));
    assert_eq!(plain.max_output_tokens, Some(8_192));
    assert_eq!(plain.input_modalities, None);
}

async fn assert_runtime_config_and_credentials(
    client: &reqwest::Client,
    base: &str,
    tmp_state: &std::path::Path,
) {
    let cfg: RuntimeConfigView = client
        .get(format!("{base}/api/runtime/config"))
        .send()
        .await
        .expect("get runtime config")
        .json()
        .await
        .expect("decode runtime config");
    assert_eq!(cfg.modes, vec!["chat".to_owned()]);
    assert!(cfg.dispatcher.max_iterations > 0);
    assert_eq!(cfg.kernel_slots.len(), 6);
    assert!(cfg
        .kernel_slots
        .iter()
        .any(|s| s.capability == "Orchestrator"));
    assert!(cfg
        .kernel_slots
        .iter()
        .any(|s| s.capability == "CredentialStore" && s.mounted));

    put_and_assert_test_credential(client, base).await;
    patch_and_assert_runtime_config(client, base, tmp_state).await;

    let del_cred: CredentialInfo = client
        .delete(format!("{base}/api/credentials/CUSTOM_TEST_API_KEY"))
        .send()
        .await
        .expect("delete credential")
        .json()
        .await
        .expect("decode deleted credential info");
    assert!(!del_cred.configured);
}

async fn patch_and_assert_runtime_config(
    client: &reqwest::Client,
    base: &str,
    tmp_state: &std::path::Path,
) {
    let patch_resp = client
        .patch(format!("{base}/api/runtime/config"))
        .json(&serde_json::json!({
            "dispatcher": {
                "bootstrapEnabled": false,
                "maxIterations": 16,
                "maxParallelExplores": 2,
                "bootstrapTimeoutSecs": 120,
                "reasonTimeoutSecs": 90,
                "exploreTimeoutSecs": 300
            },
            "defaultProvider": "custom-test",
            "providers": [
                {
                    "name": "custom-test",
                    "baseUrl": "https://api.example.com/v1",
                    "defaultModel": "test-model-1",
                    "models": ["test-model-1"],
                    "modelModalities": {
                        "test-model-1": ["text", "image"]
                    },
                    "modelLimits": {
                        "test-model-1": {
                            "contextWindow": 1_048_576,
                            "maxOutputTokens": 65_536
                        }
                    },
                    "apiKeyEnv": "CUSTOM_TEST_API_KEY",
                    "timeoutSecs": 90
                }
            ],
            "maxStepsPerTurn": 24,
            "pluginToggles": {
                "context.default": true
            }
        }))
        .send()
        .await
        .expect("patch runtime config");
    let patch_status = patch_resp.status();
    let patch_body = patch_resp.text().await.expect("read patch body");
    assert!(
        patch_status.is_success(),
        "patch runtime config failed ({patch_status}): {patch_body}"
    );
    let patched: RuntimeConfigUpdateResponse =
        serde_json::from_str(&patch_body).expect("decode patch response");
    assert_eq!(patched.config.dispatcher.max_iterations, 16);
    assert_eq!(patched.config.max_steps_per_turn, 24);
    assert_eq!(patched.config.default_provider, "custom-test");
    assert_eq!(patched.config.providers.len(), 1);
    assert_eq!(patched.config.providers[0].default_model, "test-model-1");
    assert_eq!(
        patched.config.providers[0]
            .model_modalities
            .get("test-model-1"),
        Some(&vec!["text".to_owned(), "image".to_owned()])
    );
    assert_eq!(
        patched.config.providers[0].model_limits.get("test-model-1"),
        Some(&ModelLimitsView {
            context_window: Some(1_048_576),
            max_output_tokens: Some(65_536),
        })
    );
    assert!(patched.config.providers[0].credential.configured);
    assert!(patched.added.iter().any(|p| p == "context.default"));

    let patch_toml = std::fs::read_to_string(tmp_state.join("profile.patch.toml"))
        .expect("profile.patch.toml should exist");
    assert!(patch_toml.contains(r#"default_model = "test-model-1""#));
    assert!(patch_toml.contains("model_modalities"));
    assert!(patch_toml.contains("model_limits"));
    assert!(patch_toml.contains("context_window = 1048576"));
    assert!(patch_toml.contains("max_output_tokens = 65536"));
    assert!(patch_toml.contains("image"));
    assert!(!patch_toml.contains("sk-proj-1234567890abcdef9876"));
}

async fn put_and_assert_test_credential(client: &reqwest::Client, base: &str) {
    let cred_info: CredentialInfo = client
        .put(format!("{base}/api/credentials/CUSTOM_TEST_API_KEY"))
        .json(&serde_json::json!({ "secret": "sk-proj-1234567890abcdef9876" }))
        .send()
        .await
        .expect("put credential")
        .json()
        .await
        .expect("decode credential info");
    assert!(cred_info.configured);
    assert_eq!(cred_info.source, CredentialSource::Store);
    assert!(cred_info
        .masked_preview
        .as_deref()
        .is_some_and(|p| p.contains("••••••") && !p.contains("1234567890abcdef")));
}

async fn assert_session_lifecycle(
    client: &reqwest::Client,
    base: &str,
    tmp_state: &std::path::Path,
) -> (String, reqwest::StatusCode) {
    let created: WorkbenchSession = client
        .post(format!("{base}/api/sessions"))
        .json(&serde_json::json!({
            "mode": "chat",
            "url": "https://api.staging.acme.dev/v2/checkout",
            "prompt": "diagnose 502",
            "deferStart": true
        }))
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("decode created");
    assert_eq!(created.mode, SessionMode::chat());
    assert!(tmp_state.join(&created.id).join("session.json").exists());

    let inbox_status = client
        .post(format!("{base}/api/sessions/{}/inbox", created.id))
        .json(&serde_json::json!({
            "intent": "hint",
            "content": "read-only check"
        }))
        .send()
        .await
        .expect("post inbox")
        .status();
    assert_eq!(inbox_status, reqwest::StatusCode::ACCEPTED);

    for action in ["pause", "resume", "stop"] {
        let status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": action }))
            .send()
            .await
            .expect("control session")
            .status();
        assert_eq!(status, reqwest::StatusCode::OK);
    }

    let sessions_after_stop: Vec<WorkbenchSession> = client
        .get(format!("{base}/api/sessions"))
        .send()
        .await
        .expect("list sessions after stop")
        .json()
        .await
        .expect("decode sessions after stop");
    let stopped_sess = sessions_after_stop
        .iter()
        .find(|s| s.id == created.id)
        .expect("stopped session should exist");
    assert_eq!(stopped_sess.status, SessionStatus::Stopped);
    assert!(tmp_state.join(&created.id).join("session.json").exists());

    let status = client
        .delete(format!("{base}/api/sessions/{}", created.id))
        .send()
        .await
        .expect("delete session")
        .status();
    (created.id, status)
}

#[test]
fn write_json_atomic_replaces_target_without_leaving_temp_files() {
    let dir = std::env::temp_dir().join(format!(
        "harness-atomic-json-{}",
        harness_protocol::SessionId::new()
    ));
    let target = dir.join("session.json");
    super::runtime::write_json_atomic(&target, &serde_json::json!({ "rev": 1 }))
        .expect("first atomic write");
    super::runtime::write_json_atomic(&target, &serde_json::json!({ "rev": 2, "ok": true }))
        .expect("second atomic write");

    let text = std::fs::read_to_string(&target).expect("read target");
    let parsed: serde_json::Value = serde_json::from_str(&text).expect("parse target");
    assert_eq!(parsed["rev"], 2);
    assert_eq!(parsed["ok"], true);

    let entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("read dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], "session.json");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_directory_routes_by_explicit_parent_session_id_without_crosstalk() {
    use std::sync::{Arc, RwLock};

    use harness_protocol::SessionId;

    let dir = std::env::temp_dir().join(format!("harness-dir-{}", SessionId::new()));
    let events = Arc::new(super::event_stream::EventStreamHub::new());
    let make_rt = |public_id: &str| {
        let sid = SessionId::new();
        let snap = WorkbenchSession {
            id: public_id.to_owned(),
            kernel_session_id: Some(sid),
            title: public_id.to_owned(),
            mode: SessionMode::chat(),
            status: SessionStatus::Running,
            url: String::new(),
            step: 0,
            progress: 0,
            context_pct: 0,
            updated_at: "00:00:00".to_owned(),
            messages: Vec::new(),
            board: BoardSnapshot {
                facts: Vec::new(),
                lanes: Vec::new(),
                intents: Vec::new(),
                origin: String::new(),
                goal: String::new(),
                revision: 0,
                intent_nodes: Vec::new(),
                hints: Vec::new(),
                completion: None,
            },
            plan: Vec::new(),
            jobs: Vec::new(),
            inbox: Vec::new(),
            audit: Vec::new(),
            uploads: Vec::new(),
            mode_state: serde_json::Value::Null,
            extra: std::collections::BTreeMap::new(),
        };
        Arc::new(super::runtime::SessionRuntime::new(
            sid,
            public_id.to_owned(),
            dir.join(public_id).join("session.json"),
            dir.join(public_id).join("workspace"),
            snap,
            Arc::clone(&events),
        ))
    };

    let rt_a = make_rt("sess-a");
    let rt_b = make_rt("sess-b");
    let state = super::runtime::AppState {
        kernel: Arc::new(harness_kernel::Kernel::new(
            harness_kernel::PluginCatalog::new(),
        )),
        profile: Arc::new(tokio::sync::RwLock::new(
            harness_kernel::ProfileDocument::new(),
        )),
        dispatcher_defaults: Arc::new(RwLock::new(DispatcherTunables::default())),
        state_dir: dir.clone(),
        directory: Arc::new(RwLock::new(super::runtime::SessionDirectory::default())),
        modes: ModeRegistry::new(),
        events,
        shutdown: CancellationToken::new(),
    };

    state.insert_session(Arc::clone(&rt_a));
    state.insert_session(Arc::clone(&rt_b));

    // Direct match by session_id
    assert_eq!(
        state
            .resolve_target_session(Some(rt_a.session_id), None)
            .map(|r| r.public_id.clone()),
        Some("sess-a".to_owned())
    );
    // Ephemeral worker without parent_session_id never falls back to another session
    assert!(state
        .resolve_target_session(Some(SessionId::new()), None)
        .is_none());
    // Concurrent ephemeral workers route cleanly via explicit parent_session_id
    let worker_a = SessionId::new();
    let worker_b = SessionId::new();
    assert_eq!(
        state
            .resolve_target_session(Some(worker_a), Some(rt_a.session_id))
            .map(|r| r.public_id.clone()),
        Some("sess-a".to_owned())
    );
    assert_eq!(
        state
            .resolve_target_session(Some(worker_b), Some(rt_b.session_id))
            .map(|r| r.public_id.clone()),
        Some("sess-b".to_owned())
    );

    let removed = state.remove_session("sess-b").expect("remove sess-b");
    assert_eq!(removed.public_id, "sess-b");
    assert!(state
        .resolve_target_session(Some(worker_b), Some(rt_b.session_id))
        .is_none());
    assert!(state
        .resolve_target_session(Some(rt_b.session_id), None)
        .is_none());
    assert_eq!(state.list_snapshots().len(), 1);
}

#[test]
fn load_persisted_sessions_preserves_original_session_id() {
    use harness_protocol::SessionId;

    let tmp_state = std::env::temp_dir().join(format!("harness-restore-id-{}", now_unix_ms()));
    let original_sid = SessionId::new();
    let public_id = original_sid.to_string();
    let sess_dir = tmp_state.join(&public_id);
    std::fs::create_dir_all(&sess_dir).expect("mkdir session dir");
    let snap = WorkbenchSession {
        id: public_id.clone(),
        kernel_session_id: Some(original_sid),
        title: "persist check".to_owned(),
        mode: SessionMode::chat(),
        status: SessionStatus::Running,
        url: String::new(),
        step: 1,
        progress: 50,
        context_pct: 10,
        updated_at: "00:00:00".to_owned(),
        messages: Vec::new(),
        board: BoardSnapshot::default(),
        plan: Vec::new(),
        jobs: Vec::new(),
        inbox: Vec::new(),
        audit: Vec::new(),
        uploads: Vec::new(),
        mode_state: serde_json::Value::Null,
        extra: std::collections::BTreeMap::new(),
    };
    super::runtime::SessionRuntime::persist_snapshot(&sess_dir.join("session.json"), &snap);

    let events = Arc::new(super::event_stream::EventStreamHub::new());
    let modes = ModeRegistry::new();
    let restored = super::runtime::load_persisted_sessions(&tmp_state, &modes, &events);
    let rt = restored.get(&public_id).expect("restored session");
    assert_eq!(rt.session_id, original_sid);
    assert_eq!(rt.read_snapshot().kernel_session_id, Some(original_sid));
    assert_eq!(rt.read_snapshot().status, SessionStatus::Paused);

    let _ = std::fs::remove_dir_all(tmp_state);
}

#[test]
fn session_status_and_role_enums_preserve_snake_case_wire_format() {
    assert_eq!(
        serde_json::to_string(&ChatRole::User).expect("serialize ChatRole::User"),
        r#""user""#
    );
    assert_eq!(
        serde_json::to_string(&ChatRole::Assistant).expect("serialize ChatRole::Assistant"),
        r#""assistant""#
    );

    assert_eq!(
        serde_json::to_string(&ToolCallStatus::Running).expect("serialize ToolCallStatus::Running"),
        r#""running""#
    );
    assert_eq!(
        serde_json::to_string(&ToolCallStatus::Done).expect("serialize ToolCallStatus::Done"),
        r#""done""#
    );
    assert_eq!(
        serde_json::to_string(&ToolCallStatus::Error).expect("serialize ToolCallStatus::Error"),
        r#""error""#
    );

    assert_eq!(FactStatusView::default(), FactStatusView::Active);
    assert_eq!(
        serde_json::to_string(&FactStatusView::Active).expect("serialize FactStatusView::Active"),
        r#""active""#
    );
    assert_eq!(
        serde_json::to_string(&FactStatusView::Retired).expect("serialize FactStatusView::Retired"),
        r#""retired""#
    );

    assert_eq!(
        serde_json::to_string(&IntentStatusView::Open).expect("serialize IntentStatusView::Open"),
        r#""open""#
    );
    assert_eq!(
        serde_json::to_string(&IntentStatusView::Claimed)
            .expect("serialize IntentStatusView::Claimed"),
        r#""claimed""#
    );
    assert_eq!(
        serde_json::to_string(&IntentStatusView::Concluded)
            .expect("serialize IntentStatusView::Concluded"),
        r#""concluded""#
    );
    assert_eq!(
        serde_json::to_string(&IntentStatusView::Abandoned)
            .expect("serialize IntentStatusView::Abandoned"),
        r#""abandoned""#
    );

    assert_eq!(
        serde_json::to_string(&LaneStatus::Ready).expect("serialize LaneStatus::Ready"),
        r#""ready""#
    );
    assert_eq!(
        serde_json::to_string(&LaneStatus::Running).expect("serialize LaneStatus::Running"),
        r#""running""#
    );
    assert_eq!(
        serde_json::to_string(&LaneStatus::Waiting).expect("serialize LaneStatus::Waiting"),
        r#""waiting""#
    );
    assert_eq!(
        serde_json::to_string(&LaneStatus::Done).expect("serialize LaneStatus::Done"),
        r#""done""#
    );

    assert_eq!(
        serde_json::to_string(&PlanStepStatus::Done).expect("serialize PlanStepStatus::Done"),
        r#""done""#
    );
    assert_eq!(
        serde_json::to_string(&PlanStepStatus::InProgress)
            .expect("serialize PlanStepStatus::InProgress"),
        r#""in_progress""#
    );
    assert_eq!(
        serde_json::to_string(&PlanStepStatus::Pending).expect("serialize PlanStepStatus::Pending"),
        r#""pending""#
    );

    assert_eq!(
        serde_json::to_string(&JobItemStatus::Running).expect("serialize JobItemStatus::Running"),
        r#""running""#
    );
    assert_eq!(
        serde_json::to_string(&JobItemStatus::Done).expect("serialize JobItemStatus::Done"),
        r#""done""#
    );
    assert_eq!(
        serde_json::to_string(&JobItemStatus::Failed).expect("serialize JobItemStatus::Failed"),
        r#""failed""#
    );

    let fact: FactItem = serde_json::from_str(r#"{"key":"f1","val":"v","source":"s"}"#)
        .expect("deserialize FactItem with default status");
    assert_eq!(fact.status, FactStatusView::Active);
}

#[test]
fn cors_allowlist_permits_bind_port_dev_ports_and_configured_origins_only() {
    let extra = vec!["https://workbench.example.com".to_owned()];
    for allowed in [
        "http://localhost:5173",
        "http://localhost:5174",
        "http://127.0.0.1:8787",
        "http://[::1]:8787",
        "https://workbench.example.com",
        "https://workbench.example.com/",
    ] {
        let header = HeaderValue::from_str(allowed).expect("valid header value");
        assert!(
            is_allowed_origin(&header, 8787, &extra),
            "expected origin to be allowed: {allowed}"
        );
    }

    for denied in [
        "https://evil.example.com",
        "http://localhost.evil.com",
        "http://127.0.0.1:9999",
        "http://[::1]:9999/",
        "http://localhost:8080",
        "http://localhost",
        "http://127.0.0.1",
        "http://127.0.0.1:8787/path",
        "http://localhost:",
        "http://localhost:abc",
        "https://localhost:5173",
    ] {
        let header = HeaderValue::from_str(denied).expect("valid header value");
        assert!(
            !is_allowed_origin(&header, 8787, &extra),
            "expected origin to be denied: {denied}"
        );
    }
}

#[tokio::test]
async fn global_sse_replays_after_seq_and_signals_resync_on_stale_cursor() {
    let tmp_state = std::env::temp_dir().join(format!("rustagent-wb-sse-{}", now_unix_ms()));
    let profile = ProfileDocument::new();
    let kernel = boot_kernel(profile.clone())
        .await
        .expect("boot kernel for sse test");
    let app = build_router(kernel, profile, tmp_state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    let created: WorkbenchSession = client
        .post(format!("{base}/api/sessions"))
        .json(&serde_json::json!({
            "mode": "chat",
            "prompt": "sse replay check",
            "deferStart": true
        }))
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("decode created session");

    let inbox_status = client
        .post(format!("{base}/api/sessions/{}/inbox", created.id))
        .json(&serde_json::json!({
            "intent": "hint",
            "content": "verify replay"
        }))
        .send()
        .await
        .expect("post inbox")
        .status();
    assert_eq!(inbox_status, reqwest::StatusCode::ACCEPTED);

    // 1) Replay from cursor 0: must deliver sequenced inbox.ack + audit.event followed by ready.
    let mut replay_resp = client
        .get(format!("{base}/api/events?after_seq=0"))
        .send()
        .await
        .expect("connect /api/events?after_seq=0");
    assert_eq!(replay_resp.status(), reqwest::StatusCode::OK);
    let mut replay_buf = String::new();
    while !replay_buf.contains("event: ready") {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(3), replay_resp.chunk())
            .await
            .expect("timed out reading replay sse")
            .expect("read replay sse chunk")
            .expect("replay sse closed early");
        replay_buf.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(
        replay_buf.contains("id: 1"),
        "expected sequenced event id: 1, got:\n{replay_buf}"
    );
    assert!(
        replay_buf.contains("inbox.ack"),
        "expected replayed inbox.ack event, got:\n{replay_buf}"
    );
    drop(replay_resp);

    // 2) Cursor ahead of server seq (simulated server restart): must emit event: resync.
    let mut resync_resp = client
        .get(format!("{base}/api/events?after_seq=999999"))
        .send()
        .await
        .expect("connect /api/events?after_seq=999999");
    assert_eq!(resync_resp.status(), reqwest::StatusCode::OK);
    let mut resync_buf = String::new();
    while !resync_buf.contains("event: resync") {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(3), resync_resp.chunk())
            .await
            .expect("timed out reading resync sse")
            .expect("read resync sse chunk")
            .expect("resync sse closed early");
        resync_buf.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(
        resync_buf.contains("server_restarted"),
        "expected server_restarted resync reason, got:\n{resync_buf}"
    );
    drop(resync_resp);

    cancel.cancel();
    let _ = server_task.await;
    let _ = std::fs::remove_dir_all(tmp_state);
}

#[tokio::test]
async fn sse_stream_terminates_promptly_on_shutdown_cancel() {
    let tmp_state = std::env::temp_dir().join(format!("rustagent-wb-sse-stop-{}", now_unix_ms()));
    let profile = ProfileDocument::new();
    let kernel = boot_kernel(profile.clone())
        .await
        .expect("boot kernel for sse shutdown test");
    let cancel = CancellationToken::new();
    let app = WorkbenchBuilder::new(
        kernel,
        ServerConfig {
            bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            profile,
            state_dir: tmp_state.clone(),
            static_dir: None,
            api_token: None,
        },
    )
    .build_router_with_cancel(cancel.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let shutdown = cancel.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
    });

    let client = reqwest::Client::new();
    let mut resp = client
        .get(format!("http://{addr}/api/events"))
        .send()
        .await
        .expect("connect sse");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), resp.chunk())
        .await
        .expect("timed out reading ready event")
        .expect("read ready chunk")
        .expect("ready chunk present");

    cancel.cancel();
    let drain = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Ok(Some(_)) = resp.chunk().await {}
    })
    .await;
    assert!(drain.is_ok(), "SSE stream must close promptly on shutdown");
    let server_done = tokio::time::timeout(std::time::Duration::from_secs(2), server_task).await;
    assert!(
        server_done.is_ok(),
        "server graceful shutdown must finish promptly"
    );
    let _ = std::fs::remove_dir_all(tmp_state);
}

#[tokio::test]
async fn api_token_middleware_protects_routes_and_non_loopback_bind_requires_token() {
    let tmp_state = std::env::temp_dir().join(format!("rustagent-wb-auth-{}", now_unix_ms()));
    let profile = ProfileDocument::new();
    let kernel = boot_kernel(profile.clone())
        .await
        .expect("boot kernel for auth test");

    // Non-loopback bind without api_token must fail closed.
    let err = WorkbenchBuilder::new(
        Arc::clone(&kernel),
        ServerConfig {
            bind: std::net::SocketAddr::from(([0, 0, 0, 0], 0)),
            profile: profile.clone(),
            state_dir: tmp_state.clone(),
            static_dir: None,
            api_token: None,
        },
    )
    .serve(CancellationToken::new())
    .await
    .expect_err("non-loopback bind without token must fail");
    assert!(err.to_string().contains("HARNESS_API_TOKEN"));

    // Protected router rejects missing/wrong tokens and accepts Bearer token.
    let cancel = CancellationToken::new();
    let app = WorkbenchBuilder::new(
        kernel,
        ServerConfig {
            bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            profile,
            state_dir: tmp_state.clone(),
            static_dir: None,
            api_token: Some("secret-test-token".to_owned()),
        },
    )
    .build_router_with_cancel(cancel.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let shutdown = cancel.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
    });

    let client = reqwest::Client::new();
    let url = format!("http://{addr}/api/sessions");
    assert_eq!(
        client.get(&url).send().await.expect("no token").status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&url)
            .bearer_auth("wrong-token")
            .send()
            .await
            .expect("wrong token")
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&url)
            .bearer_auth("secret-test-token")
            .send()
            .await
            .expect("valid token")
            .status(),
        reqwest::StatusCode::OK
    );

    cancel.cancel();
    let _ = server_task.await;
    let _ = std::fs::remove_dir_all(tmp_state);
}

fn blank_session_snapshot(
    id: &str,
    kernel_session_id: harness_protocol::SessionId,
    mode: SessionMode,
) -> WorkbenchSession {
    WorkbenchSession {
        id: id.to_owned(),
        kernel_session_id: Some(kernel_session_id),
        title: id.to_owned(),
        mode,
        status: SessionStatus::Running,
        url: String::new(),
        step: 0,
        progress: 0,
        context_pct: 0,
        updated_at: "00:00:00".to_owned(),
        messages: Vec::new(),
        board: BoardSnapshot::default(),
        plan: Vec::new(),
        jobs: Vec::new(),
        inbox: Vec::new(),
        audit: Vec::new(),
        uploads: Vec::new(),
        mode_state: serde_json::Value::Null,
        extra: std::collections::BTreeMap::new(),
    }
}

fn user_message_envelope(
    session_id: harness_protocol::SessionId,
    parent_id: Option<harness_protocol::EventId>,
    seq: u64,
    text: &str,
) -> harness_protocol::EventEnvelope {
    harness_protocol::EventEnvelope {
        event_id: harness_protocol::EventId::new(),
        parent_id,
        seq,
        timestamp_ms: now_unix_ms(),
        session_id: Some(session_id),
        parent_session_id: None,
        agent_id: None,
        scope_id: harness_kernel::ScopeId::new(1),
        payload: harness_protocol::HarnessEvent::MessageRecorded {
            turn_id: harness_protocol::TurnId::new(),
            step_id: None,
            message: harness_protocol::ChatMessage::user(text),
        },
    }
}

#[tokio::test]
async fn restarted_chat_session_reads_and_appends_original_event_log() {
    use harness_protocol::{EventLogStore, HarnessEvent, SessionId};

    let tmp_state =
        std::env::temp_dir().join(format!("rustagent-wb-restart-log-{}", now_unix_ms()));
    let sessions_dir = tmp_state.join("sessions");
    let mut profile = ProfileDocument::new();
    let mut jsonl_settings = toml::Table::new();
    jsonl_settings.insert(
        "data_dir".into(),
        toml::Value::String(sessions_dir.to_string_lossy().into_owned()),
    );
    profile.insert(
        PluginId::from_static("storage.jsonl"),
        PluginConfigEntry::with_settings(jsonl_settings),
    );
    let kernel = boot_kernel(profile)
        .await
        .expect("boot kernel with storage.jsonl");
    let store = kernel
        .root_scope()
        .require::<dyn EventLogStore>()
        .expect("resolve EventLogStore");
    let original_sid = SessionId::new();
    let public_id = original_sid.to_string();

    store
        .append(&user_message_envelope(
            original_sid,
            None,
            1,
            "remember this token: ALPHA-42",
        ))
        .await
        .expect("append prior message");

    let sess_dir = tmp_state.join(&public_id);
    std::fs::create_dir_all(&sess_dir).expect("mkdir session dir");
    let snap = blank_session_snapshot(&public_id, original_sid, SessionMode::chat());
    super::runtime::SessionRuntime::persist_snapshot(&sess_dir.join("session.json"), &snap);

    let events = Arc::new(super::event_stream::EventStreamHub::new());
    let modes = ModeRegistry::new();
    let restored = super::runtime::load_persisted_sessions(&tmp_state, &modes, &events);
    let rt = restored.get(&public_id).expect("restored runtime");
    assert_eq!(rt.session_id, original_sid);

    let history = store
        .read_session(rt.session_id)
        .await
        .expect("read restored session log");
    assert_eq!(history.len(), 1);
    assert!(matches!(
        &history[0].payload,
        HarnessEvent::MessageRecorded { message, .. }
            if message.content.contains("ALPHA-42")
    ));

    store
        .append(&user_message_envelope(
            rt.session_id,
            Some(history[0].event_id),
            2,
            "follow-up after restart",
        ))
        .await
        .expect("append follow-up message");
    assert_eq!(
        store
            .read_session(original_sid)
            .await
            .expect("read updated session log")
            .len(),
        2
    );

    let _ = std::fs::remove_dir_all(tmp_state);
}

#[tokio::test]
async fn concurrent_solve_sessions_do_not_cross_deliver_worker_events() {
    use std::sync::{Arc, RwLock};

    use harness_protocol::{
        EventEnvelope, EventId, HarnessEvent, ModelDelta, SessionId, StepId, TurnId,
    };

    let dir = std::env::temp_dir().join(format!("harness-concurrent-solve-{}", SessionId::new()));
    let events = Arc::new(super::event_stream::EventStreamHub::new());
    let kernel = Arc::new(harness_kernel::Kernel::new(
        harness_kernel::PluginCatalog::new(),
    ));
    let make_rt = |public_id: &str| {
        let sid = SessionId::new();
        let snap = blank_session_snapshot(public_id, sid, SessionMode::custom("solve"));
        Arc::new(super::runtime::SessionRuntime::new(
            sid,
            public_id.to_owned(),
            dir.join(public_id).join("session.json"),
            dir.join(public_id).join("workspace"),
            snap,
            Arc::clone(&events),
        ))
    };

    let rt_a = make_rt("solve-a");
    let rt_b = make_rt("solve-b");
    let state = super::runtime::AppState {
        kernel: Arc::clone(&kernel),
        profile: Arc::new(tokio::sync::RwLock::new(
            harness_kernel::ProfileDocument::new(),
        )),
        dispatcher_defaults: Arc::new(RwLock::new(DispatcherTunables::default())),
        state_dir: dir.clone(),
        directory: Arc::new(RwLock::new(super::runtime::SessionDirectory::default())),
        modes: ModeRegistry::new(),
        events: Arc::clone(&events),
        shutdown: CancellationToken::new(),
    };
    state.insert_session(Arc::clone(&rt_a));
    state.insert_session(Arc::clone(&rt_b));
    super::event_bus::spawn_event_bus_bridge(state);

    let bus = kernel.root_scope().bus();
    for (parent, text) in [
        (rt_a.session_id, "ONLY_FOR_A"),
        (rt_b.session_id, "ONLY_FOR_B"),
    ] {
        bus.publish(EventEnvelope {
            event_id: EventId::new(),
            parent_id: None,
            seq: 1,
            timestamp_ms: now_unix_ms(),
            session_id: Some(SessionId::new()),
            parent_session_id: Some(parent),
            agent_id: None,
            scope_id: kernel.root_scope().id(),
            payload: HarnessEvent::ModelDelta {
                turn_id: TurnId::new(),
                step_id: StepId::new(),
                delta: ModelDelta::ContentText {
                    text: text.to_owned(),
                },
            },
        });
    }

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    let first_text: String = rt_a
        .read_snapshot()
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    let second_text: String = rt_b
        .read_snapshot()
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert!(first_text.contains("ONLY_FOR_A"), "got: {first_text}");
    assert!(!first_text.contains("ONLY_FOR_B"), "got: {first_text}");
    assert!(second_text.contains("ONLY_FOR_B"), "got: {second_text}");
    assert!(!second_text.contains("ONLY_FOR_A"), "got: {second_text}");

    let _ = std::fs::remove_dir_all(dir);
}
