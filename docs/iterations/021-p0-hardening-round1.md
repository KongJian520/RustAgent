# Iteration 021 — P0 hardening round 1

- SSE decoder: buffer raw bytes, split on `\n`, decode complete lines as UTF-8 (multi-byte
  chars split across TCP chunks no longer fail); `finish()` uses lossy for truncated tails.
  Regression test for Chinese split mid-character.
- ContextAssembler: compaction boundary now backs up across `Tool` messages so an
  `assistant(tool_calls)` + following tool block is never split; skip when boundary is 0/len.
  Compaction summary is emitted as `user` (and any hook-provided system summary is converted)
  so history never contains a mid-stream system message. Regression test added.
- exec_command: stdout/stderr capture capped at 1MiB, excess bytes are drained (no SIGPIPE),
  and truncation notice is added. CLI tools migration to the same helper is still pending.
- wrap-up: cancel checked before wrap_up; forced tool-choice 400 fallback retries once without
  tool_choice; terminal tool call now has a durable `tool` ack message recorded to JSONL so a
  later resume does not see a dangling tool_call. Fixed description whitespace.
- clippy pedantic / fmt / workspace tests green.
