# ai-harness-rs 架构（当前实现）

本仓库是一个以 `harness-kernel` 为微内核的模块化 Rust Agent Harness（25 个工作区 crate，Edition 2024，MSRV 1.85）。
插件通过 TOML Profile 声明式组合，`Scope` 树提供 capability 解析、拦截器、取消与生命周期管理；通用宿主 `ai-harness`
内嵌 Axum HTTP/SSE Workbench 服务与可插拔 `SessionDriver`，垂直领域（如 Cyber）作为独立工作区包扩展。

## crate 分层

### 微内核与共享契约
- `crates/kernel` — 插件生命周期、`Scope` 树、事件总线、拦截器链与重配置（`Kernel::reconcile`）
- `crates/protocol` — 强类型 ID、消息/模型、工具、上下文、审计、目标、策略与存储契约

### 基础能力插件
- `crates/provider` — OpenAI 兼容流式 provider（重试、SSE、多模态图片异步编码、prompt-cache usage 解析）与 Demo 模型
- `crates/context` — `ContextAssembler`、token 估算（`tiktoken-rs`）、compaction 与 observation masking
- `crates/policy` — 基于 TOML 规则的 tool-call 前策略检查
- `crates/storage/jsonl` — 追加式 JSONL 事件日志与内建异步审计 sink
- `crates/storage/sqlite` — 基于专用单写线程的 SQLite 会话索引与运行状态存储
- `crates/goal` — 目标规格、验收标准、进展追踪与有界续跑策略
- `crates/plan` — 分泳道计划模型、依赖/WIP 调度、内存/SQLite 存储与 `plan_read` / `plan_update` 工具
- `crates/effect` — 副作用幂等日志（`EffectJournal`）与单所有权执行护栏（`EffectGuard`）
- `crates/feedback` — 工具执行后反馈规则插件
- `crates/skills` — 可加载技能注册表与工具

### 工具、执行循环与编排
- `crates/tools/local` — 本地通用工具：流式 `fs_read`、文件读写编辑/搜索、`exec_command`（argv 直执）、artifact、懒加载 catalog 与可选交互会话 `session_*`
- `crates/tools/jobs` — 显式后台任务管理与有界输出工具
- `crates/tools/workbench` — 受限脚本执行桥接工具
- `crates/runner/react` — 默认 ReAct 循环、并发/串行工具调度与 usage 预算/收尾
- `crates/orch/blackboard` — Fact/Intent/Hint 黑板编排（Bootstrap / Reason / Explore）、质疑复核、循环打断与证据溯源审计

### 应用宿主与测试
- `crates/app` (`ai-harness`) — 通用组合根、CLI 与 Axum HTTP/SSE Workbench 服务（默认注册 `chat` 驱动）
- `crates/testing` — 跨插件契约测试辅助与模拟组件
- `web/` — 通用 Workbench 前端（pnpm workspace + Vite + React）

### Cyber 垂直领域扩展（`domains/cyber/`）
- `domains/cyber/crates/domain-cyber` — 领域无关内核之上的 Cyber 规则与战术提示
- `domains/cyber/crates/domain-cyber-web` — 注册到 Workbench 的 Cyber `SessionDriver`、旗标/战情室路由与投影
- `domains/cyber/crates/tools-security-cli` — 面向安全评测的懒加载 CLI 工具目录
- `domains/cyber/crates/bench-tsecbench` — TSecBench API 客户端、进度守卫与评测驱动
- `domains/cyber/crates/app-cyber` (`ai-harness-cyber`) — 集成 Cyber 领域驱动与工具的 Workbench 发行版入口
- `domains/cyber/crates/tsecbench-cli` (`tsecbench-runner`) — 无头 TSecBench 评测 CLI
- `domains/cyber/web/` — Cyber Workbench 前端插件包

## 依赖规则

- 方向：`kernel` ← `protocol` ← 基础/工具/编排插件 crate ← `app` / `domains/*` 组合根。
- 插件之间只通过 `harness-protocol` 中的 trait / capability 和事件/拦截器交互，禁止跨插件直接依赖。
- 领域专属代码统一放入 `domains/<name>/`，不污染核心 `crates/`。
- `anyhow` 仅用于二进制入口 crate（`ai-harness`、`ai-harness-cyber`、`tsecbench-runner`）；库 crate 统一使用 `thiserror` 结构化错误。

## 运行形态

- Profiles：`profiles/base.toml`、`local-coding.toml`、`capabilities-optin.toml`、`tsecbench.toml`、`cyber-docker.toml`。
- 通用 Workbench 服务通过 `SessionDirectory` 单锁管理会话与背景事件路由，快照通过临时文件 + `rename` 原子落盘并在脱锁后异步写入。
- 审计是内建 `AuditSink`（非插件），二进制无条件安装；JSONL 写入独立线程并在退出前 flush。
- 同一 challenge 的并行 explore 使用 per-worker `Scope` 的 `ToolRegistry` overlay 与 artifact namespace 隔离。
