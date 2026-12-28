use std::fs;
use std::path::Path;

use harness_core::provider::{
    Modality, ModelDescriptor, Provider, ProviderConfigStore, ProviderDiagnosticKind,
    ProviderError, ProviderProtocol, ProviderStoreError,
};
use harness_core::{CredentialId, ModelId, ProviderId};
use tempfile::tempdir;

fn provider_id(value: &str) -> ProviderId {
    ProviderId::new(value).expect("valid provider id")
}

fn model_id(value: &str) -> ModelId {
    ModelId::new(value).expect("valid model id")
}

fn fragment(name: &str, credential: Option<&str>) -> String {
    let credential_line = credential.map_or_default(|value| format!("credential = \"{value}\"\n"));
    format!(
        r#"version = 1
name = "{name}"
protocol = "openai_chat"
base_url = "http://127.0.0.1:7863/v1/"
{credential_line}default_model = "model-a"

[[models]]
id = "model-a"
name = "Model A"
enabled = true
context_window = 1000000
max_output_tokens = 128000
input_modalities = ["text", "image"]
"#
    )
}

fn write_fragment(dir: &Path, provider: &str, contents: &str) {
    fs::write(dir.join(format!("{provider}.toml")), contents).expect("write provider fragment");
}

fn sample_provider(id: &str, credential: Option<&str>) -> Provider {
    Provider {
        id: provider_id(id),
        name: format!("Provider {id}"),
        protocol: ProviderProtocol::OpenAiChat,
        base_url: "http://127.0.0.1:9000/v1/".to_owned(),
        credential_id: credential.map(|value| CredentialId::new(value).expect("credential id")),
        default_model: Some(model_id("model-a")),
        models: vec![ModelDescriptor {
            id: model_id("model-a"),
            name: "Model A".to_owned(),
            enabled: true,
            context_window: Some(1_000_000),
            max_output_tokens: Some(128_000),
            input_modalities: Some(vec![Modality::Text, Modality::Image]),
        }],
    }
}

#[test]
fn valid_fragment_is_loaded() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(
        dir.path(),
        "local-ai",
        &fragment("Local AI", Some("local-ai")),
    );

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.providers.len(), 1);
    assert_eq!(snapshot.diagnostics.len(), 0);
    let provider = &snapshot.providers[&provider_id("local-ai")];
    assert_eq!(provider.name, "Local AI");
    assert_eq!(provider.protocol, ProviderProtocol::OpenAiChat);
    assert_eq!(
        provider.credential_id.as_ref().map(CredentialId::as_str),
        Some("local-ai")
    );
    assert_eq!(provider.default_model, Some(model_id("model-a")));
    let model = &provider.models[0];
    assert_eq!(model.id, model_id("model-a"));
    assert!(model.enabled);
    assert_eq!(model.context_window, Some(1_000_000));
    assert_eq!(model.max_output_tokens, Some(128_000));
    assert_eq!(
        model.input_modalities,
        Some(vec![Modality::Text, Modality::Image])
    );
}

#[test]
fn invalid_fragment_does_not_break_others() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(dir.path(), "good", &fragment("Good", Some("good")));
    write_fragment(dir.path(), "bad", "this is not valid toml = [");

    let snapshot = store.snapshot().expect("snapshot");
    assert!(snapshot.providers.contains_key(&provider_id("good")));
    assert_eq!(snapshot.providers.len(), 1);
    assert_eq!(snapshot.diagnostics.len(), 1);
    let diagnostic = &snapshot.diagnostics[0];
    assert_eq!(
        diagnostic.provider_id.as_ref().map(ProviderId::as_str),
        Some("bad")
    );
    assert_eq!(
        diagnostic.path.file_name().and_then(|n| n.to_str()),
        Some("bad.toml")
    );
    assert_eq!(diagnostic.kind, ProviderDiagnosticKind::InvalidToml);
    assert!(!diagnostic.using_last_good);
}

#[test]
fn invalid_update_keeps_last_good_snapshot() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(dir.path(), "local-ai", &fragment("Good", Some("local-ai")));
    let first = store.snapshot().expect("first snapshot");
    assert_eq!(first.providers[&provider_id("local-ai")].name, "Good");

    write_fragment(dir.path(), "local-ai", "invalid = [");
    let second = store.snapshot().expect("second snapshot");
    assert_eq!(second.providers.len(), 1);
    assert_eq!(second.providers[&provider_id("local-ai")].name, "Good");
    assert_eq!(second.diagnostics.len(), 1);
    assert!(second.diagnostics[0].using_last_good);
    assert_eq!(
        second.diagnostics[0].kind,
        ProviderDiagnosticKind::InvalidToml
    );
}

#[test]
fn invalid_first_load_is_not_loaded() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(dir.path(), "broken", "version = 1\nname = \"Broken\"\n");

    let snapshot = store.snapshot().expect("snapshot");
    assert!(snapshot.providers.is_empty());
    assert_eq!(snapshot.diagnostics.len(), 1);
    assert!(!snapshot.diagnostics[0].using_last_good);
    assert!(matches!(
        snapshot.diagnostics[0].kind,
        ProviderDiagnosticKind::InvalidToml | ProviderDiagnosticKind::InvalidConfiguration(_)
    ));
}

#[test]
fn deleted_fragment_removes_provider() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(
        dir.path(),
        "local-ai",
        &fragment("Local AI", Some("local-ai")),
    );
    assert_eq!(store.snapshot().expect("first snapshot").providers.len(), 1);

    fs::remove_file(dir.path().join("local-ai.toml")).expect("remove fragment");
    let snapshot = store.snapshot().expect("second snapshot");
    assert!(snapshot.providers.is_empty());
    assert_eq!(snapshot.diagnostics.len(), 0);
}

#[test]
fn directory_not_found_returns_empty() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path().join("missing"));
    let snapshot = store.snapshot().expect("snapshot");
    assert!(snapshot.providers.is_empty());
    assert_eq!(snapshot.diagnostics.len(), 0);
}

#[test]
fn directory_io_failure_is_not_empty_success() {
    let dir = tempdir().expect("tempdir");
    let file = dir.path().join("not-a-directory");
    fs::write(&file, "file").expect("write file");
    let store = ProviderConfigStore::new(file);
    assert!(matches!(
        store.snapshot(),
        Err(ProviderStoreError::DirectoryRead { .. })
    ));
}

#[test]
fn credential_conflict_keeps_previous_owner() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(dir.path(), "a", &fragment("Provider A", Some("cred-a")));
    write_fragment(dir.path(), "b", &fragment("Provider B", Some("cred-b")));
    let first = store.snapshot().expect("first snapshot");
    assert_eq!(first.providers.len(), 2);

    write_fragment(
        dir.path(),
        "b",
        &fragment("Provider B changed", Some("cred-a")),
    );
    let second = store.snapshot().expect("second snapshot");
    assert_eq!(
        second.providers[&provider_id("a")]
            .credential_id
            .as_ref()
            .map(CredentialId::as_str),
        Some("cred-a")
    );
    assert_eq!(
        second.providers[&provider_id("b")]
            .credential_id
            .as_ref()
            .map(CredentialId::as_str),
        Some("cred-b")
    );
    assert_eq!(second.providers[&provider_id("b")].name, "Provider B");
    assert!(second.diagnostics.iter().any(|diagnostic| {
        diagnostic.provider_id.as_ref().map(ProviderId::as_str) == Some("b")
            && diagnostic.using_last_good
            && matches!(
                &diagnostic.kind,
                ProviderDiagnosticKind::CredentialConflict { credential_id, .. }
                    if credential_id.as_str() == "cred-a"
            )
    }));
}

#[test]
fn credential_swap_between_providers_is_deterministic() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(dir.path(), "a", &fragment("Provider A", Some("cred-a")));
    write_fragment(dir.path(), "b", &fragment("Provider B", Some("cred-b")));
    assert_eq!(store.snapshot().expect("first snapshot").providers.len(), 2);

    write_fragment(
        dir.path(),
        "a",
        &fragment("Provider A swapped", Some("cred-b")),
    );
    write_fragment(
        dir.path(),
        "b",
        &fragment("Provider B swapped", Some("cred-a")),
    );
    let snapshot = store.snapshot().expect("swapped snapshot");
    assert_eq!(snapshot.providers.len(), 2);
    assert_eq!(
        snapshot.providers[&provider_id("a")]
            .credential_id
            .as_ref()
            .map(CredentialId::as_str),
        Some("cred-b")
    );
    assert_eq!(
        snapshot.providers[&provider_id("b")]
            .credential_id
            .as_ref()
            .map(CredentialId::as_str),
        Some("cred-a")
    );
    assert_eq!(snapshot.diagnostics.len(), 0);
}

#[test]
fn create_update_and_delete_are_explicit_operations() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    let provider = sample_provider("local-ai", Some("local-ai"));

    store.create(provider.clone()).expect("create provider");
    assert!(dir.path().join("local-ai.toml").is_file());
    assert_eq!(fs::read_dir(dir.path()).expect("list fragments").count(), 1);
    assert!(matches!(
        store.create(provider),
        Err(ProviderError::AlreadyExists(_))
    ));
    assert!(matches!(
        store.update(sample_provider("missing", None)),
        Err(ProviderError::NotFound(_))
    ));

    let updated = sample_provider("local-ai", Some("local-ai-2"));
    store.update(updated).expect("update provider");
    let snapshot = store.snapshot().expect("snapshot after update");
    assert_eq!(
        snapshot.providers[&provider_id("local-ai")]
            .credential_id
            .as_ref()
            .map(CredentialId::as_str),
        Some("local-ai-2")
    );

    store
        .delete(&provider_id("local-ai"))
        .expect("delete provider");
    assert!(
        store
            .snapshot()
            .expect("snapshot after delete")
            .providers
            .is_empty()
    );
    assert!(matches!(
        store.delete(&provider_id("local-ai")),
        Err(ProviderError::NotFound(_))
    ));
}

#[test]
fn equal_length_rapid_rewrite_is_detected() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    write_fragment(dir.path(), "local-ai", &fragment("Name 1", Some("cred-1")));
    let first = store.snapshot().expect("first snapshot");
    assert_eq!(first.providers[&provider_id("local-ai")].name, "Name 1");

    // Same byte length written immediately after the first snapshot.
    write_fragment(dir.path(), "local-ai", &fragment("Name 2", Some("cred-2")));
    let second = store.snapshot().expect("second snapshot");
    assert_eq!(second.providers[&provider_id("local-ai")].name, "Name 2");
    assert_eq!(
        second.providers[&provider_id("local-ai")]
            .credential_id
            .as_ref()
            .map(CredentialId::as_str),
        Some("cred-2")
    );
}

#[test]
fn create_and_update_return_normalized_names() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());
    let mut input = sample_provider("local-ai", Some("cred-a"));
    input.name = "  My Provider  ".to_owned();
    input.models[0].name = "  Model A  ".to_owned();

    let created = store.create(input).expect("create provider");
    assert_eq!(created.name, "My Provider");
    assert_eq!(created.models[0].name, "Model A");
    let snapshot = store.snapshot().expect("snapshot after create");
    assert_eq!(snapshot.providers[&provider_id("local-ai")], created);

    let mut update = created;
    update.name = "  Updated Provider  ".to_owned();
    update.models[0].name = "  Model A2  ".to_owned();
    let updated = store.update(update).expect("update provider");
    assert_eq!(updated.name, "Updated Provider");
    assert_eq!(updated.models[0].name, "Model A2");
    let snapshot = store.snapshot().expect("snapshot after update");
    assert_eq!(snapshot.providers[&provider_id("local-ai")], updated);
}

#[test]
fn base_url_rejects_query_and_fragment() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());

    for bad_url in [
        "http://127.0.0.1:9000/v1/?api_key=secret",
        "http://127.0.0.1:9000/v1/#section",
    ] {
        let mut provider = sample_provider("bad-url", Some("cred-a"));
        provider.base_url = bad_url.to_owned();
        assert!(
            matches!(
                store.create(provider),
                Err(ProviderError::InvalidConfiguration(_))
            ),
            "expected {bad_url} to be rejected"
        );
    }

    let fragment_text = r#"version = 1
name = "Bad Fragment"
protocol = "openai_responses"
base_url = "http://127.0.0.1:9000/v1/?foo=bar"
"#;
    write_fragment(dir.path(), "bad-fragment", fragment_text);
    let snapshot = store.snapshot().expect("snapshot");
    assert!(snapshot.providers.is_empty());
    assert!(matches!(
        snapshot.diagnostics.first().map(|item| &item.kind),
        Some(ProviderDiagnosticKind::InvalidConfiguration(_))
    ));
}

#[test]
fn unchanged_directory_reuses_snapshot_arc() {
    let dir = tempdir().expect("tempdir");
    let store = ProviderConfigStore::new(dir.path());

    let empty_first = store.snapshot().expect("first empty snapshot");
    let empty_second = store.snapshot().expect("second empty snapshot");
    assert!(std::sync::Arc::ptr_eq(&empty_first, &empty_second));

    write_fragment(
        dir.path(),
        "local-ai",
        &fragment("Local AI", Some("cred-a")),
    );
    let loaded_first = store.snapshot().expect("first loaded snapshot");
    let loaded_second = store.snapshot().expect("second loaded snapshot");
    assert!(!std::sync::Arc::ptr_eq(&empty_first, &loaded_first));
    assert!(std::sync::Arc::ptr_eq(&loaded_first, &loaded_second));
}
