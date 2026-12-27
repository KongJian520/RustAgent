use harness_core::TokenUsage;

#[test]
fn token_usage_accumulates() {
    let mut usage = TokenUsage::default();
    usage.accumulate(TokenUsage {
        prompt_tokens: 10,
        completion_tokens: 4,
        total_tokens: 14,
    });
    usage.accumulate(TokenUsage {
        prompt_tokens: 5,
        completion_tokens: 2,
        total_tokens: 7,
    });

    assert_eq!(
        usage,
        TokenUsage {
            prompt_tokens: 15,
            completion_tokens: 6,
            total_tokens: 21,
        }
    );
}
