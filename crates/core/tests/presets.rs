use std::fs;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::stream;
use harness_core::presets::{
    MINIMAL_PRESET_ID, MINIMAL_SYSTEM_PROMPT, PresetDraft, PresetError, PresetRegistry,
    STANDARD_PRESET_ID, available_tools,
};
use harness_core::{
    Agent, AgentContext, AgentInput, ChatModel, ContentPart, FinishReason, Message, ModelError,
    ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream, ModelStreamEvent,
    PresetId, ProviderId, ReActExecutor, Role, TokenUsage, ToolRegistry, TurnScope,
};
use tempfile::tempdir;

#[derive(Debug, Clone)]
struct CapturedRequest {
    system: Option<String>,
    tools: Vec<String>,
}

#[derive(Default)]
struct RecordingModel {
    requests: Mutex<Vec<CapturedRequest>>,
}

impl RecordingModel {
    fn captured(&self) -> Vec<CapturedRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

#[async_trait]
impl ChatModel for RecordingModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().expect("lock").push(CapturedRequest {
            system: request.system,
            tools: request.tools.into_iter().map(|spec| spec.name).collect(),
        });
        Ok(simple_stream("ok"))
    }
}

fn simple_stream(text: &str) -> ModelStream {
    let text = text.to_owned();
    let response = ModelResponse {
        message: Message {
            role: Role::Assistant,
            parts: vec![ContentPart::Text(text.clone())],
            provider_meta: None,
            usage: None,
            turn_id: None,
        },
        usage: Some(TokenUsage {
            prompt_tokens: 1,
            completion_tokens: 1,
            total_tokens: 2,
            ..TokenUsage::default()
        }),
        finish_reason: Some(FinishReason::Completed),
    };
    Box::pin(stream::iter(vec![
        Ok(ModelStreamEvent::TextDelta(text)),
        Ok(ModelStreamEvent::End(response)),
    ]))
}

fn model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("openai").expect("provider id"),
        ModelId::new("gpt-test").expect("model id"),
    )
}

fn registry_for(model: Arc<RecordingModel>) -> PresetRegistry {
    let chat_model: Arc<dyn ChatModel> = model;
    PresetRegistry::new(
        chat_model,
        ModelOptions::default(),
        Some("Configured prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    )
}

fn draft(id: &str, name: &str) -> PresetDraft {
    PresetDraft {
        id: id.to_owned(),
        name: name.to_owned(),
        description: String::new(),
        system_prompt: None,
        tools: Vec::new(),
    }
}

fn preset_id(value: &str) -> PresetId {
    PresetId::new(value).expect("valid preset id")
}

#[test]
fn builtin_presets_report_prompts_sorted_tools_and_available_tools() {
    let registry = registry_for(Arc::new(RecordingModel::default()));
    let definitions = registry.definitions();
    let ids: Vec<&str> = definitions.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, vec![STANDARD_PRESET_ID, MINIMAL_PRESET_ID]);
    assert_eq!(definitions[0].name, "Standard");
    assert_eq!(
        definitions[0].system_prompt.as_deref(),
        Some("Configured prompt")
    );
    assert_eq!(
        definitions[0].tools,
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "read_image",
            "subagent",
            "todo_write",
            "write",
        ]
    );
    assert!(definitions[0].builtin);
    assert_eq!(definitions[1].name, "Minimal");
    assert_eq!(
        definitions[1].system_prompt.as_deref(),
        Some(MINIMAL_SYSTEM_PROMPT)
    );
    assert_eq!(
        definitions[1].tools,
        vec!["edit", "glob", "grep", "read", "read_image", "write"]
    );
    assert!(definitions[1].builtin);

    let tools = available_tools();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "read_image",
            "subagent",
            "todo_write",
            "write",
        ]
    );
    assert!(tools.iter().all(|tool| !tool.description.is_empty()));
    assert_eq!(registry.available_tools(), tools);

    let standard = preset_id("standard");
    let ghost = preset_id("ghost");
    assert!(registry.contains(&standard));
    assert!(!registry.contains(&ghost));
    assert!(registry.model_options_for(&standard).is_some());
    assert!(registry.model_options_for(&ghost).is_none());
    assert!(registry.fixed_context_tokens(&ghost).is_none());

    let base_tokens = registry
        .fixed_context_tokens(&standard)
        .expect("standard tokens");
    let override_prompt = "An intentionally much longer replacement prompt for token estimation.";
    let override_tokens = registry
        .fixed_context_tokens_with_prompt(&standard, Some(override_prompt))
        .expect("override tokens");
    assert!(
        override_tokens > base_tokens,
        "override prompt should increase fixed token estimate: {override_tokens} <= {base_tokens}"
    );
}

#[tokio::test]
async fn agent_for_with_prompt_overrides_only_the_system_prompt() {
    let model = Arc::new(RecordingModel::default());
    let registry = registry_for(Arc::clone(&model));
    let standard = preset_id("standard");

    let overridden = registry
        .agent_for_with_prompt(&standard, Some("  Override prompt  "))
        .expect("overridden agent");
    overridden
        .run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("run overridden agent");

    let blank = registry
        .agent_for_with_prompt(&standard, Some("   "))
        .expect("blank override falls back");
    blank
        .run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("run fallback agent");

    let base = registry.agent_for(&standard).expect("base agent");
    base.run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("run base agent");

    let captured = model.captured();
    assert_eq!(captured.len(), 3);
    assert_eq!(captured[0].system.as_deref(), Some("Override prompt"));
    assert_eq!(
        captured[0].tools,
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "read_image",
            "subagent",
            "todo_write",
            "write",
        ]
    );
    assert_eq!(captured[1].system.as_deref(), Some("Configured prompt"));
    assert_eq!(captured[2].system.as_deref(), Some("Configured prompt"));
    assert!(
        registry
            .agent_for_with_prompt(&preset_id("ghost"), Some("x"))
            .is_none()
    );
}

#[test]
fn custom_preset_crud_orders_customs_and_reports_conflicts() {
    let registry = registry_for(Arc::new(RecordingModel::default()));
    let reviewer = preset_id("reviewer");
    let created = registry
        .create_custom(&PresetDraft {
            id: "reviewer".to_owned(),
            name: "  Reviewer  ".to_owned(),
            description: "  Reviews code  ".to_owned(),
            system_prompt: Some("  You review.  ".to_owned()),
            tools: vec!["write".to_owned(), "read".to_owned(), "read".to_owned()],
        })
        .expect("create custom");
    assert_eq!(created.id, "reviewer");
    assert_eq!(created.name, "Reviewer");
    assert_eq!(created.description, "Reviews code");
    assert_eq!(created.system_prompt.as_deref(), Some("You review."));
    assert_eq!(created.tools, vec!["read", "write"]);
    assert!(!created.builtin);

    let definitions = registry.definitions();
    let ids: Vec<&str> = definitions.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, vec![STANDARD_PRESET_ID, MINIMAL_PRESET_ID, "reviewer"]);
    assert!(registry.contains(&reviewer));
    assert!(registry.fixed_context_tokens(&reviewer).is_some());

    for existing in ["reviewer", "standard"] {
        let error = registry
            .create_custom(&draft(existing, "Duplicate"))
            .expect_err("duplicate ids must fail");
        assert_eq!(error, PresetError::AlreadyExists(existing.to_owned()));
    }

    let standard = preset_id("standard");
    assert_eq!(
        registry
            .update_custom(&standard, &draft("standard", "Changed"))
            .expect_err("builtin update must fail"),
        PresetError::Builtin("standard".to_owned())
    );
    assert_eq!(
        registry
            .delete_custom(&standard)
            .expect_err("builtin delete must fail"),
        PresetError::Builtin("standard".to_owned())
    );

    let ghost = preset_id("ghost");
    assert_eq!(
        registry
            .update_custom(&ghost, &draft("ghost", "Ghost"))
            .expect_err("missing update must fail"),
        PresetError::NotFound("ghost".to_owned())
    );
    assert_eq!(
        registry
            .delete_custom(&ghost)
            .expect_err("missing delete must fail"),
        PresetError::NotFound("ghost".to_owned())
    );

    let updated = registry
        .update_custom(
            &reviewer,
            &PresetDraft {
                id: "ignored-on-update".to_owned(),
                name: "Reviewer Two".to_owned(),
                description: "Updated".to_owned(),
                system_prompt: Some("New prompt".to_owned()),
                tools: vec!["current_time".to_owned()],
            },
        )
        .expect("update custom");
    assert_eq!(updated.id, "reviewer");
    assert_eq!(updated.name, "Reviewer Two");
    assert_eq!(updated.description, "Updated");
    assert_eq!(updated.system_prompt.as_deref(), Some("New prompt"));
    assert_eq!(updated.tools, vec!["current_time"]);
    assert!(!updated.builtin);

    let ids: Vec<String> = registry
        .definitions()
        .into_iter()
        .map(|info| info.id)
        .collect();
    assert_eq!(
        ids,
        vec![
            STANDARD_PRESET_ID.to_owned(),
            MINIMAL_PRESET_ID.to_owned(),
            "reviewer".to_owned()
        ]
    );

    registry.delete_custom(&reviewer).expect("delete custom");
    assert!(!registry.contains(&reviewer));
    assert_eq!(
        registry
            .delete_custom(&reviewer)
            .expect_err("already deleted"),
        PresetError::NotFound("reviewer".to_owned())
    );
}

#[test]
fn custom_preset_validation_rejects_invalid_fields_and_normalizes_optional_ones() {
    let registry = registry_for(Arc::new(RecordingModel::default()));
    let invalid_drafts = [
        PresetDraft {
            id: "bad id".to_owned(),
            ..draft("valid", "Name")
        },
        PresetDraft {
            name: "   ".to_owned(),
            ..draft("valid", "Name")
        },
        PresetDraft {
            name: "a".repeat(129),
            ..draft("valid", "Name")
        },
        PresetDraft {
            description: "a".repeat(1_025),
            ..draft("valid", "Name")
        },
        PresetDraft {
            system_prompt: Some("a".repeat(32_769)),
            ..draft("valid", "Name")
        },
        PresetDraft {
            tools: vec!["shell".to_owned()],
            ..draft("valid", "Name")
        },
        PresetDraft {
            tools: vec!["read".to_owned(), "  ".to_owned()],
            ..draft("valid", "Name")
        },
    ];
    for invalid in invalid_drafts {
        let error = registry
            .create_custom(&invalid)
            .expect_err("invalid draft must fail");
        assert!(
            matches!(error, PresetError::Invalid(_)),
            "expected Invalid for {invalid:?}, got {error:?}"
        );
    }

    let blank = registry
        .create_custom(&PresetDraft {
            id: "blank-prompt".to_owned(),
            name: "Blank".to_owned(),
            description: "   ".to_owned(),
            system_prompt: Some("   ".to_owned()),
            tools: Vec::new(),
        })
        .expect("blank optional fields are allowed");
    assert_eq!(blank.system_prompt, None);
    assert_eq!(blank.description, "");
    assert_eq!(
        blank.tools,
        Vec::<String>::new(),
        "empty tool list is allowed"
    );
}

#[tokio::test]
async fn custom_presets_persist_reload_and_do_not_store_builtins() {
    let directory = tempdir().expect("tempdir");
    let path = directory.path().join("nested/presets.toml");
    let registry = registry_for(Arc::new(RecordingModel::default()))
        .with_store_path(&path)
        .expect("load missing store");
    assert_eq!(registry.definitions().len(), 2);
    assert!(
        !path.exists(),
        "loading a missing store must not create the file"
    );

    registry
        .create_custom(&PresetDraft {
            id: "first".to_owned(),
            name: "First".to_owned(),
            description: "First custom".to_owned(),
            system_prompt: Some("First prompt".to_owned()),
            tools: vec!["write".to_owned(), "read".to_owned()],
        })
        .expect("create first");
    registry
        .create_custom(&PresetDraft {
            id: "second".to_owned(),
            name: "Second".to_owned(),
            description: String::new(),
            system_prompt: None,
            tools: vec!["read".to_owned()],
        })
        .expect("create second");

    let raw = fs::read_to_string(&path).expect("store file written");
    assert!(raw.contains("version = 1"), "store: {raw}");
    assert!(raw.contains("[[presets]]"), "store: {raw}");
    assert!(raw.contains("id = \"first\""), "store: {raw}");
    assert!(!raw.contains(STANDARD_PRESET_ID), "store: {raw}");
    assert!(!raw.contains(MINIMAL_PRESET_ID), "store: {raw}");

    let reloaded_model = Arc::new(RecordingModel::default());
    let reloaded = registry_for(Arc::clone(&reloaded_model))
        .with_store_path(&path)
        .expect("reload store");
    let definitions = reloaded.definitions();
    let ids: Vec<&str> = definitions.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![STANDARD_PRESET_ID, MINIMAL_PRESET_ID, "first", "second"]
    );
    assert_eq!(definitions[2].name, "First");
    assert_eq!(definitions[2].description, "First custom");
    assert_eq!(
        definitions[2].system_prompt.as_deref(),
        Some("First prompt")
    );
    assert_eq!(definitions[2].tools, vec!["read", "write"]);
    assert!(!definitions[2].builtin);
    assert_eq!(definitions[3].system_prompt, None);
    assert_eq!(definitions[3].tools, vec!["read"]);

    let first = preset_id("first");
    let agent = reloaded
        .agent_for_with_prompt(&first, None)
        .expect("custom agent");
    agent
        .run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("run custom agent");
    let captured = reloaded_model.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].system.as_deref(), Some("First prompt"));
    assert_eq!(captured[0].tools, vec!["read", "write"]);
}

#[test]
fn custom_preset_updates_and_deletes_persist() {
    let directory = tempdir().expect("tempdir");
    let path = directory.path().join("presets.toml");
    let registry = registry_for(Arc::new(RecordingModel::default()))
        .with_store_path(&path)
        .expect("load missing store");
    let first = preset_id("first");
    registry
        .create_custom(&PresetDraft {
            id: "first".to_owned(),
            name: "First".to_owned(),
            description: "First custom".to_owned(),
            system_prompt: Some("First prompt".to_owned()),
            tools: vec!["read".to_owned()],
        })
        .expect("create first");
    registry
        .create_custom(&draft("second", "Second"))
        .expect("create second");

    registry
        .update_custom(
            &first,
            &PresetDraft {
                id: "first".to_owned(),
                name: "First Updated".to_owned(),
                description: "Updated".to_owned(),
                system_prompt: Some("Updated prompt".to_owned()),
                tools: vec!["edit".to_owned()],
            },
        )
        .expect("persist update");
    let reloaded = registry_for(Arc::new(RecordingModel::default()))
        .with_store_path(&path)
        .expect("reload updated store");
    let definitions = reloaded.definitions();
    assert_eq!(definitions.len(), 4);
    assert_eq!(definitions[2].name, "First Updated");
    assert_eq!(
        definitions[2].system_prompt.as_deref(),
        Some("Updated prompt")
    );
    assert_eq!(definitions[2].tools, vec!["edit"]);
    assert_eq!(definitions[3].id, "second");

    reloaded.delete_custom(&first).expect("persist delete");
    let after_delete = registry_for(Arc::new(RecordingModel::default()))
        .with_store_path(&path)
        .expect("reload deleted store");
    let ids: Vec<String> = after_delete
        .definitions()
        .into_iter()
        .map(|info| info.id)
        .collect();
    assert_eq!(
        ids,
        vec![
            STANDARD_PRESET_ID.to_owned(),
            MINIMAL_PRESET_ID.to_owned(),
            "second".to_owned()
        ]
    );
}

#[test]
fn invalid_store_files_fail_with_store_errors() {
    let directory = tempdir().expect("tempdir");
    let path = directory.path().join("presets.toml");
    let cases = [
        ("not toml [[", "failed to parse preset store"),
        (
            "version = 2\npresets = []\n",
            "unsupported preset store version",
        ),
        (
            "version = 1\n[[presets]]\nid = \"standard\"\nname = \"Collision\"\n",
            "duplicate preset id `standard`",
        ),
        (
            "version = 1\n[[presets]]\nid = \"bad id\"\nname = \"Bad\"\n",
            "invalid preset `bad id`",
        ),
        (
            "version = 1\n[[presets]]\nid = \"bad-tool\"\nname = \"Bad\"\ntools = [\"shell\"]\n",
            "unknown tool `shell`",
        ),
        (
            "version = 1\n[[presets]]\nid = \"dup\"\nname = \"A\"\n[[presets]]\nid = \"dup\"\nname = \"B\"\n",
            "duplicate preset id `dup`",
        ),
    ];
    for (content, needle) in cases {
        fs::write(&path, content).expect("write invalid store");
        let Err(error) = registry_for(Arc::new(RecordingModel::default())).with_store_path(&path)
        else {
            panic!("invalid store must fail");
        };
        let PresetError::Store(message) = error else {
            panic!("expected Store error for {content:?}, got {error:?}");
        };
        assert!(
            message.contains(needle),
            "expected {needle:?} in error for {content:?}, got {message}"
        );
    }
}

#[test]
fn failed_persistence_rolls_back_create_update_and_delete() {
    let directory = tempdir().expect("tempdir");
    let path = directory.path().join("presets.toml");
    let registry = registry_for(Arc::new(RecordingModel::default()))
        .with_store_path(&path)
        .expect("load missing store");
    let first = preset_id("first");
    registry
        .create_custom(&PresetDraft {
            name: "First".to_owned(),
            ..draft("first", "First")
        })
        .expect("create first");

    // Replace the store file with a directory so atomic persist fails.
    fs::remove_file(&path).expect("remove store file");
    fs::create_dir(&path).expect("create directory at store path");

    let error = registry
        .create_custom(&draft("second", "Second"))
        .expect_err("create persistence failure");
    assert!(matches!(error, PresetError::Store(_)), "got {error:?}");
    assert!(!registry.contains(&preset_id("second")));

    let error = registry
        .update_custom(
            &first,
            &PresetDraft {
                name: "Changed".to_owned(),
                ..draft("first", "Changed")
            },
        )
        .expect_err("update persistence failure");
    assert!(matches!(error, PresetError::Store(_)), "got {error:?}");
    let definitions = registry.definitions();
    assert_eq!(definitions.len(), 3);
    assert_eq!(definitions[2].name, "First");

    let error = registry
        .delete_custom(&first)
        .expect_err("delete persistence failure");
    assert!(matches!(error, PresetError::Store(_)), "got {error:?}");
    assert!(registry.contains(&first));
}

#[tokio::test]
async fn single_standard_supports_prompt_override_and_rejects_custom_crud() {
    let model = Arc::new(RecordingModel::default());
    let chat_model: Arc<dyn ChatModel> = model.clone();
    let context = Arc::new(AgentContext {
        model: chat_model,
        tools: Arc::new(ToolRegistry::new()),
        system_prompt: Some(Arc::from("External prompt")),
        model_options: ModelOptions::default(),
    });
    let agent = Agent::new(
        context,
        Arc::new(ReActExecutor::new(NonZeroUsize::new(4).expect("max steps"))),
    );
    let registry = PresetRegistry::single_standard(agent);
    let standard = PresetId::default();

    let definitions = registry.definitions();
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0].id, STANDARD_PRESET_ID);
    assert_eq!(
        definitions[0].system_prompt.as_deref(),
        Some("External prompt")
    );
    assert!(definitions[0].builtin);
    assert_eq!(registry.fixed_context_tokens(&standard), Some(0));

    let error = registry
        .create_custom(&draft("custom", "Custom"))
        .expect_err("external registry cannot create customs");
    assert!(matches!(error, PresetError::Store(_)), "got {error:?}");
    assert!(matches!(
        registry.delete_custom(&standard),
        Err(PresetError::Builtin(_))
    ));

    let overridden = registry
        .agent_for_with_prompt(&standard, Some("Override"))
        .expect("overridden external agent");
    overridden
        .run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("run overridden agent");
    let captured = model.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].system.as_deref(), Some("Override"));
}
