# ai-harness-rs 架构（当前实现）

本仓库是一个以 `harness-kernel` 为微内核的 Rust Agent Harness。插件通过 TOML Profile 声明式组合；
`Scope` 树提供 capability 解析、拦截器、取消与生命周期管理。当前 CLI 只保留 `tsecbench` 评测驱动，
Web 控制台已经删除。

## crate 分层

- `crates/kernel` — 插件生命周期、`Scope`、事件总线、重配置（`Kernel::reconcile`）
- `crates/protocol` — 共享契约：消息/模型、工具、上下文、审计、存储接口
- `crates/context` — `ContextAssembler`、token 估算（tiktoken-rs）、compaction、observation masking
- `crates/provider` — OpenAI 兼容流式 provider（重试、SSE、prompt-cache usage 解析）
- `crates/policy` — 基于 TOML 规则的 tool-call 前策略检查
- `crates/runner/react` — ReAct 循环、工具调用（Parallel 批次并发）与 usage 预算/wrap-up
- `crates/tools/local` — 本地通用工具：文件、`exec_command`（argv 直执）、artifact、懒加载 catalog
- `crates/storage/jsonl` — JSONL 事件日志 + 异步审计 sink
- `crates/storage/sqlite` — SQLite 会话索引与状态
- `crates/orch/blackboard` — Fact/Intent/Hint 黑板调度（Bootstrap / Reason / Explore）
- `crates/bench/tsecbench` — TSecBench 客户端与评测驱动
- `crates/app` — 唯一组合根、默认插件 catalog、`boot_kernel`

## 依赖规则

- 方向：`kernel` ← `protocol` ← 插件 crate ← `app`；插件之间只通过 protocol 中的 trait / capability 交互。
- 新增编排器放到 `crates/orch/<name>`；新增垂直工具集放到 `crates/tools/<name>`。
- `kernel` 不包含 LLM、工具、调度等业务逻辑。
- 多个 provider 的凭据/并发等通过 `profiles/*.toml` 配置。

## 运行形态

- Profiles：`profiles/base.toml`、`local-coding.toml`、`tsecbench.toml`。
- TSecBench 使用容器内 `/workspace` 与 `/var/lib/ai-harness`（state、audit、artifacts、boards）。
- 审计是内建 `AuditSink`（非插件），main 无条件安装；JSONL 异步写入并在 main 退出前 flush。
- 同一 challenge 的并行 explore 需要 per-worker `Scope` 的 `ToolRegistry` overlay 与 artifact namespace 隔离。
