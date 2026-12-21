# Iteration 019 — Token economy: compaction writeback + observation masking + artifact reader

- Fixed runner bug: `ContextAssembler.assemble` got `history.clone()`, compacted its local copy,
  but runner kept the original. Now runner writes `req.messages[1..]` back into its history, so
  compaction happens once and the compacted history is reused by subsequent steps (preserves
  prompt-cache prefix instead of rebuilding a changing summary every step).
- Context estimates now include `tools` JSON schemas.
- Before fallback compaction, Observation Masking runs: old `Tool` messages whose content points
  at a full-output artifact are replaced with a tiny `[old tool output omitted ...]` pointer,
  keeping the last `keep_recent_messages` tool outputs intact.
- TSecBench profile: `context.max_context_tokens 128000 → 48000`,
  `max_steps_per_turn 80 → 30`, `max_inline_output_bytes 16384 → 4096`
  (truncate_middle already keeps head+tail around the marker).
- New always-visible `read_artifact` tool: paged byte-range reader (default 4KB, max 16KB,
  returns next_offset/eof) constrained to the artifacts directory; safe path canonicalization.
- Tests: masking regression; read_artifact paging + escape rejection; existing workspace suite.
- fmt / strict clippy / cargo test --workspace green; 0 allow.
