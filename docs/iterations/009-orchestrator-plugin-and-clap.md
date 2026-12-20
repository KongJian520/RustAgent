# Iteration 009 — 债务清理：Orchestrator 契约/插件化 + clap CLI

日期：2026-12-20

## 结构债务 1：bench 直接依赖 orch crate

- 把编排契约从 `harness-orch-blackboard` 移到 `harness-protocol::orchestration`：
  `Orchestrator` trait（`run(&mut Board, &DispatcherConfig) -> RunReport`）、
  `DispatcherConfig` / `TaskExecutor` / `TaskRequest` / `RunReport` / `StopRecord` /
  `OrchestrationError` 以及 `load_board` / `save_board` 快照工具。
  `harness-protocol::capability::ORCHESTRATOR = "harness.orch.orchestrator"`。
- `harness-orch-blackboard` 新增 `BlackboardPlugin`（plugin id `orch.blackboard`）：
  manifest 声明 provides ORCHESTRATOR + requires AGENT_RUNNER；mount 时 resolve
  `dyn AgentRunner` 并 provide `dyn Orchestrator`（内部用 RunnerTaskExecutor）。
- `app` 的 `default_catalog()` 注册 `BlackboardPlugin`；`profiles/tsecbench.toml` 启用它。
- `TsecBenchDriver` 改为持有 `Arc<dyn Orchestrator>` 并调用 trait，不再依赖
  `harness-orch-blackboard`（该依赖已从 normal deps 删除，仅测试用 dev-dep）。
- `app` 通过 `root.require::<dyn Orchestrator>()` 取服务；不再手工构造执行器。
- 全 workspace test + `clippy -D warnings` 通过。

## 结构债务 2：app 手写 CLI

- 引入 `clap 4 (derive)`：`Cli` / `ConsoleArgs` / `Command::Tsecbench(TsecArgs)`。
  删除约 200 行手写的 `parse_args`、`parse_tsec_args`、`next_value`、`print_help`、
  `print_tsec_help`；`--help/--version` 与重复参数语义交给 clap。
- 修正一个测试并发 bug：`TempEnv` 用 pid+原子序号生成临时目录（此前 SystemTime nanos
  偶发冲突导致 SQLite database locked）。

## 剩余债务

- `dispatcher::run()` 仍超过 100 行的 `#[expect(clippy::too_many_lines)]`（未拆分支函数）。
- 懒加载目录还没有 ReactRunner 级 e2e；`context` 的 1 个旧 `#[expect]` 仍保留。
- 最大文件重构（react/sqlite/scope/fs_tools）未做。
