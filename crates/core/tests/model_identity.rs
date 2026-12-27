use harness_core::{ModelError, ModelId, ModelRef, ProviderId};

#[test]
fn provider_id_uses_filename_safe_form() {
    assert_eq!(
        ProviderId::new("local-ai").expect("valid id").as_str(),
        "local-ai"
    );
    for invalid in [
        "",
        "Local-AI",
        ".hidden",
        "..",
        "has space",
        "has.dot",
        "-leading",
        "a/b",
    ] {
        assert!(
            ProviderId::new(invalid).is_err(),
            "`{invalid}` should be rejected"
        );
    }
    assert!(ProviderId::new("a".repeat(64)).is_ok());
    assert!(ProviderId::new("a".repeat(65)).is_err());
}

#[test]
fn model_id_keeps_protocol_identifiers() {
    for valid in [
        "cn:deepseek-v4.1-flash",
        "meta-llama/Llama-3-8b",
        "qwen2.5-coder:14b",
    ] {
        assert_eq!(ModelId::new(valid).expect("valid model id").as_str(), valid);
    }
    for invalid in ["", " padded", "padded ", "line\nbreak"] {
        assert!(
            ModelId::new(invalid).is_err(),
            "`{invalid}` should be rejected"
        );
    }
}

#[test]
fn model_ref_carries_provider_and_model_identity() {
    let model_ref = ModelRef::new(
        ProviderId::new("local-ai").expect("provider id"),
        ModelId::new("cn:deepseek-v4.1-flash").expect("model id"),
    );
    assert_eq!(model_ref.provider_id.as_str(), "local-ai");
    assert_eq!(model_ref.model_id.as_str(), "cn:deepseek-v4.1-flash");
}

#[test]
fn model_error_exposes_structured_context() {
    let provider_id = ProviderId::new("local-ai").expect("provider id");
    let model_id = ModelId::new("missing-model").expect("model id");
    let error = ModelError::ModelNotFound {
        provider_id: provider_id.clone(),
        model_id: model_id.clone(),
    };
    let message = error.to_string();
    assert!(message.contains("local-ai"));
    assert!(message.contains("missing-model"));
    assert!(!message.contains("genai"));

    let disabled = ModelError::ModelDisabled {
        provider_id,
        model_id,
    };
    assert!(disabled.to_string().contains("disabled"));
}
