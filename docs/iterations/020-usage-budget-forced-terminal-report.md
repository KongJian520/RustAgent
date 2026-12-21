# Iteration 020 — Real-usage token budget + forced terminal report tool

- `ChatRequest` adds optional `tool_choice` (provider-native JSON value), forwarded to the
  OpenAI-compatible wire request.
- `ReactRunnerConfig.token_budget: Option<u64>` (tsecbench: 200000). Uses the actual provider
  `TokenUsage` after every response: `uncached_prompt + cached_prompt/10 + completion*4`.
- When the weighted budget is reached, the next ReAct step replaces all tools with a single
  `submit_final_report` tool and sends `tool_choice = function(submit_final_report)`. The
  model's tool-call arguments become the final JSON report; no more exploration/tool execution.
  If a model returns no tool call, its content is still accepted as fallback.
- This is the Gemini-advised graceful wrap-up: structured (tool args) rather than relying on
  markdown-JSON compliance.
- Also includes previous batch: compaction writeback, tools schema estimate, observation
  masking, read_artifact, lower context/steps/inline limits.
- Tests pass, clippy -D warnings pass.

## Follow-up: tiktoken-rs estimator

- `crates/context` now uses `tiktoken-rs 0.12.1` (`cl100k_base_singleton`) for
  `estimate_message_tokens` / tools-schema estimation instead of chars/4.
- This estimator is only used for compaction thresholds; billing/budget decisions continue to
  use provider-reported `usage` (as decided).
- Workspace deps: `tiktoken-rs = "0.12.1"`; clippy/tests green.
