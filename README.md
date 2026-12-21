# ai-harness-rs

一个用 Rust 实现的模块化 AI Agent Harness 实验项目。

项目尝试把模型接入、上下文管理、工具调用、执行循环、策略约束、状态存储和控制台拆成相对独立的组件，再通过 TOML Profile 按需组合。它目前更像一个仍在演进中的 Agent 运行框架，而不是面向最终用户的成品应用；模块划分、配置项和接口都可能继续调整。

## 目前关注的方向

- 用统一的插件接口组合不同的模型、工具和 Runner。
- 支持 OpenAI 兼容的流式模型服务，并内置无需 API Key 的演示模型。
- 在工具执行前加入可配置的策略检查，让自动化与人工确认之间有明确的边界。
- 记录可追溯的运行轨迹，同时为会话索引和恢复保留结构化状态。
- 提供简单的 Web 控制台，方便观察会话、工具调用和运行状态。
- 通过 TSecBench 适配层验证多步骤、自主执行场景。

## 主要组成

| 模块 | 大致职责 |
| --- | --- |
| `harness-kernel` | 插件生命周期、作用域、依赖解析、事件与拦截机制 |
| `harness-protocol` | 消息、事件、工具、存储和策略等共享接口 |
| `harness-provider` | OpenAI 兼容的流式模型适配器与 Demo 模型 |
| `harness-context` | 上下文组装、Token 预算与历史压缩 |
| `harness-tools-local` | 文件、搜索、Shell 等本地工具 |
| `harness-policy` | 基于 TOML 规则的工具调用前检查 |
| `harness-storage-jsonl` | 追加式事件日志与会话记录 |
| `harness-storage-sqlite` | 会话索引、任务和审批等结构化状态 |
| `harness-runner-react` | 默认的 ReAct 执行循环 |
| `harness-orch-blackboard` | 基于 Fact / Intent / Hint 的探索式编排 |
| `harness-bench-tsecbench` | TSecBench 客户端与评测驱动 |
| `harness-web` | 基于 Axum、Maud 和 HTMX/SSE 的 Web 控制台 |

这些名称和边界主要反映当前代码的大致分工，后续可能会合并、拆分或重命名。

## 快速开始

需要 Rust 1.85 或更新版本，以及 Cargo。

先运行不依赖外部模型服务的演示模式：

```bash
cargo run -p ai-harness -- --demo
```

默认会在 `http://127.0.0.1:3000` 启动控制台，具体监听地址可以通过 `--bind` 调整。

如果要连接 OpenAI 兼容服务，可以设置对应凭据后运行：

```bash
export DEEPSEEK_API_KEY="your-api-key"
cargo run -p ai-harness
```

模型预设、额外 Provider 和重试等选项都放在 Profile 中。查看完整参数：

```bash
cargo run -p ai-harness -- --help
```

## 配置与运行模式

`profiles/` 目录提供几个可以叠加的配置示例：

- `base.toml`：存储、上下文、模型 Provider 和默认 Runner。
- `local-coding.toml`：叠加本地工具与策略检查。
- `web.toml`：启用 Web 控制台。
- `demo.toml`：启用零密钥的演示模型。
- `tsecbench.toml`：用于 TSecBench 本地模式评测。

可以使用 `-p/--profile` 多次传入配置层：

```bash
cargo run -p ai-harness -- \
  -p profiles/base.toml \
  -p profiles/local-coding.toml \
  -p profiles/web.toml
```

如果更关心评测流程，可以查看 TSecBench 驱动的参数：

```bash
cargo run -p ai-harness -- tsecbench --help
```

## 状态与注意

- 项目仍在早期开发阶段，适合试验和讨论，不应直接视为稳定或生产就绪。
- 策略模块用于约束工具调用，但不能替代容器、虚拟机或操作系统层面的隔离。
- TSecBench 相关配置可能允许自动执行 Shell 命令，只建议在隔离环境中使用。
- 更完整的设计背景见 [`docs/architecture.md`](docs/architecture.md)，开发过程中的取舍见 `docs/iterations/`。

目前的目标是先跑通核心链路，再逐步补齐编排、可观测性和更细的权限边界。
