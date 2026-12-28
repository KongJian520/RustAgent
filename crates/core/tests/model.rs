use std::sync::Mutex;

use async_trait::async_trait;
use futures::stream;
use harness_core::{
    ChatModel, ContentPart, FinishReason, Message, ModelError, ModelId, ModelOptions, ModelRef,
    ModelRequest, ModelResponse, ModelStream, ModelStreamEvent, ProviderId, TokenUsage,
};

struct ScriptedStreamModel {
    events: Mutex<Option<Vec<ModelStreamEvent>>>,
}

#[async_trait]
impl ChatModel for ScriptedStreamModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let events = self
            .events
            .lock()
            .expect("events lock")
            .take()
            .unwrap_or_default();
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }
}

fn test_model() -> ModelRef {
    ModelRef::new(
        ProviderId::new("test-provider").expect("provider id"),
        ModelId::new("test-model").expect("model id"),
    )
}

fn test_request() -> ModelRequest {
    ModelRequest {
        model: test_model(),
        system: None,
        messages: vec![Message::user("hello")],
        tools: Vec::new(),
        options: ModelOptions::default(),
    }
}

#[test]
fn token_usage_accumulates() {
    let mut usage = TokenUsage::default();
    usage.accumulate(TokenUsage {
        prompt_tokens: 10,
        completion_tokens: 4,
        total_tokens: 14,
        cached_tokens: 3,
        cache_creation_tokens: 2,
        reasoning_tokens: 1,
    });
    usage.accumulate(TokenUsage {
        prompt_tokens: 5,
        completion_tokens: 2,
        total_tokens: 7,
        cached_tokens: 1,
        cache_creation_tokens: 1,
        reasoning_tokens: 1,
    });

    assert_eq!(
        usage,
        TokenUsage {
            prompt_tokens: 15,
            completion_tokens: 6,
            total_tokens: 21,
            cached_tokens: 4,
            cache_creation_tokens: 3,
            reasoning_tokens: 2,
        }
    );
}

#[test]
fn token_usage_accumulate_saturates_every_field() {
    let maxed = TokenUsage {
        prompt_tokens: u64::MAX,
        completion_tokens: u64::MAX,
        total_tokens: u64::MAX,
        cached_tokens: u64::MAX,
        cache_creation_tokens: u64::MAX,
        reasoning_tokens: u64::MAX,
    };
    let mut usage = maxed;
    usage.accumulate(TokenUsage {
        prompt_tokens: 1,
        completion_tokens: 1,
        total_tokens: 1,
        cached_tokens: 1,
        cache_creation_tokens: 1,
        reasoning_tokens: 1,
    });
    assert_eq!(usage, maxed);
}

#[tokio::test]
async fn default_complete_returns_end_response_from_stream() {
    let response = ModelResponse {
        message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
        usage: Some(TokenUsage {
            prompt_tokens: 3,
            completion_tokens: 1,
            total_tokens: 4,
            cached_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
        }),
        finish_reason: Some(FinishReason::Completed),
    };
    let model = ScriptedStreamModel {
        events: Mutex::new(Some(vec![
            ModelStreamEvent::Start,
            ModelStreamEvent::TextDelta("done".to_owned()),
            ModelStreamEvent::End(response.clone()),
        ])),
    };

    let completed = model.complete(test_request()).await.expect("complete");
    assert_eq!(completed, response);
}

#[tokio::test]
async fn default_complete_fails_with_internal_when_stream_has_no_end() {
    let model = ScriptedStreamModel {
        events: Mutex::new(Some(vec![ModelStreamEvent::TextDelta(
            "partial".to_owned(),
        )])),
    };

    let error = model
        .complete(test_request())
        .await
        .expect_err("missing End must fail");
    assert!(matches!(error, ModelError::Internal));
}
