# Iteration 018 — 失败题目自动重新入队（round-robin）

- `TsecBenchDriver::run_cancellable` 改成按轮循环：每轮按 difficulty(easy→medium→hard) +
  total_score 排序，`buffer_unordered(max_concurrent_challenges)` 并发执行；
- 一轮结束后，`outcome.solved == false` 的题目保留原 Challenge 对象并按同样优先级重新入队
  下一轮；solved 的题目不再入队；直到 pending 为空 / cancel / overall budget / max_rounds。
- `TsecBenchConfig.max_rounds: Option<usize>`（默认 None=不限轮次），CLI `--max-rounds N`。
- 一题内部维持 `--challenge-time-budget 900` 与 Cairn 分型任务超时；失败后 board 已落盘，
  下一轮 `resume` 继续。
- 测试中的 driver 一次脚本配置设为 `max_rounds: Some(1)`，保持单次断言稳定。
- fmt / clippy -D warnings / workspace tests 绿；0 个 `#[allow]`。
