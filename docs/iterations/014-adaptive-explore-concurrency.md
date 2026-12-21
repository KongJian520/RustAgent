# Iteration 014 — 自适应 explore 并发

日期：2026-12-21

`DispatcherConfig` 新增：

- `initial_parallel_explores`（默认 1）：简单题从单 worker 开始；不再一上来就铺满并发。
- `escalate_after_futile_rounds`（默认 2，0 关闭）：连续 N 次 explore 完成却**没有新 fact**
  （Abandon / 解析失败 / worker 错误都算无产出）后，并发上限内 +1，计数清零。
- `ExplorerPool` 的 `concurrency` 可变：完成一个 explore 后立即 `adapt` 调整，下一轮
  fill 立刻使用新值（尚未启动的在飞 worker 不受影响）。
- 预算触发：用了 `time_budget_secs` 的 50% 仍未完成 → 并发 +1；用到 80% → 回落到 1。
  产生新 fact 时清空 futile 计数（不因无进展计数误升级）。
- 日志 `adjusted explore concurrency` 记录 from/to/futile_rounds/produced_fact。

CLI / TsecBenchConfig 同步新增 `--initial-parallel-explores`、
`--escalate-after-futile-rounds`；TsecBench driver 透传到 DispatcherConfig。
新增 `adaptive_explore_concurrency_escalates_on_futile_rounds_and_respects_budgets`
单测覆盖阈值升级、fact 重置、半预算升级、80% 回落、threshold=0 关闭。
fmt / strict clippy / workspace tests 全绿；0 个 `#[allow]`。
