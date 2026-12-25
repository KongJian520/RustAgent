//! Unit and HTTP integration smoke tests for the workbench server.

use super::driver::ModeRegistry;
use super::modes::solve::{extract_candidate_flags, summarize_solve_report};
use super::*;
use crate::boot_kernel;
use harness_kernel::{PluginConfigEntry, PluginId, ProfileDocument};
use harness_orch_blackboard::{Board, RunReport, StopReason};
use harness_protocol::{CredentialInfo, CredentialSource, CredentialStore, now_unix_ms};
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
            PluginId::from_static(crate::CREDENTIAL_PLUGIN_ID),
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

        // 1. Inspect runtime config and hot-reconcile plugin + dispatcher tunables
        let cfg: RuntimeConfigView = client
            .get(format!("{base}/api/runtime/config"))
            .send()
            .await
            .expect("get runtime config")
            .json()
            .await
            .expect("decode runtime config");
        assert!(cfg.dispatcher.max_iterations > 0);
        assert_eq!(cfg.kernel_slots.len(), 6);
        assert!(cfg.kernel_slots.iter().any(|s| s.capability == "Orchestrator"));
        assert!(cfg.kernel_slots.iter().any(|s| s.capability == "CredentialStore" && s.mounted));

        // Write-only credential store PUT / DELETE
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
        assert!(
            cred_info
                .masked_preview
                .as_deref()
                .is_some_and(|p| p.contains("••••••") && !p.contains("1234567890abcdef"))
        );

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
        assert!(patched.config.providers[0].credential.configured);
        assert!(patched.added.iter().any(|p| p == "context.default"));

        // Verify profile.patch.toml was persisted without any plaintext secret
        let patch_toml = std::fs::read_to_string(tmp_state.join("profile.patch.toml"))
            .expect("profile.patch.toml should exist");
        assert!(patch_toml.contains(r#"default_model = "test-model-1""#));
        assert!(patch_toml.contains("model_modalities"));
        assert!(patch_toml.contains("image"));
        assert!(!patch_toml.contains("sk-proj-1234567890abcdef9876"));

        let del_cred: CredentialInfo = client
            .delete(format!("{base}/api/credentials/CUSTOM_TEST_API_KEY"))
            .send()
            .await
            .expect("delete credential")
            .json()
            .await
            .expect("decode deleted credential info");
        assert!(!del_cred.configured);

        // 2. Session lifecycle (create -> inbox -> clear-wait -> pause -> resume)
        let created: WorkbenchSession = client
            .post(format!("{base}/api/sessions"))
            .json(&serde_json::json!({
                "mode": "solve",
                "url": "https://api.staging.acme.dev/v2/checkout",
                "prompt": "diagnose 502"
            }))
            .send()
            .await
            .expect("create session")
            .json()
            .await
            .expect("decode created");
        assert_eq!(created.mode, SessionMode::Solve);
        assert!(tmp_state.join(&created.id).join("board.json").exists());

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

        let pause_status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": "pause" }))
            .send()
            .await
            .expect("pause session")
            .status();
        assert_eq!(pause_status, reqwest::StatusCode::OK);

        let resume_status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": "resume" }))
            .send()
            .await
            .expect("resume session")
            .status();
        assert_eq!(resume_status, reqwest::StatusCode::OK);

        let stop_status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": "stop" }))
            .send()
            .await
            .expect("stop session")
            .status();
        assert_eq!(stop_status, reqwest::StatusCode::OK);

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

        let del_status = client
            .delete(format!("{base}/api/sessions/{}", created.id))
            .send()
            .await
            .expect("delete session")
            .status();
        assert_eq!(del_status, reqwest::StatusCode::NO_CONTENT);
        assert!(!tmp_state.join(&created.id).exists());

        cancel.cancel();
        let _ = server_task.await;

        let _ = std::fs::remove_dir_all(tmp_state);
    }

    #[test]
    fn extract_candidate_flags_filters_placeholders_and_detects_ctf_formats() {
        let sample = "ignore flag{test} and json {foo:bar} but catch flag{real_ch1mera_1234} and DASCTF{s3cond_fl4g!} and picoCTF{alpha_beta}";
        let found = extract_candidate_flags(sample);
        assert_eq!(
            found,
            vec![
                "flag{real_ch1mera_1234}".to_owned(),
                "DASCTF{s3cond_fl4g!}".to_owned(),
                "picoCTF{alpha_beta}".to_owned(),
            ]
        );
    }

    #[test]
    fn summarize_solve_report_surfaces_model_errors_instead_of_false_done() {
        use harness_orch_blackboard::{TaskKind, TaskRecord};

        let board = Board::new("sess-err", "origin", "goal");
        let err_msg = "provider request failed: HTTP 503 Service Unavailable: no_healthy_account";
        let report = RunReport {
            board,
            tasks: vec![
                TaskRecord {
                    kind: TaskKind::Bootstrap,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 120,
                },
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 140,
                },
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 160,
                },
            ],
            stop_reason: StopReason::NoProgress,
            elapsed_ms: 3420,
        };

        let outcome = summarize_solve_report(&report);
        assert_eq!(outcome.status, SessionStatus::Error);
        assert_eq!(outcome.progress, 0);
        assert_eq!(outcome.message_tag.as_deref(), Some("错误"));
        assert_eq!(outcome.audit_event, "SolveError");
        assert!(outcome.summary_text.contains("HTTP 503 Service Unavailable"));
        assert!(outcome.summary_text.contains("(×3)"));
        assert!(outcome.audit_detail.contains("HTTP 503 Service Unavailable"));
    }

    #[test]
    fn summarize_solve_report_distinguishes_completed_and_paused_stops() {
        use harness_orch_blackboard::{TaskKind, TaskRecord};

        let mut done_board = Board::new("sess-ok", "origin", "goal");
        done_board
            .complete(vec!["f1".into()], "Found flag{ok_1234}", "worker")
            .expect("complete board");
        let done_report = RunReport {
            board: done_board,
            tasks: vec![TaskRecord {
                kind: TaskKind::Bootstrap,
                intent_id: None,
                ok: true,
                error: None,
                raw_output: None,
                elapsed_ms: 200,
            }],
            stop_reason: StopReason::Completed,
            elapsed_ms: 200,
        };
        let done_outcome = summarize_solve_report(&done_report);
        assert_eq!(done_outcome.status, SessionStatus::Done);
        assert_eq!(done_outcome.progress, 100);
        assert_eq!(done_outcome.audit_event, "SolveFinished");
        assert_eq!(done_outcome.summary_text, "Found flag{ok_1234}");

        let paused_board = Board::new("sess-paused", "origin", "goal");
        let paused_report = RunReport {
            board: paused_board,
            tasks: vec![TaskRecord {
                kind: TaskKind::Reason,
                intent_id: None,
                ok: true,
                error: None,
                raw_output: None,
                elapsed_ms: 150,
            }],
            stop_reason: StopReason::MaxIterations,
            elapsed_ms: 150,
        };
        let paused_outcome = summarize_solve_report(&paused_report);
        assert_eq!(paused_outcome.status, SessionStatus::Paused);
        assert_eq!(paused_outcome.progress, 0);
        assert_eq!(paused_outcome.message_tag.as_deref(), Some("未收敛"));
        assert_eq!(paused_outcome.audit_event, "SolveStopped");
    }

    #[tokio::test]
    async fn patch_runtime_config_isolates_provider_api_keys_even_on_colliding_refs() {
        let tmp_state =
            std::env::temp_dir().join(format!("rustagent-wb-cred-iso-{}", now_unix_ms()));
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
            PluginId::from_static(crate::CREDENTIAL_PLUGIN_ID),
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
                _state: super::runtime::AppState,
                _rt: std::sync::Arc<super::runtime::SessionRuntime>,
                _url: String,
                _prompt: String,
                _defer_start: bool,
            ) {
            }
            fn on_start(
                &self,
                _state: super::runtime::AppState,
                _rt: std::sync::Arc<super::runtime::SessionRuntime>,
                _attachments_notice: String,
            ) {
            }
            fn on_inbox(
                &self,
                _state: super::runtime::AppState,
                _rt: std::sync::Arc<super::runtime::SessionRuntime>,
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
        assert!(registry.get("solve").is_some());
        assert!(registry.get("research").is_none());

        registry.register(ResearchStubDriver);
        let custom = registry.get("research").expect("custom mode registered");
        assert_eq!(custom.initial_message_tag(), "深度调研");
    }
