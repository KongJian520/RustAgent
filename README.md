# ai-harness-rs

一个用 Rust 实现的模块化 AI Agent Harness 项目。

项目把微内核生命周期、模型接入、上下文管理、工具调用、执行循环、策略约束、状态存储、黑板编排与垂直领域扩展拆成独立的插件 crate，通过 TOML Profile 按需组合，并提供可插拔的 HTTP/SSE Workbench 服务与 Web 前端。

## 核心能力

- 基于 `harness-kernel` 的微内核插件架构与 `Scope` 生命周期树，支持依赖拓扑解析与热重载（`Kernel::reconcile`）。
- 支持 OpenAI 兼容的流式模型服务（内置 429/5xx 指数退避重试、并发限流与多模态图片异步编码），并内置无需 API Key 的演示模型。
- 在工具执行前加入可配置的策略检查，并内置始终开启的 JSONL 审计日志（自动对敏感字段与 Bearer/`sk-` 凭据脱敏）。
- 记录可追溯的追加式会话事件日志，同时用 SQLite 保存会话索引、计划、副作用幂等日志与运行状态。
- 基于 Blackboard（Fact / Intent / Hint）的自主探索编排，支持事实撤回、停滞质疑复核（Skeptic Review）、领域无关的 `CompletionGuard`、循环打断（Loop Breaker）和影子模式证据溯源审计（Provenance Audit）。
- 提供通用 Workbench 宿主（`harness` / `harness-app`）与独立 Cyber 垂直领域发行版（`harness-cyber` / `harness-cyber-app`、`harness-tsecbench` / `harness-tsecbench-cli`）。

## 主要组成

| 模块 | 大致职责 |
| --- | --- |
| `harness-kernel` | 插件生命周期、作用域、依赖解析、事件总线与拦截机制 |
| `harness-protocol` | 强类型 ID、消息、事件、工具、存储、策略与审计契约 |
| `harness-provider` | OpenAI 兼容流式模型适配器（含传输重试与异步图片编码）与 Demo 模型 |
| `harness-context` | 上下文组装、Token 预算与历史压缩 |
| `harness-goal` | 目标规格、验收标准、进展追踪与有界续跑策略 |
| `harness-plan` | 分泳道计划模型、依赖/WIP 调度与 `plan_read` / `plan_update` 工具 |
| `harness-effect` | 副作用幂等日志（`EffectJournal`）与执行护栏（`EffectGuard`） |
| `harness-feedback` | 工具执行后反馈规则插件 |
| `harness-skills` | 可加载技能注册表与工具 |
| `harness-tools-local` | 流式 `fs_read`、文件/搜索、进程组隔离的 `exec_command`、Artifact 分页读取与可选的交互会话 `session_*` |
| `harness-tools-jobs` | 显式后台任务管理与有界输出工具 |
| `harness-tools-workbench` | 受限脚本执行桥接工具 |
| `harness-policy` | 基于 TOML 规则的工具调用前检查 |
| `harness-storage-jsonl` | 追加式事件日志与内置异步审计落盘 |
| `harness-storage-sqlite` | 专用单写线程 SQLite 会话索引与结构化状态 |
| `harness-runner-react` | 默认 ReAct 执行循环（含流解码错误重试与 Token 预算收尾） |
| `harness-orch-blackboard` | 基于 Fact / Intent / Hint 的黑板编排、质疑复核、护栏与溯源审计 |
| `harness-runtime` (`crates/runtime`) | 无头微内核运行时宿主：`default_catalog`、`boot_kernel`、凭据存储、`cap.inbox` 与内置审计初始化 |
| `harness-server` (`crates/server`) | 可扩展的 Axum HTTP/SSE Workbench 服务、CORS 策略、流式文件上传与共享 CLI 启动参数 |
| `harness-app` (`crates/app`, bin `harness`) | 通用组合根与瘦 CLI 二进制（启动 `harness-runtime` 并托管 `harness-server`） |
| `domains/cyber/*` | Cyber 垂直领域包：`harness-domain-cyber`、`harness-domain-cyber-web`、`harness-tools-security-cli`、`harness-bench-tsecbench`、`harness-cyber-app`（bin `harness-cyber`）、`harness-tsecbench-cli`（bin `harness-tsecbench`） |
| `web/` & `domains/cyber/web/` | 通用 Workbench Web 前端与 Cyber 领域前端插件（`src/{slots,warroom,views}/`，pnpm workspace） |

## 快速开始

需要 Rust 1.85 或更新版本以及 Cargo（开发前端需要 pnpm）。

启动通用 Workbench 服务：

```bash
cargo run -p harness-app --bin harness -- --help
```

启动集成 Cyber 领域驱动的 Workbench 发行版：

```bash
cargo run -p harness-cyber-app --bin harness-cyber -- --help
```

运行无头 `harness-tsecbench` 评测驱动（先设置模型凭据）：

```bash
export DEEPSEEK_API_KEY="your-api-key"
cargo run -p harness-tsecbench-cli --bin harness-tsecbench -- --challenge-time-budget 900
```

## 配置与运行模式

`profiles/` 目录提供可叠加的配置层：

- `base.toml`：存储、上下文、模型 Provider 和默认 Runner。
- `local-coding.toml`：叠加本地工具与策略检查（默认关闭 `enable_sessions`）。
- `capabilities-optin.toml`：按需开启可选能力插件（goal / plan / effect / feedback / skills / jobs / workbench）。
- `tsecbench.toml`：用于 TSecBench 隔离评测环境（显式开启 `enable_sessions = true`、安全工具目录与 `max_steps_per_turn = 45`）。
- `cyber-docker.toml`：Docker 执行后端配置层。

可以使用 `-p/--profile` 多次传入配置层：

```bash
cargo run -p harness-tsecbench-cli --bin harness-tsecbench -- \
  -p profiles/base.toml \
  -p profiles/local-coding.toml \
  -p profiles/tsecbench.toml
```

## 状态与注意

- 策略模块用于约束工具调用，但不能替代容器、虚拟机或操作系统层面的隔离。
- `enable_sessions = true`（`session_start` / `session_send` / `session_read` / `session_close`）允许交互式长生命周期子进程，其后续 stdin 内容不经过命令级策略规则，**仅建议在可信的隔离容器/评测沙盒中开启**。
- 更完整的设计背景见 [`docs/architecture.md`](docs/architecture.md)，开发过程中的取舍见 `docs/iterations/`。
