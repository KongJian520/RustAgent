# Iteration 017 — Cairn 分型超时 + 难度优先扫描

日期：2026-12-21

- 去掉原来的统一 `task_time_budget_secs`，按 Cairn 示例配置拆分：
  - `bootstrap_timeout_secs=120`，`bootstrap_conclude_timeout_secs=30`
  - `reason_timeout_secs=45`，**reason 超时直接失败，不进入 conclude**
  - `explore_timeout_secs=600`，`explore_conclude_timeout_secs=120`
- 默认值写在 `DispatcherConfig` / `TsecBenchConfig`，CLI 增加
  `--bootstrap-timeout / --bootstrap-conclude-timeout / --reason-timeout /
   --explore-timeout / --explore-conclude-timeout`（0/None 禁用）。删除了
  `--task-time-budget`。
- `TaskRequest` 增加 `conclude_timeout`。`RunnerTaskExecutor` 超时后只有存在
  conclude_timeout 才走同 session conclude（bootstrap/explore），reason 直接返回超时错误。
- 外层 `call_executor` 安全超时从 `limit+60s` 改为
  `limit + conclude_timeout + 15s`，不会再把 120s explore conclude 拦腰截断。
- TSecBench 选出的未完成题目按 difficulty（easy→medium→hard）再按 total_score 排序，
  先快速处理简单题。
- 本轮只完成 timeout 语义与顺序；`exec_command` 的 10s cmd_session/后台通知仍是后续待做。
- 测试新增：各型默认超时与 reason 无 conclude；fmt/clippy/tests 全绿；0 allow。
