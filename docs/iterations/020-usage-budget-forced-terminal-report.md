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
