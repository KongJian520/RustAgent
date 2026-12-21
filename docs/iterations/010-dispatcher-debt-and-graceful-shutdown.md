# Iteration 010 — Dispatcher 拆分 + 优雅停机 / 取消

日期：2026-12-21

## Dispatcher 债务

- `run()` 从 300+ 行拆为 `execute_bootstrap` / `execute_reason` / `execute_explore_batch`
  三个 handler，以及 `announce_dispatch` / `announce_stop` 两个状态报告 helper；
  移除 `#[expect(clippy::too_many_lines)]`。
- 去除 `board.rs` 与 `dispatcher.rs` 的 cast `#[expect]`（改 `i64::try_from` / `u64::try_from`）。
  全仓仅剩 `context/src/lib.rs` 的 1 个原有 `#[expect]`（float token 阈值）。
- 无任何 `#[allow]`。

## 取消 / 优雅停机

- `TsecBenchDriver::run_cancellable(selection, limit, Option<CancellationToken>)`
  - `run()` 变成其 None-cancel 包装；
  - 在 `solve` 中 `tokio::select!` 竞争 `orchestrator.run(...)` 与 cancel：
    取消时保存当前 board 快照并返回 `DriverError::Cancelled`；
  - `run_one` 照旧 finally-式 `submit_flag` 注销 + `close_challenge` + 对账；
  - 循环在下一个 challenge 前检查 cancel；`TsecBenchSummary.cancelled` 记录是否取消。
- `app` 的 tsecbench 模式：spawn 信号任务监听 Ctrl-C 与 SIGTERM，触发 `CancellationToken`；
  调用 `run_cancellable`，因此 `docker stop`/Ctrl-C 会释放当前靶场容器、留 board 快照、
  写 summary 后退出。
- 新测试 `cancellation_during_solve_saves_board_and_closes_challenge_container`：
  挂起 orchestrator → 250ms 后 cancel → 3 秒内返回、close 调用一次、容器 status stopped、
  board 文件存在、summary.cancelled=true。
- `solve()` 又超过 100 行 → 抽出 `prepare_board`（load/resume/释放过期 claim）；
  补 `# Errors` 文档。严格 clippy 恢复 exit 0。

## 备注

- 昨晚的 TSecBench v1 任务已过期（API 返回 409 `invalid_state: task ... already finished`）。
  当前平台成绩停在 26/63、26 flags、7900 分。需要新建一次评测任务才能继续跑分。
- 镜像尚未用本轮最新代码重建。
