# ai-harness-rs 架构（当前实现）

本仓库是一个以 `harness-kernel` 为微内核的模块化 Rust Agent Harness（26 个 `harness-*` 工作区 crate，Edition 2024，MSRV 1.101）。
插件通过 TOML Profile 声明式组合，`Scope` 树提供 capability 解析、拦截器、取消与生命周期管理；强类型 `SettingsSection` / `SettingsRegistry` 负责零字符串键配置读写与 Schema 自描述；`HarnessPaths` 将宿主控制面数据（凭证、会话、SQLite、审计）与 Agent 工作区物理隔离；全栈功能包（如 `extensions/cyber/`）直接挂载到统一的 `harness` 主程序中。

## 目录与 Crate 分层

### 1. 核心微内核与底座 (`crates/core/`)
- `crates/core/kernel` (`harness-kernel`) — 插件生命周期、`Scope` 树、事件总线、拦截器链、`Kernel::reconcile`、强类型 `SettingsSection` / `define_settings!` / `SettingsRegistry`
- `crates/core/protocol` (`harness-protocol`) — 强类型 ID、消息/模型、工具、上下文、审计、目标、策略、存储契约与 `HarnessPaths` 控制面路径契约
- `crates/core/testing` (`harness-testing`) — 跨插件契约测试辅助与模拟组件

### 2. 持久化存储层 (`crates/storage/`)
- `crates/storage/jsonl` (`harness-storage-jsonl`) — 追加式 JSONL 事件日志与内建异步审计 sink
- `crates/storage/sqlite` (`harness-storage-sqlite`) — **全仓唯一数据库驱动出口**（`rusqlite` WAL + 统一版本化 `schema_migrations`），在同一 `state.db` 中提供 `StateStore`、`SqliteEffectJournal` 与 `SqlitePlanStore`

### 3. 推理、策略与编排引擎 (`crates/engine/`)
- `crates/engine/provider` (`harness-provider`) — OpenAI 兼容流式 provider（重试、SSE 4 MiB 上限、多模态图片异步编码）与 Demo 模型
- `crates/engine/context` (`harness-context`) — `ContextAssembler`、token 估算（`tiktoken-rs`）、compaction、`context.model_compactor`
- `crates/engine/policy` (`harness-policy`) — 基于 TOML 规则的 tool-call 前策略检查
- `crates/engine/runner-react` (`harness-runner-react`) — 默认 ReAct 循环、并发/串行工具调度与 usage 预算/收尾
- `crates/engine/orch-blackboard` (`harness-orch-blackboard`) — Fact/Intent/Hint 黑板编排、质疑复核、循环打断与证据溯源审计

### 4. 可插拔能力插件 (`crates/cap/`)
- `crates/cap/goal` (`harness-goal`) — 目标规格、验收标准、进展追踪与有界续跑策略（`cap.goal`）
- `crates/cap/plan` (`harness-plan`) — 分泳道计划模型、依赖/WIP 调度与 `plan_read` / `plan_update` 工具（`cap.plan`，零数据库依赖）
- `crates/cap/effect` (`harness-effect`) — 副作用幂等日志契约（`EffectJournal`）与执行护栏（`EffectGuard`，通过 `Scope` 自动对接 `storage.sqlite`）
- `crates/cap/feedback` (`harness-feedback`) — 工具执行后反馈规则插件
- `crates/cap/skills` (`harness-skills`) — `SKILL.md` 技能发现、注册表与按需加载工具

### 5. 工具生态 (`crates/tools/`)
- `crates/tools/local` (`harness-tools-local`) — 本地通用工具：流式 `fs_read`、`fs_write`/`fs_edit`/`glob`/`grep`、`exec_command`、artifact、懒加载 catalog 与可选交互会话 `session_*`
- `crates/tools/jobs` (`harness-tools-jobs`) — 显式后台任务管理与有界输出工具（`cap.jobs`）
- `crates/tools/workbench` (`harness-tools-workbench`) — 受限脚本执行与回环桥接工具（`cap.workbench`，默认隔离于 `.harness/workbench-scripts`）

### 6. 宿主装配与统一主程序 (`crates/host/`)
- `crates/host/runtime` (`harness-runtime`) — 无头微内核运行时宿主：`default_catalog`、`boot_kernel_with_catalog_and_paths`、本地凭证库（`credentials.local`）、`cap.inbox`，支持 Cargo Feature 编译期按需裁剪
- `crates/host/server` (`harness-server`) — 可扩展 Axum HTTP/SSE Workbench 服务、回环/白名单 CORS、流式上传、`/api/config/schemas` 与共享 `WorkbenchLaunchArgs`
- `crates/host/app` (`harness-app`, bin `harness`) — **唯一主程序入口**，默认开启 `cyber` feature 挂载 Cyber 扩展，可通过 `--no-default-features` 编译纯通用版

### 7. 全栈功能扩展包 (`extensions/`)
- `extensions/cyber/crates/domain-cyber` (`harness-domain-cyber`) — Cyber 规则与战术提示插件
- `extensions/cyber/crates/domain-cyber-web` (`harness-domain-cyber-web`) — 注册到 `harness-server` 的 `SolveDriver`、战情室与候选 Flag 核验路由
- `extensions/cyber/crates/tools-security-cli` (`harness-tools-security-cli`) — 安全 CLI 懒加载工具目录
- `extensions/cyber/web/` — 战情室前端插槽包（`src/slots/`、`src/warroom/`、`src/views/`），由 `web/vite.config.ts` 自动发现

### 8. 独立评测套件 (`benchmarks/`)
- `benchmarks/tsecbench/runner` (`harness-bench-tsecbench`) — TSecBench API 客户端、进度守卫与并发评测驱动
- `benchmarks/tsecbench/cli` (`harness-tsecbench-cli`, bin `harness-tsecbench`) — 无头 TSecBench 评测 CLI（依赖 `harness-runtime`，零 `axum` / `tower-http`）

## 依赖与边界规则

- **单向依赖**：`crates/core` ← `crates/storage` / `crates/engine` / `crates/cap` / `crates/tools` ← `crates/host/runtime` ← `crates/host/server` ← `crates/host/app`。
- **唯一数据库出口**：全仓仅 `crates/storage/sqlite` 依赖 `rusqlite`，业务 crate 零 C/DB 驱动依赖。
- **控制面与工作区隔离**：默认 `state_dir` 落在工作区外（`$AI_HARNESS_STATE_DIR` > `$XDG_DATA_HOME/ai-harness` > `$HOME/.ai-harness/state`），存放 `.credentials.toml`、`profile.patch.toml`、`state.db`、`sessions/` 与 `audit.jsonl`；工作区内仅保留 Agent 产物（`.harness/artifacts`、`.harness/workbench-scripts`）。
- **配置与策略集中**：所有声明式 Profile 与策略文件统一收口在 `profiles/` 目录（含 `policy.toml`、`policy.tsecbench.toml`）。
