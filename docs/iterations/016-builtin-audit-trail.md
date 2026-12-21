# Iteration 016 — 内建审计（必装，不是插件）+ 当前全放行

日期：2026-12-21

## 审计是 harness 内建组件

- `harness-protocol::audit`：`AuditRecord { timestamp_ms, kind, session_id?, agent_id?, scope_id?, data }`、
  `AuditSink` trait、进程级 `install_audit_sink`（OnceLock，首个安装生效）、
  `record_audit(...)`、`record_audit_envelope(...)`。不是 plugin capability，profile 关不掉。
- `harness-storage-jsonl::JsonlAuditSink`：只追加 JSONL，写文件用进程内 `Mutex<File>`+flush。
  不做 hash chain/signature（只有 harness 能写，AI 不能触达）。
- `ai-harness::init_builtin_audit(path)`：在 `main()` 解析命令后、boot 之前**无条件**调用；
  路径 `AI_HARNESS_AUDIT_LOG` 或默认 `.harness/audit.jsonl`。Docker entrypoint 设置
  `AI_HARNESS_AUDIT_LOG=/var/lib/ai-harness/audit.jsonl`。
- `boot_kernel` 在安装 sink 时订阅 `KernelEvent`（`ScopeForked/ScopeDisposed/PluginMounted/
  PluginDisposed/ProfileReconciled`），转成 `kernel.<type>` 的审计记录；在 reconcile 前订阅，
  能收到启动期的挂载事件。

## 已记录的事件（`kind`）

- 所有 durable `HarnessEvent`（`record_durable` 里同步写 audit）：
  `harness.turn_started`, `harness.message_recorded`, `harness.turn_finished`,
  `harness.tool_call_started`（含工具名+参数）, `harness.tool_call_finished`。
- 模型调用：`model.call.started`（provider/model/messages/tool_specs 数）、
  `model.call.failed`（错误）、`model.call.finished`（finish_reason/usage/输出字数/工具调用数）。
- 被 policy 拦截的工具调用：`tool.blocked`（call_id/tool/arguments/reason/status）。
- 黑板调度：`dispatcher.dispatch`（task/intent/tasks_done/facts/intents）、
  `dispatcher.task_finished`（ok/elapsed/error/record）、`dispatcher.stopped`。
- TSecBench：`tsecbench.challenge.finished`（完整 `ChallengeOutcome`）。
- Kernel：`kernel.scope_forked`, `kernel.scope_disposed`, `kernel.plugin_mounted`,
  `kernel.plugin_disposed`, `kernel.profile_reconciled`。

## 当前全放行

- `policy.tsecbench.toml`：`default_action = "allow"`（移除了 deny 规则）。
- `policy.toml`：同样 `default_action = "allow"`，删除了旧规则；
  `profiles/local-coding.toml` 的 `unattended_ask_action` 也改为 allow。
  审计记录不受影响。

## 验证

- 新增 `JsonlAuditSink` 单测；e2e `builtin_audit_records_model_tool_and_policy_block_events`
  验证 model/tool/turn/policy-block 都写入 audit.jsonl。
- `cargo fmt --check` / `clippy --workspace --all-targets -- -D warnings` / `cargo test --workspace`
  全绿；0 个 `#[allow]`。
