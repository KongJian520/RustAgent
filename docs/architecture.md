# `ai-harness-rs` 架构设计蓝图

> 本文档记录 `ai-harness-rs` 的核心架构决策：**借鉴 `dsh`（DeepSeek Harness）的零特权可拆卸微内核理念**，聚焦 **纯 Rust Trait 插件 + Profile 声明式组合**、**统一多 Agent 原语（同时支撑 Tree / Swarm / Graph / ACP）**、**可插拔策略引擎**、**JSONL + SQLite (`rusqlite`) 双默认存储**，以及 **Axum + Maud + HTMX/SSE 纯 Rust 插件化 Web 全栈**。目标环境为 Rust 2024 Edition。

---

## 1. 核心设计原则

1. **零特权微内核（Everything is a Plugin）**
   - L0 底座不包含任何 LLM、Prompt、Tool 或 Agent Loop 业务逻辑；连 **Agent Loop 本身、Web 服务器、存储层、策略引擎、多 Agent 编排器** 全是平级插件。
   - 不引入不稳定 Rust ABI（`.so/.dylib`）和 `ctor` 黑魔法：全部插件在启动时显式注册进 `PluginCatalog`，靠 **Profile 配置 + 依赖拓扑求解器** 在运行期动态装配、启停、替换与重配。
2. **时空可组合性（Spatiotemporal Composability）**
   - 借鉴 Cordis 的核心能力：通过 **`Scope` 树 + `EffectGuard` 清理栈**，插件注册的一切副作用（Service、Hook 拦截器、事件订阅、Tool、Axum 路由、UI Slot、后台任务）都绑定在其 `Scope` 上。
   - 卸载或热重配插件时，系统按逆拓扑顺序自动取消子任务并逆序回收所有注册项，做到**零僵尸任务、零残留路由、零悬空 Hook**。
3. **运行原语与协作拓扑正交（Primitives vs Topologies）**
   - 树形 Subagent、对等 Swarm、确定性 DAG/Graph、外部 ACP 桥接绝不硬编码在内核里，而是共享同一套极简多 Agent 原语（`Scope`、`AgentRunner`、`Mailbox`、`TaskBoard`、`WorkspaceView`），各自作为独立编排插件挂载。
4. **插件贡献式服务端 Web UI（Server-Driven Plugin UI）**
   - 选用 **Axum + Maud + HTMX + SSE**：零 WASM 编译耗时、零 Node/JS 构建链、单二进制分发。
   - 任意 Rust 后端插件可以直接挂载 HTTP 子路由并向 Web 壳注册 `UiSlot` HTML 片段与 SSE 主题——**插件启用时 Web 面板自动出现，插件卸载时自动消失**。
5. **纵深可插拔策略门禁（Defense-in-Depth Policy Gate）**
   - 策略引擎作为高优先级拦截器挂载在 `before_tool` / `before_spawn` 等 Hook 点：声明式规则 → 四级审批记忆 → 自定义 Hook → Web 异步挂起审批（Suspend & Resume）。

---

## 2. 总体分层架构

```mermaid
flowchart TD
    subgraph L5["L5 应用入口 (Binary)"]
        APP["crates/app (ai-harness: PluginCatalog 装配 + CLI 启动器)"]
    end

    subgraph L4["L4 插件化 Web 交互层 (Axum + Maud + HTMX + SSE)"]
        WEB["crates/web (ArcSwap 动态路由 + UiSlot 容器 + SSE 多路复用)"]
    end

    subgraph L3["L3 多 Agent 拓扑编排插件 (平级可自由开关)"]
        TREE["crates/orch/tree (主从派生 / 权限衰减)"]
        SWARM["crates/orch/swarm (对等协作 / 共享任务板)"]
        GRAPH["crates/orch/graph (确定性 DAG / 状态图)"]
    end

    subgraph L2["L2 可拆卸 Agent 执行层"]
        AGENT["crates/agent (Spawner / Directory / Mailbox / TaskBoard / Worktree)"]
        REACT["crates/runner/react (默认 ReAct Loop 插件)"]
        ACP["crates/runner/acp (外部 ACP 代理插件, 如 dsh / Claude Code)"]
    end

    subgraph L1["L1 基础能力插件层 (全为平级 Service)"]
        MODEL["crates/model/openai (DeepSeek / OpenAI / Ollama 等)"]
        TOOLS["crates/tools/local (FS / Search / Shell 进程组管理)"]
        POLICY["crates/policy (TOML 规则 + 记忆层 + Hook + 审批挂起)"]
        CTX["crates/context (Token 预算 / 大输出落盘 / Compaction)"]
        JSONL["crates/storage/jsonl (事件轨迹真源 + Session Tree)"]
        SQLITE["crates/storage/sqlite (索引 / 任务板 / 审批记忆)"]
    end

    subgraph L0["L0 微内核与领域契约 (零业务实现)"]
        PROTO["crates/protocol (强类型 ID / Event / 核心 Trait 契约)"]
        KERNEL["crates/kernel (Scope 树 / Service DI / EffectGuard / EventBus / Interceptor / Profile)"]
    end

    APP --> L4
    APP --> L3
    APP --> L2
    APP --> L1
    L4 --> PROTO
    L3 --> PROTO
    L2 --> PROTO
    L1 --> PROTO
    PROTO --> KERNEL
```

> **单向依赖红线**：所有 L1~L4 插件 crate **只允许依赖 `harness-kernel` 和 `harness-protocol`**，插件之间禁止直接 Cargo 依赖，全部在运行期通过 `Scope` 的能力查找（DI）与事件/拦截总线通信。

---

## 3. Cargo Workspace 结构规划

按**领域层级嵌套目录**组织 `crates/`（分组目录仅用于逻辑归类，本身不是 Crate；每个叶子 Crate 的 `package.name` 保留 `harness-*` 命名空间前缀，避免与 `crates.io` 同名库冲突），通过根 `Cargo.toml` 显式列出 `members` 并统一管理 `[workspace.dependencies]` 与 `[workspace.lints]`：

```text
ai-harness-rs/
├── Cargo.toml                      # Workspace 清单、统一依赖版本与 Clippy/Rustc Lints
├── docs/
│   └── architecture.md             # 架构设计文档
├── profiles/                       # 声明式 Profile 配置层（支持多层叠加）
│   ├── base.toml                   # 最小核心：存储 + 上下文 + 默认模型
│   ├── local-coding.toml           # 叠加本地工具 + 策略引擎 + ReAct Runner
│   ├── multi-agent.toml            # 叠加 Tree / Swarm / Graph / ACP 插件
│   └── web.toml                    # 叠加 Axum + Maud + HTMX 控制台
├── policy.toml                     # 默认声明式安全策略规则模板
└── crates/
    ├── kernel/                     # L0:   harness-kernel（Rust 版 Cordis 微内核，零 AI 逻辑）
    ├── protocol/                   # L0.5: harness-protocol（强类型 ID / Event / 跨插件 Trait 契约）
    ├── storage/
    │   ├── jsonl/                  # L1:   harness-storage-jsonl（JSONL 事件轨迹真源 / Session Tree）
    │   └── sqlite/                 # L1:   harness-storage-sqlite（SQLite rusqlite WAL 索引 / 任务板 / 审批记忆）
    ├── model/
    │   └── openai/                 # L1:   harness-model-openai（OpenAI 兼容流式适配器，含 DeepSeek）
    ├── context/                    # L1:   harness-context（上下文组装 / 大输出落盘 / Compaction）
    ├── tools/
    │   └── local/                  # L1:   harness-tools-local（本地文件 / 搜索 / Shell 进程组管理）
    ├── policy/                     # L1:   harness-policy（TOML 规则 / 记忆层 / Hook / 审批挂起）
    ├── agent/                      # L2:   harness-agent（多 Agent 原语：Spawner / Directory / Mailbox / Worktree）
    ├── runner/
    │   ├── react/                  # L2:   harness-runner-react（默认可拆卸 ReAct Loop 插件）
    │   └── acp/                    # L2:   harness-runner-acp（外部 ACP 协议代理插件）
    ├── orch/
    │   ├── tree/                   # L3:   harness-orch-tree（主从树形 Subagent 编排插件）
    │   ├── swarm/                  # L3:   harness-orch-swarm（对等 Swarm 共享任务板编排插件）
    │   └── graph/                  # L3:   harness-orch-graph（确定性 DAG / 状态图编排插件）
    ├── web/                        # L4:   harness-web（Axum + Maud + HTMX/SSE 动态插件化 Web 服务）
    └── app/                        # L5:   ai-harness（主二进制：PluginCatalog 装配 + Profile CLI 启动）
```

---

## 4. 技术选型与存储约定

- **本地运行态目录**：默认存放在项目根 `.harness/`（已配置在 `.gitignore` 中），包含：
  - `.harness/sessions/<session_id>.jsonl`：事件轨迹真源与 Session Tree。
  - `.harness/state.db`：`rusqlite`（WAL 模式 + 专用异步写通道）结构化索引、多 Agent 任务板、Mailbox 与审批记忆。
  - `.harness/artifacts/<tool_call_id>.log`：本地工具大输出自动落盘目录。
- **Web 技术栈**：`axum` + `maud` + `arc-swap` + `htmx` + `SSE`。
- **模型兼容**：默认内置 OpenAI 兼容流式协议（覆盖 DeepSeek / OpenAI / OpenRouter / vLLM / Ollama，支持 `reasoning_content`）。

---

## 5. 分阶段落地里程碑

| 阶段 | 核心交付目录 | 里程碑验证目标（Definition of Done） |
|---|---|---|
| **Phase 0** 微内核底座 | `crates/kernel` + `crates/protocol` | `Scope` 树、类型安全 DI、`EffectGuard` 逆序清理、`EventBus`、`InterceptorChain`、`Profile` 层叠合并与 Reconciler 热替换；集成测试证明替换/卸载插件后零泄漏 |
| **Phase 1** 单 Agent + Web 闭环 | `crates/storage/{jsonl,sqlite}` + `crates/model/openai` + `crates/context` + `crates/runner/react` + `crates/web` + `crates/app` | 启动单二进制打开浏览器即可对话；支持 DeepSeek/OpenAI 兼容流式输出与思考块展示；JSONL 写入完整轨迹、SQLite 建好索引；Web Inspector 可查看 `Scope` 树并热切换模型/Profile |
| **Phase 2** 本地 Tools + 策略门禁 | `crates/tools/local` + `crates/policy` | 落地文件/搜索/Shell 工具（含进程组强杀、大输出落盘）、`policy.toml`、四级审批记忆与 Web 实时 Suspend/Resume 审批卡片；端到端跑通本地读代码→改文件→审批跑 `cargo test` |
| **Phase 3** 多 Agent 原语 + Tree + ACP | `crates/agent` + `crates/orch/tree` + `crates/runner/acp` | 主 Agent 可 fork 子 `Scope` 派生裁剪权限的本地子 Agent，也可通过 `runner/acp` 调度外部 `dsh`；支持 `GitWorktree` 隔离；Web 右侧实时展示多 Agent 树与子 Agent 事件流 |
| **Phase 4** Swarm & Graph 编排 | `crates/orch/swarm` + `crates/orch/graph` | 落地共享任务板认领、`@mention` 对等唤醒与确定性 DAG/状态图执行器；两个插件各自动态贡献 Swarm 看板与 DAG 状态 Web 面板 |
| **Phase 5** 回放、分叉与生产硬化 | 全工作区增强 | 基于 JSONL `parent_id` 实现会话 Fork 与确定性 Replay 调试；补充压力并发测试与可选 OS 沙箱插件（`crates/tools/sandbox`） |
