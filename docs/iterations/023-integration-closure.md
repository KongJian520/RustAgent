# Iteration 023 — 上层接线收口

日期：2026-12-23

本轮把 WP1–WP7 的底层原语接入现有 blackboard、workbench 和 app 装配链路，默认 profile 行为不变。

## 1. Blackboard（WP1 / WP2 / WP6）

- `Intent` 新增的 `lane / after / waiting_on / plan_item_id` 现在参与实际调度：
  - reason 输出可以携带这些可选字段；`Board::add_intent_with_plan` 校验依赖存在性与 plan id 唯一性；
  - `Board::next_claimable_intent` 跳过未满足 `after`、带 `waiting_on`、或 lane WIP 已满的 Intent；
  - `claim_intent` 也做相同依赖/等待校验；`claim_intent_with_limit` 增加 per-lane WIP；
  - `DispatcherConfig::max_in_progress_per_lane` 默认 1；旧的无 lane Intent 不受 lane 限制；
  - `clear_intent_waiting` 提供等待条件解除入口。
- `TaskKind::Reason` 的 worker scope 现在显式安装 `ToolCapability::none()`；tool registry 是 deny-all
  的过滤视图，不再只靠提示词/BeforeToolHook 拒绝工具。
- `DispatcherConfig` 增加 `goal_tracker` 与 `inbox`：
  - guard 产生外部事实 → `GoalTracker` Advanced + `SessionInbox` 通知；
  - guard 拒绝提前完成 → GoalTracker Stalled + inbox 拒绝通知；
  - 新确认事实 / 无新事实的 explore → goal advanced/stalled；
  - guard `live clue` 新条目 → goal advanced + inbox ControlMessage（带 dedupe key）。
- `BlackboardOrchestrator` 会从 scope 自动解析 `GoalTracker` / `SessionInbox` 填充未显式设置的配置，
  因此 app 的 opt-in profile（以及通过 app 启动的 TSecBench）可以自动获得 gate/通知桥。

## 2. Workbench（WP4a）

- `ToolExecContext` 新增 `interceptors: Option<InterceptorRegistry>`；runner 在串行/并行工具路径都填入
  agent scope 的 interceptor registry。
- workbench bridge 使用 `start_bridge_with_hooks`，每个子调用：
  - 经 `ToolRegistry` 解析（保留 capability ceiling）；
  - 执行 `BeforeToolHook`（包括全局 policy）；
  - 执行工具；
  - 执行 `AfterToolHook`（包括 feedback / loop breaker / provenance 等）。
- 子调用仍保持 depth=1、max_subcalls、输出截断与令牌校验。

## 3. Dynamic state、压缩器、持久化（WP2 / WP3 / WP5）

- `harness-plan` 新增 `PlanContextInterceptor`，自动把 `PlanState::render_compact_summary`
  注入 `ContextSectionKind::DynamicState`（空 plan 不注入）；app 的 plan 挂载自动安装。
- 新增可选 `context.model_compactor` 插件：`OnCompactionHook` 经当前 model provider 生成结构化状态摘要，
  失败/空摘要回退到原来的结构化 fallback；`app.catalog` 已注册，`base.toml` 关闭，opt-in profile 开启。
- `StateStore` 新增 namespaced runtime-state KV：
  `load_runtime_state(namespace,key)` / `save_runtime_state(namespace,key,value)`；sqlite 实现
  `runtime_state` 表。
- `SessionInbox` 支持 attach persistence / restore / flush；`JobManager` 支持
  `with_state_store` / `restore_from_state_store` / `flush_persistence`。恢复时非终态 Job 标记 `Lost`。
- app capabilities 在启用 inbox/jobs 且存在 `StateStore` 时自动 attach + restore；
  新增 inbox 跨 kernel 重启 SQLite E2E 和 job snapshot 单测。

## 4. 具体工具（WP4b）与 TSecBench 接入

- 显式 `EffectClass::SideEffecting` + 业务 `idempotency_key`：
  - `fs_write`：session + path + append/overwrite + content；
  - `fs_edit`：session + path + old/new + replace_all；
  - `exec_command`：session + program + args + cwd + stdin（忽略 timeout）；
  - `session_start` / `session_send`：稳定业务字段摘要；
  - `workbench_run`：从 Idempotent 改为 SideEffecting，可使用可选 `operation_id` 区分有意重复运行；
  - `submit_flag`：session + unique_code + normalized flag。
- TSecBench 通过 app 的 opt-in profile 获得同一套 GoalTracker / SessionInbox / EffectGuard：
  blackboard 自动解析 scope 中的 Goal/Inbox，runner 的 tool path 已解析 EffectGuard；
  `submit_flag` 也已接入 EffectGuard 业务键。

## 验证

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace --no-fail-fast`
- 新增回归覆盖：board gating、guard→goal/inbox bridge、bridge before/after hooks、
  plan DynamicState 注入、model compactor 单测、inbox SQLite 重启恢复、job snapshot roundtrip。

## 仍未收口（显式记录）

- `ToolCapability` 快照随 session/agent 持久化并在 resume/fork 恢复：当前没有统一的 session
  resume 入口；本轮只实现了 worker scope 的即时 none/filtered capability 与 StateStore KV 基础，
  尚未接出完整的 capability snapshot 恢复链路。
- TSecBench 的 opt-in 通用能力回归目前由底层 dispatcher/runner 测试覆盖，尚未新增独立跑靶场的
  专用回归用例；默认 TSecBench profile 仍不启用这些可选能力。
- 具体工具的效果分类已覆盖文件/进程/会话/workbench/submit_flag 主路径；`cli_tools` 的每个
  静态工具仍依赖默认 `ReadOnly/Pure` 或非只读 `SideEffecting` 规则，没有再逐个定义业务键。
