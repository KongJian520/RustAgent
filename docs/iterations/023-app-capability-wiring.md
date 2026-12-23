# Iteration 023 — app 可选能力接入

日期：2026-12-23

## 目标

把已经落地的通用 capability 从库/runner 层接到组合根，但**不改变默认行为**。默认 profile
不挂载新 capability；需要一个显式 opt-in profile 才能启用。

## 改动

- `crates/app` 的 `default_catalog()` 注册 `feedback.default` 与 `app.capabilities`。
- `app.capabilities`（`RuntimeCapabilitiesPlugin`）按配置独立挂载：
  - `inbox` → 共享 `SessionInbox`；
  - `effects` → `EffectGuard`（可选 SQLite journal 或内存 journal）；
  - `goal` → `GoalTracker`（statement/criteria/continuation 配置）；
  - `plan` → `plan_read` / `plan_update` 工具（进程内 `InMemoryPlanStore`）；
  - `jobs` → `job_start/status/list/wait/cancel`（与 inbox 联动）；
  - `workbench` → `workbench_run`（脚本目录默认为 workspace 下 `.harness/workbench`，
    可选 tool bridge）。
- `FeedbackPlugin` 修正为 `scope.intercept_global::<AfterToolHook>`；原先只注册在插件自己的
  interceptor scope，runner 的 agent scope 看不见。插件由 profile entry 的 `enabled` 控制挂载，
  内部 `FeedbackConfig.enabled` 不再阻断。
- `profiles/base.toml` 显式保留两个可选插件 disabled；新增
  `profiles/capabilities-optin.toml`，可叠在 base + local-coding 之后显式开启。
- `boot_kernel_with_catalog` 暴露给集成测试/嵌入方；`boot_kernel` 仍走 `default_catalog()`。

## 使用

profile 叠加示例：

```text
--profile profiles/base.toml
--profile profiles/local-coding.toml
--profile profiles/capabilities-optin.toml
```

opt-in profile 中可删除/关闭任意一段来缩小启用范围；`plan` / `jobs` / `workbench` 需要
`tools.local`。路径相对活动 workspace root 解析。

## 集成测试

`crates/app/tests/e2e_capabilities.rs`：

1. 使用真实 `profiles/capabilities-optin.toml` + `default_catalog()` + 脚本化 provider，从
   `boot_kernel_with_catalog` 启动，runner 实际调用 `plan_update` / `fs_write`：
   验证 opt-in 工具已注册、`GoalTracker` 动态状态进入系统上下文、`SessionInbox` 控制消息被注入、
   工具调用被计为无进展、最终 turn 完成；
2. 启用带规则的 `feedback.default`，验证 AfterToolHook 全局生效，工具反馈进入下一次模型请求；
3. 验证 `profiles/base.toml` 中两个可选插件均为 disabled。

## 已知边界

- `plan` 使用 `InMemoryPlanStore`，跨进程重启不保存；后续可换成 SQLite store。
- `GoalTracker` / `SessionInbox` / `EffectGuard` 挂在 kernel scope；并发多 session 使用同一
  global tracker 时需要后续按 session 派生（当前 opt-in 面向单 agent local profile）。
- `workbench` 不是 OS 沙箱；bridge 默认关闭。
- 默认 profile、默认 TSecBench 行为不变。
