use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use harness_core::agent::{
    ContextBudget, estimate_content_part_tokens, estimate_message_tokens, trim_messages_for_budget,
};
use harness_core::compaction::{
    build_compaction_request, build_effective_messages, estimate_messages_tokens,
};
use harness_core::model::{
    ContentPart, IMAGE_TOKEN_ESTIMATE, ImagePart, MAX_IMAGE_BYTES, MAX_IMAGES_PER_MESSAGE, Message,
    ModelId, ModelOptions, ModelRef, ProviderId, Role, SUPPORTED_IMAGE_MIME_TYPES,
    normalize_image_mime_type, validate_image_count, validate_image_part,
};
use harness_core::validate_sequence;

/// Canonical base64 of the 8-byte PNG signature (`iVBORw0KGgo=`).
const PNG_SIGNATURE_BASE64: &str = "iVBORw0KGgo=";

fn png_part(name: Option<&str>, data_base64: &str) -> ImagePart {
    ImagePart {
        mime_type: "image/png".to_owned(),
        data_base64: data_base64.to_owned(),
        name: name.map(str::to_owned),
    }
}

fn test_model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("test-provider").expect("provider id"),
        ModelId::new("test-model").expect("model id"),
    )
}

#[test]
fn image_limits_and_supported_mime_types_match_contract() {
    assert_eq!(MAX_IMAGE_BYTES, 8 * 1024 * 1024);
    assert_eq!(MAX_IMAGES_PER_MESSAGE, 4);
    assert_eq!(IMAGE_TOKEN_ESTIMATE, 1024);
    assert_eq!(
        SUPPORTED_IMAGE_MIME_TYPES,
        ["image/png", "image/jpeg", "image/webp", "image/gif"].as_slice()
    );
}

#[test]
fn validate_image_part_accepts_every_supported_mime_type_case_insensitively() {
    for mime_type in SUPPORTED_IMAGE_MIME_TYPES {
        assert!(
            validate_image_part(mime_type, PNG_SIGNATURE_BASE64).is_ok(),
            "{mime_type} must be accepted"
        );
    }
    assert!(validate_image_part("  IMAGE/PNG  ", PNG_SIGNATURE_BASE64).is_ok());
    assert!(validate_image_part("Image/Jpeg", PNG_SIGNATURE_BASE64).is_ok());

    assert_eq!(normalize_image_mime_type("  Image/PNG "), "image/png");
    assert_eq!(normalize_image_mime_type("image/webp"), "image/webp");
}

#[test]
fn validate_image_part_rejects_unsupported_mime_types() {
    for mime_type in [
        "",
        "image/bmp",
        "image/svg+xml",
        "application/pdf",
        "image/png; charset=utf-8",
    ] {
        let error = validate_image_part(mime_type, PNG_SIGNATURE_BASE64)
            .expect_err("unsupported MIME type must be rejected");
        assert!(
            error.contains("unsupported image MIME type"),
            "{mime_type:?}: {error}"
        );
        for supported in SUPPORTED_IMAGE_MIME_TYPES {
            assert!(error.contains(supported), "{mime_type:?}: {error}");
        }
    }

    let error = validate_image_part("image/jpg", PNG_SIGNATURE_BASE64)
        .expect_err("image/jpg alias must be rejected with a hint");
    assert!(error.contains("unsupported image MIME type `image/jpg`"));
    assert!(error.contains("use `image/jpeg`"));
}

#[test]
fn validate_image_part_rejects_empty_and_malformed_base64() {
    let error =
        validate_image_part("image/png", "").expect_err("empty image payload must be rejected");
    assert!(error.contains("empty"), "{error}");

    for data in [
        "not base64!",
        "iVBORw0KGgo",
        "iVBORw0KGgo===",
        "iVBOR w0KGgo=",
        "iVBORw0KGgo=\n",
    ] {
        let error =
            validate_image_part("image/png", data).expect_err("malformed base64 must be rejected");
        assert!(error.contains("invalid base64"), "{data:?}: {error}");
        assert!(
            !error.contains(data),
            "error must not echo payload: {error}"
        );
    }
}

#[test]
fn validate_image_part_enforces_decoded_size_limits() {
    let max_payload = BASE64_STANDARD.encode(vec![0_u8; MAX_IMAGE_BYTES]);
    assert!(validate_image_part("image/png", &max_payload).is_ok());

    let oversized = BASE64_STANDARD.encode(vec![0_u8; MAX_IMAGE_BYTES + 1]);
    let error = validate_image_part("image/png", &oversized)
        .expect_err("oversized decoded image must be rejected");
    assert!(error.contains("too large"), "{error}");
    assert!(error.contains(&MAX_IMAGE_BYTES.to_string()), "{error}");
}

#[test]
fn image_part_new_normalizes_and_validates_fields() {
    let part = ImagePart::new(
        "  Image/PNG ",
        PNG_SIGNATURE_BASE64,
        Some("shot.png".to_owned()),
    )
    .expect("valid image part");
    assert_eq!(part.mime_type, "image/png");
    assert_eq!(part.data_base64, PNG_SIGNATURE_BASE64);
    assert_eq!(part.name.as_deref(), Some("shot.png"));
    assert!(part.validate().is_ok());

    let error = ImagePart::new("image/bmp", PNG_SIGNATURE_BASE64, None)
        .expect_err("unsupported MIME type must fail");
    assert!(error.contains("unsupported image MIME type"), "{error}");

    let error = ImagePart::new("image/png", "%%%", None).expect_err("invalid base64 must fail");
    assert!(error.contains("invalid base64"), "{error}");

    let unvalidated = ImagePart {
        mime_type: "image/png".to_owned(),
        data_base64: String::new(),
        name: None,
    };
    let error = unvalidated.validate().expect_err("empty data must fail");
    assert!(error.contains("empty"), "{error}");
}

#[test]
fn validate_image_count_enforces_per_message_limit() {
    for count in 0..=MAX_IMAGES_PER_MESSAGE {
        assert!(
            validate_image_count(count).is_ok(),
            "{count} images must pass"
        );
    }
    let error = validate_image_count(MAX_IMAGES_PER_MESSAGE + 1)
        .expect_err("over-limit image count must fail");
    assert!(error.contains("too many images"), "{error}");
    assert!(
        error.contains(&MAX_IMAGES_PER_MESSAGE.to_string()),
        "{error}"
    );
}

#[test]
fn image_parts_estimate_as_fixed_tokens_independent_of_base64_length() {
    let small = png_part(None, PNG_SIGNATURE_BASE64);
    let large_payload = BASE64_STANDARD.encode(vec![0_u8; 64 * 1024]);
    let large = png_part(Some("large.png"), &large_payload);

    assert_eq!(
        estimate_content_part_tokens(&ContentPart::Image(small.clone())),
        IMAGE_TOKEN_ESTIMATE
    );
    assert_eq!(
        estimate_content_part_tokens(&ContentPart::Image(large.clone())),
        IMAGE_TOKEN_ESTIMATE
    );

    let text_only = estimate_message_tokens(&Message::user("describe this"));
    let with_small = estimate_message_tokens(&Message::user_with_images(
        Some("describe this"),
        vec![small],
    ));
    let with_large = estimate_message_tokens(&Message::user_with_images(
        Some("describe this"),
        vec![large],
    ));
    assert_eq!(with_small, text_only.saturating_add(IMAGE_TOKEN_ESTIMATE));
    assert_eq!(with_large, with_small);
}

#[test]
fn context_trimming_counts_images_fixed_and_keeps_protected_image_turn() {
    let large_payload = BASE64_STANDARD.encode(vec![0_u8; 64 * 1024]);
    let image_message = Message::user_with_images(
        Some("what is in this image?"),
        vec![png_part(Some("shot.png"), &large_payload)],
    );

    // 64 KiB of base64 would be ~22k tokens if counted as text, but the image
    // is estimated at IMAGE_TOKEN_ESTIMATE, so this request fits untouched.
    let messages = vec![
        Message::user("earlier question"),
        Message::assistant(vec![ContentPart::Text("earlier answer".to_owned())]),
        image_message.clone(),
    ];
    let budget = ContextBudget::new(4_096, Some(1_024));
    let (trimmed, outcome) = trim_messages_for_budget(
        &messages,
        None,
        &[],
        &ModelOptions::default(),
        Some(&budget),
        1.0,
    )
    .expect("request must fit");
    assert!(!outcome.trimmed);
    assert_eq!(outcome.dropped_turns, 0);
    assert_eq!(trimmed.as_ref(), messages.as_slice());
    let expected_tokens: u64 = messages.iter().map(estimate_message_tokens).sum();
    assert_eq!(outcome.raw_estimated_input_tokens, expected_tokens);

    // Two long historical turns plus the protected image turn exceed the
    // budget; the older turns are trimmed while the image turn stays intact.
    let long_text = "x".repeat(3_200);
    let long_user = Message::user(long_text.clone());
    let short_assistant = Message::assistant(vec![ContentPart::Text("ok".to_owned())]);
    let history = vec![
        long_user.clone(),
        short_assistant.clone(),
        long_user.clone(),
        short_assistant.clone(),
        image_message.clone(),
    ];
    let budget = ContextBudget::new(4_096, Some(1_024));
    let (trimmed, outcome) = trim_messages_for_budget(
        &history,
        None,
        &[],
        &ModelOptions::default(),
        Some(&budget),
        1.0,
    )
    .expect("image turn fits after trimming history");
    assert!(outcome.trimmed);
    assert_eq!(outcome.dropped_turns, 1);
    assert_eq!(outcome.dropped_messages, 2);
    assert_eq!(outcome.usable_input_budget, 2_560);
    assert_eq!(
        trimmed.as_ref(),
        [long_user, short_assistant, image_message].as_slice()
    );
    let kept_image = &trimmed[2];
    assert!(kept_image.has_images());
    assert_eq!(kept_image.images()[0].data_base64, large_payload);
    assert_eq!(kept_image.images()[0].name.as_deref(), Some("shot.png"));
}

#[test]
fn compaction_transcript_summarizes_images_without_base64_payload() {
    let diagram = png_part(Some("diagram.png"), PNG_SIGNATURE_BASE64);
    let unnamed = ImagePart {
        mime_type: "image/jpeg".to_owned(),
        data_base64: "AQIDBA==".to_owned(),
        name: None,
    };
    let messages = vec![
        Message::user_with_images(Some("please inspect this diagram"), vec![diagram]),
        Message::assistant(vec![ContentPart::Text("I can see a flowchart.".to_owned())]),
        Message::user_with_images(None, vec![unnamed]),
    ];

    let request = build_compaction_request(test_model_ref(), None, &messages, Some(512));
    assert_eq!(request.messages.len(), 1);
    assert_eq!(request.messages[0].role, Role::User);
    assert_eq!(request.options.max_tokens, Some(512));
    let transcript = request.messages[0].text();

    assert!(transcript.contains("please inspect this diagram"));
    assert!(transcript.contains("[image] mime_type=image/png name=diagram.png"));
    assert!(
        transcript
            .contains("[image] mime_type=image/jpeg (base64 payload omitted from text transcript)")
    );
    assert!(!transcript.contains(PNG_SIGNATURE_BASE64));
    assert!(!transcript.contains("AQIDBA=="));
}

#[test]
fn compaction_estimates_images_and_preserves_them_in_effective_suffix() {
    let payload = BASE64_STANDARD.encode(vec![7_u8; 16 * 1024]);
    let image = png_part(Some("screenshot.png"), &payload);
    let messages = vec![
        Message::user("old question"),
        Message::assistant(vec![ContentPart::Text("old answer".to_owned())]),
        Message::user_with_images(Some("new question"), vec![image.clone()]),
        Message::assistant(vec![ContentPart::Text("new answer".to_owned())]),
    ];

    let expected: u64 = messages.iter().map(estimate_message_tokens).sum();
    assert_eq!(estimate_messages_tokens(&messages), expected);

    let image_only = Message::user_with_images(None, vec![image.clone()]);
    let no_parts = Message::user_with_images(None, Vec::new());
    assert_eq!(
        estimate_message_tokens(&image_only),
        estimate_message_tokens(&no_parts).saturating_add(IMAGE_TOKEN_ESTIMATE)
    );

    let effective = build_effective_messages(&messages, Some("earlier summary"), 2);
    assert_eq!(effective.len(), 3);
    assert_eq!(effective[0].role, Role::System);
    assert_eq!(effective[1], messages[2]);
    assert_eq!(effective[2], messages[3]);
    assert_eq!(
        effective[1].parts[0],
        ContentPart::Text("new question".to_owned())
    );
    assert_eq!(effective[1].parts[1], ContentPart::Image(image.clone()));
    assert_eq!(effective[1].images(), vec![&image]);
    assert!(validate_sequence(&effective).is_ok());
}
