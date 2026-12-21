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

## P0-2/P0-3 + small P1 follow-ups

- LocalToolRegistry per-scope overlay: child registry has independent visible map, shares catalog via
  Arc, parent fallback in `get/specs`; child gets new `tool_search/load/unload` meta-tools bound by
  Weak to the child. RunnerTaskExecutor installs it as worker-scope local `dyn ToolRegistry`.
  Regression test: worker A load/unload does not affect sibling B/base.
- cli_tools.rs now delegates to ExecCommandTool (shared process-wrap, timeout/cancel, bounded
  capture). `shell.rs` deleted (dead ShellExecTool and tests removed).
- read_artifact paging now reads a few extra bytes and returns a valid UTF-8 prefix so it never
  splits multibyte chars.
- FallbackWorkspace::resolve_path now lexically collapses `..` before the boundary check.
- README updated: web/demo CLI instructions removed; tsecbench-only usage documented.
- fmt / strict clippy / workspace tests green.

## P1 follow-ups (part 2)

- JsonlAuditSink: `write` now enqueues to an unbounded channel; a dedicated named OS thread
  owns the File + BufWriter. `AuditSink::flush` default added; `flush_audit_sink()` called in
  main after tsecbench returns so shutdown persists last records.
- Artifacts are namespaced by challenge workspace root (`artifacts_dir/<workspace>/...`);
  read_artifact resolves relative names inside that namespace and canonicalize-prefix checks
  reject cross-challenge absolute paths. Tests updated.

## P1 follow-ups (part 3)

- Provider retry: semaphore permit now acquired per send inside send_with_retry (dropped during
  backoff, returned to stream task), Retry-After honored, small local-time jitter added.
- Runner: retryable model errors (including mid-stream read errors) retry the whole model step
  up to 3 attempts with 250ms/500ms backoff; stream is not applied to history/tools until fully
  received, so retry is side-effect-free.
- JsonlEventLogStore: per-session write mutex sharding (HashMap<SessionId, Arc<Mutex<()>>>)
  instead of one global lock.
