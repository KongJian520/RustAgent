# ai-harness-rs

一个用 Rust 实现的模块化 AI Agent Harness 实验项目。

项目把模型接入、上下文管理、工具调用、执行循环、策略约束、状态存储和评测驱动拆成相对独立的插件组件，再通过 TOML Profile 按需组合。

## 核心能力

- 用统一的插件接口组合不同的模型、工具、Runner 与编排器。
- 支持 OpenAI 兼容的流式模型服务（内置 429/5xx 指数退避重试与并发限流），并内置无需 API Key 的演示模型。
- 在工具执行前加入可配置的策略检查，并内置始终开启的 JSONL 审计日志（自动对敏感字段与 Bearer/`sk-` 凭据脱敏）。
- 记录可追溯的追加式会话事件日志，同时用 SQLite 保存会话索引、任务和审批等结构化状态。
- 基于 Blackboard（Fact / Intent / Hint）的自主探索编排，支持事实撤回、停滞质疑复核（Skeptic Review）、领域无关的 `CompletionGuard`、循环打断（Loop Breaker）和影子模式证据溯源审计（Provenance Audit）。
- 通过 TSecBench 适配层验证多步骤、多 Flag 自主执行场景。

## 主要组成

| 模块 | 大致职责 |
| --- | --- |
| `harness-kernel` | 插件生命周期、作用域、依赖解析、事件与拦截机制 |
| `harness-protocol` | 消息、事件、工具、存储、策略与审计脱敏等共享契约 |
| `harness-provider` | OpenAI 兼容的流式模型适配器（含传输层重试）与 Demo 模型 |
| `harness-context` | 上下文组装、Token 预算与历史压缩 |
| `harness-tools-local` | 文件、搜索、进程组隔离的 `exec_command`、Artifact 分页读取与可选的持久化交互会话 `session_*` |
| `harness-tools-security-cli` | 面向安全评测的懒加载 CLI 工具目录 |
| `harness-policy` | 基于 TOML 规则的工具调用前检查 |
| `harness-storage-jsonl` | 追加式事件日志（带会话锁表上限淘汰）与内置审计落盘 |
| `harness-storage-sqlite` | 会话索引、任务和审批等结构化状态 |
| `harness-runner-react` | 默认的 ReAct 执行循环（含流解码错误独立重试与 Token 预算收尾） |
| `harness-orch-blackboard` | 基于 Fact / Intent / Hint 的黑板编排、质疑复核、护栏与领域战术提示 |
| `harness-bench-tsecbench` | TSecBench 客户端、多 Flag 进度守卫与评测驱动 |

## 快速开始

需要 Rust 1.85 或更新版本，以及 Cargo。

当前 CLI 提供 `tsecbench` 评测驱动。先设置模型网关/凭据，再查看参数：

```bash
export DEEPSEEK_API_KEY="your-api-key"
cargo run -p ai-harness -- tsecbench --help
```

典型运行（模型地址/模型名通过 `AI_HARNESS_MODEL_BASE_URL` / `AI_HARNESS_MODEL` 等环境变量或 Profile 配置）：

```bash
cargo run -p ai-harness -- tsecbench --challenge-time-budget 900
```

## 配置与运行模式

`profiles/` 目录提供可叠加的配置层：

- `base.toml`：存储、上下文、模型 Provider 和默认 Runner。
- `local-coding.toml`：叠加本地工具与策略检查（默认关闭 `enable_sessions`）。
- `tsecbench.toml`：用于 TSecBench 隔离评测环境（显式开启 `enable_sessions = true`、安全工具目录与 `max_steps_per_turn = 45`）。

可以使用 `-p/--profile` 多次传入配置层：

```bash
cargo run -p ai-harness -- tsecbench \
  -p profiles/base.toml \
  -p profiles/local-coding.toml \
  -p profiles/tsecbench.toml
```

## 状态与注意

- 策略模块用于约束工具调用，但不能替代容器、虚拟机或操作系统层面的隔离。
- `enable_sessions = true`（`session_start` / `session_send` / `session_read` / `session_close`）允许交互式长生命周期子进程，其后续 stdin 内容不经过命令级策略规则，**仅建议在可信的隔离容器/评测沙盒中开启**。
- 更完整的设计背景见 [`docs/architecture.md`](docs/architecture.md)，开发过程中的取舍见 `docs/iterations/`。
