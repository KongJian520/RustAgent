# Iteration 013 — Explore 流式调度（FuturesUnordered 池）

日期：2026-12-21

- 删除 `execute_explore_batch` 的 `join_all` 整批屏障；新增 `ExplorePool`（基于
  `futures_util::stream::FuturesUnordered`）维持至多 `max_parallel_explores` 个在飞
  explore worker。
- 每个 explore worker：claim 后立即渲染 prompt 并 push 进池；`pool.next().await`
  一完成就立刻 `apply_explore_outcome` 写回 board、记录 TaskRecord、更新状态文件，
  然后同轮检查空槽位并继续 claim 下一个 open intent（无需等待慢 worker）。
- 仍保持 Dispatcher 单写者：
  - 只有池清空时才做 bootstrap / reason（reason 仍要求 `last_reason_revision` 过期且
    没有遗留 claimed，保持原有“先 reason 再开新方向”语义）；
  - 池非空时只做 apply + 补位，不会并发 reason。
- 预算/迭代上限：
  - 到达 `time_budget_secs` / `max_iterations` 后不再补位，等待在飞 worker 结束并
    处理结果；若期间完成则 Completed，否则在池空后以 TimeBudget/MaxIterations 停；
  - iterations 现在按每个被 dispatch 的 worker 计（与协议注释 “dispatched tasks per run” 对齐）。
- 新增测试 `streaming_explore_records_fast_results_and_refills_slots_before_slow_worker_finishes`：
  i1 立即完成、i2 被 Notify 门控、并发=2；断言 i2 未释放时 i3 已被补位且状态文件
  已记录 `facts=4 / tasks_done=2 / state=between_tasks`，随后释放 i2 正常 reason→completed。
- fmt / clippy -D warnings / workspace tests 全绿；0 个 `#[allow]`。
