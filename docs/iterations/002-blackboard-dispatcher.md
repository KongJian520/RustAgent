# Iteration 002 — 思考层：黑板模型 + 状态驱动 Dispatcher

日期：2026-12-20

## 假设

Cairn 真正值得借鉴的不是多 Agent 角色，而是「共享图是唯一记忆，调度从图状态推导」。
在已有 tools/policy 之上，加入 Fact / Intent / Hint 黑板与顺序 Dispatcher，先把
`bootstrap → reason → explore → reason → … → complete` 的闭环跑通。

## 变更

- `crates/protocol/src/board.rs`（`harness_protocol::{Board, Fact, Intent, IntentStatus, Hint, Completion, TaskKind}`）
  - 纯领域模型 + 不变量：初始 fact `f1` 代表 origin；Intent 必须引用已存在 fact；
    `Open → Claimed → Concluded | Abandoned`；claim 带 worker 与 lease 过期时间；
    完成必须引用已确认 facts；所有变更递增 `revision`。
  - `reclaim_expired(now_ms)` 将过期 lease 退回 Open。
- 新增 `crates/orch/blackboard`（`harness-orch-blackboard`）
  - `prompts.rs` + `prompts/*.md`：bootstrap / reason / explore 三套独立 prompt 模板；
    每次任务都注入完整黑板快照（facts、intents 状态、hints、origin、goal）。
  - `parse.rs`：容忍 ```json 围栏/前后缀文字的 JSON 提取；三种任务的输出契约校验
    （`complete` / `fact` / `intents` / `abandon` / noop）。
  - `dispatcher.rs`：顺序状态机（单 writer）：
    - 初始且 `bootstrap_enabled` → 一次 bootstrap；
    - 每次 `revision` 变化后先 reason（单并发），reason 产出的 intents 被截断到
      `max_intents_per_reason` 并校验来源 fact；
    - 否则认领最早 open intent 执行 explore，成功则 `conclude_intent` 产出新 fact，
      失败/无法解析则 abandon 并继续，不死循环；
    - 没有 open intent 且当前 revision 已经 reason 过 → `NoProgress` 停止；
    - 记录每个任务的 kind/ok/error/raw_output/elapsed_ms 与 `StopReason`。
  - `executor.rs`：`RunnerTaskExecutor` 把任务交给内核的 `AgentRunner`（默认 ReAct），
    每次 fork 独立 Scope + 全新 SessionId，保证 worker 之间上下文隔离。
  - `store.rs`：Board JSON 快照原子落盘 / 读取。
- 新增测试：
  - `crates/orch/blackboard/tests/dispatcher_flow.rs`（脚本化 TaskExecutor）：完整闭环、
    intent 上限与 abandon、解析失败停止、未知 fact 报错、快照落盘。
  - `crates/app/tests/e2e_blackboard.rs`：脚本化 `ModelProvider` 驱动 **真实**
    `ReactRunner + tools.local + policy.default + 存储 + Dispatcher`；bootstrap 用
    `shell_exec` 真的在 workspace 写出 flag 文件，explore 用 `fs_read` 验证，最终
    completion 引用 f2/f3；验证 4 个任务各自独立 session（4 个 JSONL 文件）。

## 验证

- `cargo test -p harness-orch-blackboard -p harness-tools-local -p harness-policy -p ai-harness` 全绿。
- （待做）并发 explore / reason-hint 交互 / Web 面板 / TSecBench 适配器。

## 已知边界

- 当前 Dispatcher 是顺序执行（一次一个 explore）；`max_parallel` 尚未实现。
- 没有 conclude 二次收尾（超时强制总结）；执行器把失败直接作为 abandon 处理。
- 黑板尚未注册成 kernel 插件，也没有 Web UI 面板与 CLI 入口；由上层库调用。
- 输出契约解析失败是安全的（不会污染图），但会造成一次无效任务。
