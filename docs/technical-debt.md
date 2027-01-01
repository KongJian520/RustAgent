# Technical Debt Tracker

> 本文档用于持续记录、评估与跟踪 `RustAgent` 的技术债。每次完成治理、做出架构抉择或新增审计发现时，请同步更新对应条目状态与底部的变更日志。

- **基准提交**：`b197a74` (`v2`)
- **首次全量审计日期**：2026-12-29
- **状态图例**：
  - `Open`：待处理
  - `In Decision`：已给出修复方案，待决策
  - `In Progress`：正在修复
  - `Fixed`：已修复并验证
  - `Accepted`：已知风险，暂不处理（需说明原因）

---

## 总览看板

| ID | 优先级 | 领域 | 问题摘要 | 状态 | 备注 / 提交 |
| --- | --- | --- | --- | --- | --- |
| TD-001 | P0 | 后端安全 | SSRF 凭据外泄、两级白名单与热重载、本地密码与 Host/Origin、凭据安全细节 | `Fixed` | TD-001a/b/c/d 全部完成 |
| TD-002 | P0 | 后端并发 | `SessionRuntime` 按需拉起跑完即退 + 有界 `inbox` 队列（默认 16） | `Fixed` | 同步消除 `too_many_arguments` |
| TD-003 | P0 | 数据存储 | SQLite 按需列更新、有界 WAL 只读连接池、启动恢复单会话容错 | `Fixed` | 同步完成 TD-009 索引优化 |
| TD-004 | P0 | 后端依赖 | `genai` `replay_state` 版本化信封 + 反序列化失败安全回退 | `Fixed` | 兼容 legacy v0 并保留原始状态 |
| TD-005 | P0 | 前端性能 | 拆分 `WorkspaceContext` + `React.memo` + `@tanstack/react-virtual` 虚拟滚动 + rAF 流式合帧 | `Fixed` | 历史消息 0 重渲染且支持长对话虚拟化 |
| TD-006 | P0 | 前后端契约 | SSE 可靠性与事件校验（TD-006a）+ `ts-rs` Rust → TS 自动契约生成与漂移门禁（TD-006b） | `Fixed` | TD-006a/b 全部完成 |
| TD-007 | P1 | 后端并发 | `SessionRuntime` 合并 `ActorRegistry` + per-session 锁消除 TOCTOU + `join_all` 并发停机 | `Fixed` | 补齐并发更新/回滚/删除测试 |
| TD-008 | P1 | 后端运行时 | `EventHub` 分会话通道 + `BoundedTurnSet` + `read_utf8` 16 MiB 上限 + 凭据 `spawn_blocking` | `Fixed` | 消除跨会话 Lagged 与大文件 OOM |
| TD-009 | P1 | 数据存储 | SQLite Schema v8 索引优化 + `delete_session` 原子清理 `session_events` 孤儿事件 | `Fixed` | 归档保留数据，删除彻底清干净 |
| TD-010 | P1 | 前端架构 | `SettingsDialog` 拆为纯布局壳 + 声明式模块注册（`General`/`Providers`/`Presets`）+ 删除二次确认 | `Fixed` | `SettingsDialog` 从 1649 行降至 ~195 行 |
| TD-011 | P1 | 工程门禁 | 强化 Rust Clippy 规则 + 接入 Biome 严格 lint + `scripts/check.ps1` + GitHub Actions CI | `Fixed` | `build.rs` 按用户决策保留联网构建 |
| TD-012 | P2 | 后端维护 | 消除 3 处生产代码 `too_many_lines` 样板重复 + 上提 `SessionRecord::apply_event` | `Fixed` | 保留分层 DTO 边界与 SQLite 懒解码 |
| TD-013 | P2 | 后端 API | `ApiError::Internal` 屏蔽内部错误原文；保留 `ErrorDetail.details` 与 `/api/chat` 契约兼容 | `Fixed` | 补齐单元测试 |
| TD-014 | P2 | 前端体验 | 接入 `react-error-boundary` 顶层兜底 + `--status-error` 语义色 Token + 修复 a11y 嵌套按钮与标题 | `Fixed` | 清零全项目硬编码 `#dc2626` |
| TD-015 | P3 | 依赖卫生 | 清理 `crates/app/Cargo.toml` 未使用/误放/重复依赖 | `Fixed` | 移除 `thiserror`、测试依赖归位、去重 |
| TD-016 | P3 | 仓库与平台 | `.harness/` 与 `.worktrees/` 已清理；`sqlite_store` 显式拒绝非 UTF-8 路径不再静默损坏 | `Fixed` | 补齐跨平台（Windows/Unix）单测 |

---

## P0 详细条目

### TD-001：后端安全边界（`Fixed`）

#### TD-001a：`POST /api/providers/discover-models` SSRF 凭据外泄与未设防出站请求（`Fixed`）
- **涉及位置**：
  - `crates/app/src/api/providers.rs:20-35, 301-380`
  - `crates/core/src/provider/discovery.rs:132-172`
  - `web/src/api/providers.ts:61-65`
  - `web/src/features/settings/SettingsDialog.tsx:315-340`
- **现状与风险**：
  1. 同一端点混杂了两种信任边界：调用方可在 `DiscoverModelsRequest` 中任意指定 `base_url`（仅校验 `http`/`https`），同时指定服务端已存的 `credential_id`；服务端取出真实密钥直接以 `Authorization: Bearer <secret>` 发往任意 URL。
  2. `reqwest::Client` 默认跟随重定向（可能将 `Authorization` 带往跳转目标），且 `response.text().await` 无响应体大小上限，存在重定向窃密与内存耗尽风险。
- **推荐修复方案（无启发式补丁、物理隔离信任边界）**：
  - **拆分端点**：
    - 新增 `POST /api/providers/{id}/discover-models`：无请求体，完全从服务端已保存 Provider 读取 `protocol`/`base_url`/`credential_id`，客户端不可注入 URL。
    - 原 `POST /api/providers/discover-models`：**移除 `credential_id` 字段**，仅用于未保存草稿探测，只接受显式传入的 `protocol` + `base_url` + 可选明文 `api_key`。
  - **加固出站客户端**（`discovery.rs`）：禁用重定向（`redirect::Policy::none()`），改为流式分块读取响应体并限制最大字节数（如 `2 MiB`）。
  - **前端同步收口**：编辑已有 Provider 且未改 `base_url`、未填新 `api_key` 时调用 `POST /api/providers/{id}/discover-models`；新建或改了 `base_url`/填了新 `api_key` 时调用 `POST /api/providers/discover-models`（不传 `credential_id`）。

#### TD-001b：两级工作区白名单、默认拒绝与热重载（`Fixed`）
- **决策（模式 A）**：
  - 系统全局白名单（`workspace_policy.toml`，支持设置页在线修改与文件变更自动热重载）+ 会话主工作目录 `workspace_root` + 会话额外目录 `extra_roots`（持久化到 SQLite schema v7）。
  - 工具执行时有效白名单 = `global_allowed_roots ∪ { workspace_root } ∪ extra_roots`；为空时默认拒绝所有文件访问；文件权限直接继承操作系统。
  - 配合后续 TD-001c（本地密码认证）保护 API 与设置页边界。

#### TD-001c：本地密码认证与 Host/Origin 浏览器边界防护（`Fixed`）
- **决策（方式 1 — 始终强制认证）**：
  - 支持 `HARNESS_PASSWORD` 环境变量或 `[auth] password`；均未配置时启动自动生成 20 位随机密码打印一次。
  - `GET /api/auth/status`、`POST /api/auth/login`、`POST /api/auth/logout`；登录下发 7 天有效 `HttpOnly; SameSite=Strict` 内存会话 Cookie（覆盖全部 API 与 SSE），同时支持 `Authorization: Bearer <password>` 与失败限流（60 秒 10 次）。
  - 始终启用 `Host`（防 DNS Rebinding）与写请求 `Origin`（防 CSRF）中间件校验；前端新增 `LoginGate`、`401` 自动锁定与设置页「立即锁定」。

#### TD-001d：凭据安全细节（`Debug` 泄露、权限校验 TOCTOU）（`Fixed`）
- **已完成修复**：
  - `SetCredentialRequest` 与 `CredentialsDocument` 均改为脱敏 `Debug`（不输出明文密钥）。
  - `FileCredentialStore::read_document` 改为 `File::open` 后在同一句柄上调用 `file.metadata()` 校验权限，通过后再 `read_to_string`，消除顺序错误与 stat-then-open TOCTOU。
  - 同时修复 `tools/shared.rs` 的白名单外路径存在性探测（统一先按最长存在祖先做边界校验，白名单外无论文件存在与否一律返回 `escapes`）。
  - 非 Unix（Windows）平台 OS Keyring 加密存储保留为后续长期演进项。

---

### TD-002：`SessionRuntime` 按需拉起跑完即退与有界 `inbox` 队列（`Fixed`）
- **位置**：`crates/core/src/sessions/runtime.rs`、`crates/core/src/sessions/actor.rs`、`crates/core/src/sessions/actor/handle.rs`
- **已完成修复**：
  - Actor 改为“按需拉起、跑完即退”：所有活跃 turn 与 `inbox` 排空后，在共享 `actors` 互斥锁内原子关闭通道并按 `generation` 摘除自身（配套 `ActorCleanupGuard` 兜底），空闲会话内存占用归零，后续请求透明重建 Actor。
  - `submit` / `compact` 在 `actors` 锁内非阻塞 `try_send` 入队，杜绝退出临界点双 Actor 或丢消息竞态。
  - `inbox` 增加默认上限 `DEFAULT_MAX_INBOX_LEN = 16`（支持 `with_max_inbox_len` 配置），超限返回 `SessionRuntimeError::Busy`（HTTP `409`）。
  - 收拢 `ActorSpawnConfig` 消除 `#[expect(clippy::too_many_arguments)]`。

### TD-003：SQLite 按需列更新、有界 WAL 读写分离与启动恢复容错（`Fixed`）
- **位置**：`crates/core/src/sessions/sqlite_store.rs`、`crates/core/src/sessions/sqlite_schema.rs`
- **已完成修复**：
  - `append_event` 将事件匹配与按需列读取合二为一，仅在对应事件确实修改 JSON 列时才解码与独立 `UPDATE`（非消息类事件零 `messages_json` 编解码；`ConversationRewound` 按条件置 SQL `NULL`）。
  - 引入有界 `SqliteReadPool`（`Mutex + Condvar`，最大活动/空闲连接数均为 4，SQL 执行不持锁，RAII 归还与关闭清理，`:memory:` 自动回退单连接），将 `list_sessions_page` / `load_session` / `list_events` 切至 `spawn_blocking` 只读连接。
  - `recover_interrupted_turns` 对单会话 `messages_json` 损坏记录 error 日志并保留原始损坏 JSON 不覆盖，直接追加 `TurnFailed` 收敛状态，不再阻断整体启动。
  - Schema v8 删除冗余 `idx_session_events_session_seq`，新增 `idx_sessions_updated_at_id` 并通过 `EXPLAIN QUERY PLAN` 验证命中。

### TD-004：`genai` `replay_state` 版本化信封与安全回退（`Fixed`）
- **位置**：`crates/core/src/provider/genai_bridge.rs`
- **已完成修复**：
  - `assistant_message_from_sdk` 使用私有 `VersionedReplayState { schema_version: 1, sdk: "genai-0.8", message: Value }` 信封写入 `ProviderMeta.replay_state`（容忍未知扩展字段）。
  - `decode_replay_state` 兼容旧版无信封 `SdkChatMessage`；遇到版本/SDK 不匹配、缺字段或畸形数据时记录 `tracing::warn!` 并安全回退到基于 `message.parts` 的重建路径，且绝不修改持久化中的原始 `replay_state`。
  - 补齐 3 组单元测试覆盖 v1 往返+未知字段、legacy v0 兼容与 7 种非法/不兼容数据回退。

### TD-005：前端 `WorkspaceContext` 高频全局重渲染（`Fixed`）
- **位置**：`web/src/features/chat/{WorkspaceContext.tsx,ChatPage.tsx,MessageList.tsx,MessageItem.tsx,chatReducer.ts}`、`web/src/components/{ui/MarkdownRenderer.tsx,ConversationMinimap.tsx}`、`web/src/features/sessions/SessionListItem.tsx`、`web/src/App.tsx`
- **已落地修复**：
  - 将巨型 `WorkspaceContext` 按变更频率拆分为 5 个独立 `useMemo` Context（`WorkspaceActions` / `WorkspaceConfig` / `SessionList` / `ActiveChat` / `ComposerDraft`），并提取 `ChatComposer` 隔离草稿订阅。
  - 为 `MessageList`、`UserMessageItem`、`AssistantTurnItem`、`MarkdownRenderer`、`CodeBlock`、`SessionListItem`、`ConversationMinimap` 全部补齐 `React.memo`，消除逐项内联回调闭包并使用基于 `turnId` 的稳定唯一 `key`。
  - 引入 `@tanstack/react-virtual` 实现 `MessageList` 历史消息动态高度虚拟滚动，并打通 `ConversationMinimap` 的受控当前轮次高亮与任意跨屏跳转。
  - 新增 `stream_delta_batch` reducer action 与基于 `requestAnimationFrame` 的流式合帧（在 durable event / resync / 卸载前同步 flush 保证严格顺序），补齐单元测试并通过 `typecheck`、`test`（98/98）与 `build`。

### TD-006：前后端契约纯手写 + SSE 可靠性缺陷（`Fixed`）
- **位置**：`crates/app/src/api/{ts_bindings.rs,sessions.rs,events.rs,providers.rs,presets.rs,credentials.rs,workspace_policy.rs,auth.rs,error.rs}`、`crates/core/src/{model.rs,presets.rs,session.rs}`、`web/src/api/{types.ts,auth.ts,events.ts,generated/*}`、`web/src/hooks/useEventStream.ts`、`web/src/features/chat/{chatReducer.ts,WorkspaceContext.tsx,streamRecovery.ts}`
- **TD-006a（已完成）**：
  - `openEventStream` 识别 `EventSource.CLOSED (2)` 触发 `onClosed`；`WorkspaceContext` 按指数退避（1s→15s，上限 5 次）通过 `handleResync` 恢复（401 自动触发 `onUnauthorized` 锁屏），超限进入 `"disconnected"` 终态。
  - 新增 `hasDurableSeqGap` 检测 `seq > seenSeq + 1` 断层并自动拉快照 resync；`handleResync` 增加会话级防重入锁与 `parseError` 连续 3 次熔断保护。
  - `events.ts` 补齐 14 种 `SessionEvent` 变体的字段级运行时校验；补齐 `events.test.ts`、`chatReducer.test.ts` 与 `streamRecovery.test.ts`。
- **TD-006b（已完成）**：
  - 引入 `ts-rs 12.0.1` 为全部对外 HTTP/SSE DTO 及共享核心枚举（`SessionStatus` / `TurnStatus` / `Role` / `PresetInfo` / `PresetToolInfo`）标注 `#[derive(TS)]`。
  - 新增 `crates/app/src/api/ts_bindings.rs` 导出器与只读漂移校验测试（`export_ts_bindings_are_up_to_date`）：`cargo test --workspace` 与 CI 自动比对 `web/src/api/generated/` 防漂移，`UPDATE_TS_BINDINGS=1 cargo test -p harness-app export_ts_bindings` 一键刷新。
  - `web/src/api/types.ts` 与 `web/src/api/auth.ts` 切换为直接 re-export 自动生成类型，并修正此前手写类型掩盖的 `TokenUsage` / `SessionSummary` / `TurnCompleted` 字段契约偏差。

---

## P1 详细条目

### TD-007：`SessionRuntime` 多处 TOCTOU 竞态与串行停机（`Fixed`）
- **位置**：`crates/core/src/sessions/{runtime.rs,actor.rs,actor/handle.rs}`
- **已落地修复**：
  - 将 `actors` 与 `deleting` 合并到单一 `ActorRegistry` 锁，`ensure_actor_locked` 原子拒绝正在删除的会话，`delete_session` 原子标记 `deleting` 并摘除活跃 Actor。
  - 引入基于 `Weak` 自动回收的 per-session 异步互斥锁，将 `update_session`、`regenerate`、`submit` 与 `delete_session` 的准入和元数据落盘串行化（同时检查 `has_live_actor` 封堵刚入队未落盘窗口），且不阻塞正在运行的 LLM turn。
  - `shutdown` 改用 `futures::future::join_all` 并发取消并等待所有活跃 Actor 停机。
  - 补齐 3 组并发测试（并发独立字段更新、并发 `regenerate`、并发 `delete_session` + `submit`）。

### TD-008：`EventHub` 全局广播瓶颈 + 阻塞 Tokio 线程 + `read_utf8` 无上限（`Fixed`）
- **位置**：`crates/core/src/sessions/event_hub.rs`、`crates/app/src/api/events.rs`、`crates/core/src/tools/shared.rs`、`crates/core/src/credential/file.rs`
- **已落地修复**：
  - `EventHub` 新增按 `receiver_count() == 0` 自动回收的 per-session `broadcast` 通道（`subscribe_session`），`stream_events` 改用分会话订阅，跨会话高频流式输出不再互挤触发 `Lagged`。
  - `pump_events` 将无限增长的 `closed_turns: BTreeSet<TurnId>` 替换为 FIFO 淘汰的有界 `BoundedTurnSet`（上限 64）。
  - `read_utf8` 增加 `MAX_TEXT_FILE_BYTES = 16 MiB` 上限，结合 `file.metadata()?.len()` 与 `file.take(MAX_TEXT_FILE_BYTES + 1)` 限流读取，防止大文件 OOM 及 TOCTOU 膨胀。
  - `FileCredentialStore` 的异步读写（`resolve`/`set`/`unset`/`describe`）全部移入 `tokio::task::spawn_blocking`。
  - 补齐 `EventHub` 隔离与回收、`BoundedTurnSet` 淘汰与 `read_utf8` 超限拒绝单元测试。

### TD-009：SQLite 孤儿事件与索引失配（`Fixed`）
- **位置**：`crates/core/src/sessions/{sqlite_store.rs,memory_store.rs,sqlite_schema.rs}`、`crates/app/tests/session_store_contract.rs`
- **已落地修复**：
  - Schema v8 删除冗余 `idx_session_events_session_seq` 并新增 `idx_sessions_updated_at_id`（TD-003 同步完成）。
  - 明确“归档保留全部数据、删除彻底清理”边界：`SqliteSessionStore::delete_session` 与 `MemorySessionStore::delete_session` 在同一事务/锁内连带清除该会话全部 `session_events` 历史记录，仅返回递增 `seq` 的 `SessionDeleted` 信封供在线 SSE 广播，同步更新契约测试与 SQLite 单测。

### TD-010：前端巨型组件与状态分散（`Fixed`）
- **位置**：`web/src/features/settings/{SettingsDialog.tsx,settingsTypes.ts,settingsSections.ts,GeneralSettingsTab.tsx,ProvidersSettingsTab.tsx,ProviderForm.tsx,PresetsSettings.tsx}`
- **已落地修复**：
  - 按声明式设置项注册机制（`SettingsSectionDefinition` + `SETTINGS_SECTIONS`）解耦：`SettingsDialog` 收口为纯布局与样式壳层（~195 行），侧边栏导航项、图标、标题与内容均由各内部设置模块自行声明导出。
  - 拆分出 `GeneralSettingsTab`、`ProvidersSettingsTab` 与独立状态隔离的 `ProviderForm`；为 Provider 删除补齐内联二次确认防误删，并修复移动端 `Dialog.Title` 被隐藏的可访问性问题。
  - 结合 TD-005 的虚拟列表集成，`ConversationMinimap` 已消除虚拟化场景下的全量 DOM 查询抖动。

### TD-011：测试覆盖与工程质量门禁缺口（`Fixed`）
- **位置**：`Cargo.toml`、`web/biome.json`、`web/package.json`、`scripts/{check.sh,check.ps1}`、`.github/workflows/ci.yml`
- **已落地修复**：
  - Rust workspace `[workspace.lints.clippy]` 增补 `allow_attributes = "deny"`、`allow_attributes_without_reason = "deny"`、`dbg_macro = "deny"`、`todo = "deny"`、`unimplemented = "deny"`（叠加原有 `pedantic`、`unwrap_used = "deny"`、`mod_module_files = "deny"` 与 `unsafe_code = "forbid"`），全量 0 警告通过。
  - 前端接入 `@biomejs/biome` 严格 lint 配置（`recommended` + `noUnusedImports` / `noUnusedVariables` / `useExhaustiveDependencies` / `useHookAtTopLevel` / `noExplicitAny` / `noDoubleEquals`），一次性清零 32 处存量 lint 问题（同步修复 `PresetsSettings` 嵌套按钮与多处 a11y/hooks 隐患）。
  - 新增 Windows PowerShell 验收脚本 `scripts/check.ps1`、更新 `scripts/check.sh` 接入 `pnpm lint`，并新增 `.github/workflows/ci.yml` 自动门禁。
  - 按用户确认保留 `crates/app/build.rs` release 联网 `pnpm install`。

---

## P2 / P3 详细条目

### TD-012：后端重复代码、`#[expect]` 掩盖复杂度与大文件混杂（`Fixed`）
- **位置**：`crates/core/src/{session.rs,sessions/memory_store.rs,sessions/sqlite_schema.rs,sessions/actor/events.rs}`、`crates/app/src/api/events.rs`
- **已落地修复**：
  - `sqlite_schema::migrate` 将 8 个版本 DDL 拆分为 `crates/core/migrations/0001..0008.sql` 并通过 `include_str!` + `run_migration` 加载（保留 `PRAGMA user_version` 以便后续 `rusqlite_migration` 支持 `rusqlite 0.44` 后无缝切换），消除 `#[expect(clippy::too_many_lines)]`。
  - `crates/app/src/api/events.rs` 将 `pump_events` 重构为 `EventPump`（`replay_history` / `drain_buffered` / `forward_live` + 共用 `forward_hub_event`），消除重复的事件转发代码与 `#[expect(clippy::too_many_lines)]`。
  - `ActorState` 提取 `commit_durable`，消除 `handle_agent_event` 重复落盘广播与 `#[expect(clippy::too_many_lines)]`。
  - 将 `MemoryState::apply_event` 上提为领域方法 `SessionRecord::apply_event`；保留 `sqlite_store` 懒解码与三层 `TokenUsage` 边界不变。

### TD-013：遗留端点与 API 错误模型细节（`Fixed`）
- **位置**：`crates/app/src/api/error.rs`、`crates/app/src/api/chat.rs`
- **已落地修复**：
  - `ApiError::Internal` 在服务端 `tracing::error!` 记录原始详情后，向客户端统一返回 `"internal server error"`，不再泄露内部路径或底层存储错误，并补充单元测试验证。
  - `ErrorDetail.details` 有既有 API 契约测试断言（`providers.rs:164`），`POST /api/chat` 作为无状态单轮调试端点保留。

### TD-014：前端国际化、样式与可访问性债（`Fixed`）
- **位置**：`web/src/components/ui/AppErrorFallback.tsx`、`web/src/App.tsx`、`web/src/styles/globals.css`、`web/src/i18n/{zh,en}.ts` 及 10 个组件
- **已落地修复**：
  - 引入 `react-error-boundary` 并在 `App.tsx` 根部挂载 `<ErrorBoundary FallbackComponent={AppErrorFallback} resetKeys={[activeSessionId]}>`，切换会话自动重置错误态并提供重试/刷新恢复卡片。
  - 在 `globals.css` 亮暗主题同步定义 `--status-error` 语义色（亮色 `#dc2626` / 暗色 `#ef4444`），替换全部 13 处硬编码 `#dc2626`。
  - 结合 TD-010 与 TD-011 已完成移动端 `Dialog.Title` 可见性、嵌套按钮与多项语义化 HTML / a11y 修复。

### TD-015：`crates/app/Cargo.toml` 依赖卫生（`Fixed`）
- **位置**：`crates/app/Cargo.toml`
- **已落地修复**：移除未使用的 `thiserror`，将仅用于测试的 `rusqlite` / `async-trait` 移至 `[dev-dependencies]`，删除 `[dev-dependencies]` 中重复声明的 `futures` / `serde_json`。

### TD-016：仓库卫生与非 UTF-8 路径处理（`Fixed`）
- **位置**：`crates/core/src/sessions/sqlite_store.rs`
- **已落地修复**：
  - 清理 legacy `.harness/` 与 4 个已合并 `.worktrees/*` 目录。
  - `sqlite_store.rs` 移除持久化路径上的 `to_string_lossy()`，新增 `require_utf8_path` 在 SQLite 持久化边界显式校验 `path.to_str()` 并在遇到非法 UTF-8 路径时返回明确 `SessionStoreError::Backend`，同步补齐 Windows/Unix 跨平台单元测试。

---

## 后续演进与改进点（暂不实施）

- **Windows 凭据系统加密存储（OS Keyring / Credential Manager）**：目前 `FileCredentialStore` 在 Unix 校验 `0600` 权限，Windows 下为本地明文 JSON；后续可接入 Windows Credential Manager（如 `keyring` crate）实现 DPAPI 落盘加密，并保留 `FileCredentialStore` / 环境变量供无桌面 Linux 或容器环境回退。
- **SQLite 迁移切至 `rusqlite_migration`**：当前 `crates/core/migrations/0001..0011.sql` 已按标准编号文件拆好，待 `rusqlite_migration` 上游支持 `rusqlite 0.44` 后可平滑切换。
- **CI Actions 版本维护**：升级 `.github/workflows/ci.yml` 中的 GitHub Actions 版本以消除 Node 20 deprecation 提示。
- **Subagent 第二版**：支持 `Continuable` 可续聊后台子会话（`send_message`、运行中 SSE 进度推送）与多写型子 Agent 的 git worktree 隔离。
- **产品体验增强（按需）**：工作区文件浏览器侧栏、会话全文搜索与整段导出 Markdown、`CodeDiffView` 叠加 Shiki 语法高亮。

---

## 变更日志

- **2027-01-01**：完成收口与卫生治理：托管会话工作区通过 `SkillRegistry::with_isolated_root` 隔离宿主仓库 `AGENTS.md` 与 `.agents/skills`；`[agent.todo]` 配置接入 `harness.toml` 并透传至 `SessionActor`；压缩会话在运行时按需注入最新未完成 Todo 窗口（不污染持久化摘要）；新增 `SubagentUsageRecorded` 事件将子 Agent token 累加至会话 `total`（不污染 `last_context`）；在 `frontend.rs` 消除 debug/test 模式 `rust-embed` 未使用依赖告警。
- **2027-01-01**：完成 **Subagent 第一版**（`5055956`）与 **Todo 里程碑 1/2**（`655368d`、`1671172`、`290fb18`）：支持免审批 `todo_write`、SQLite 持久化、顶栏任务清单弹出面板、两层无痕提醒与自动续推、进程内并发 `subagent`（`read_only`/`inherit` + Preset 复用 + 级联取消 + 前端结果卡片）。
- **2026-12-31**：完成 **`web_fetch` / `search_web`**（SSRF 守卫 + 反提示词注入清洗 + DeepSeek API 驱动）与 **Skills / `AGENTS.md` 自动注入**（仅扫描 `.agents/skills` 与全局 `skills`）。
- **2026-12-30**：完成 **TD-006b** 实施：引入 `ts-rs` 为全部 API DTO 标注 `#[derive(TS)]`，新增 `ts_bindings.rs` 绑定导出与 CI 只读漂移门禁，`web/src/api/types.ts` 切换为自动生成类型并修复多处字段契约偏差。至此 **TD-001 ~ TD-016 100% 全部清零**。
- **2026-12-30**：完成 **TD-016** 实施：`sqlite_store.rs` 移除持久化路径的 `to_string_lossy()` 改为 `require_utf8_path` 显式校验并补齐跨平台单元测试。至此 **TD-001 ~ TD-016 全部治理收口**（仅 TD-006b `ts-rs` 按用户决策暂缓）。
- **2026-12-30**：完成 **TD-015** 实施：清理 `crates/app/Cargo.toml` 依赖（移除 `thiserror`、将 `rusqlite`/`async-trait` 移至 `[dev-dependencies]`、删除重复 `futures`/`serde_json`）。
- **2026-12-30**：完成 **TD-014** 实施：引入 `react-error-boundary` 与 `AppErrorFallback` 顶层兜底（支持 `resetKeys` 会话切换自动恢复）、在亮暗主题补齐 `--status-error` 语义色 Token 并替换全部 13 处硬编码 `#dc2626`。
- **2026-12-30**：完成 **TD-013** 实施：`ApiError::Internal` 不再向客户端透传内部错误原文并补齐单元测试；确认保留 `ErrorDetail.details` 与无状态 `/api/chat` 契约。
- **2026-12-30**：完成 **TD-012** 实施：`sqlite_schema::migrate` 抽出统一迁移 runner 与 SQL 表、`pump_events` 重构为 `EventPump` 消除双份转发逻辑、`ActorState::commit_durable` 简化 `handle_agent_event`（共消除 3 处生产代码 `#[expect(clippy::too_many_lines)]`），并将 `apply_event` 上提至 `SessionRecord::apply_event`。
- **2026-12-30**：完成 **TD-011** 实施：强化 Rust workspace clippy 严格规则、前端接入 `@biomejs/biome` 严格 lint 并清零 32 处存量告警、新增 `scripts/check.ps1` 与 `.github/workflows/ci.yml` 自动门禁（按用户决策保留 `build.rs` 联网安装）。
- **2026-12-29**：完成 **TD-010** 实施：将 1649 行 `SettingsDialog` 重构为基于 `SettingsSectionDefinition` 声明式注册的纯布局壳层，拆出 `GeneralSettingsTab`、`ProvidersSettingsTab`、`ProviderForm` 与 `settingsSections` 注册表，补齐删除 Provider 二次确认并修复移动端 `Dialog.Title` 可见性。
- **2026-12-29**：完成 **TD-009** 闭环：`SqliteSessionStore::delete_session` 与 `MemorySessionStore::delete_session` 原子清理已删除会话的 `session_events` 孤儿记录（归档保留完整历史、删除彻底释放空间），同步更新契约测试与 SQLite 单元测试。
- **2026-12-29**：完成 **TD-008** 实施：`EventHub` 升级为按 `receiver_count() == 0` 自动回收的分会话广播通道并接入 SSE、`pump_events` 使用有界 `BoundedTurnSet`（64）、`read_utf8` 增加 16 MiB 上限与流式限读、`FileCredentialStore` 磁盘 I/O 移入 `spawn_blocking`，并补齐 3 组单元测试。
- **2026-12-29**：完成 **TD-007** 实施：`SessionRuntime` 合并 `actors`/`deleting` 为统一 `ActorRegistry` 锁、新增基于 `Weak` 自动回收的 per-session 异步互斥锁串行化 `update_session`/`regenerate`/`submit`/`delete_session` 准入、`shutdown` 改为 `join_all` 并发停机，并补齐 3 组并发测试。
- **2026-12-29**：完成 **TD-006a**（SSE 可靠性根治）：识别 `EventSource.CLOSED` 并实施指数退避重连与 401 感知、检测 durable `seq` 断层自动 resync、为 resync 加防重入锁与解析错误熔断、补齐全部 14 种 `SessionEvent` 变体的字段级运行时校验及单元测试。
- **2026-12-29**：完成 **TD-005** 实施：按更新频率拆分 `WorkspaceContext` 为 5 个独立 `useMemo` Context 并提取 `ChatComposer` 隔离打字状态；核心消息与列表组件全部补齐 `React.memo`、稳定回调与基于 `turnId` 的稳定唯一 `key`；接入 `@tanstack/react-virtual` 实现历史消息动态高度虚拟滚动并与 `ConversationMinimap` 打通；新增 `stream_delta_batch` 与 rAF 流式合帧。
- **2026-12-29**：完成 **TD-004** 实施：`genai_bridge.rs` 引入 `VersionedReplayState`（`schema_version: 1`, `sdk: "genai-0.8"`），兼容 legacy 无版本状态，不兼容或畸形状态记录 `warn` 后自动回退至 `message.parts` 重建并保留原始 `replay_state`，补齐 3 组兼容性测试。
- **2026-12-29**：完成 **TD-003**（及 TD-009 索引部分）：实现按需 JSON 列读写与独立 `UPDATE`、基于 `Mutex + Condvar` 的有界 WAL `SqliteReadPool`（上限 4 连接）、启动恢复单会话损坏容错（保留原损坏 JSON）、Schema v8 删除冗余索引并新增 `idx_sessions_updated_at_id`，补齐 5 项测试（隔离/恢复/并发/`EXPLAIN QUERY PLAN`）。
- **2026-12-29**：完成 **TD-002** 实施：`SessionActor` 改为按需拉起、跑完即退（锁内原子关闭与 `generation` 摘除 + `ActorCleanupGuard`）、`inbox` 增加默认 16 条上限超限返 `Busy`、收拢 `ActorSpawnConfig` 消除 `too_many_arguments`，并补齐单元测试。
- **2026-12-29**：完成 **TD-001d** 与白名单外存在性探测修复：`SetCredentialRequest` / `CredentialsDocument` 脱敏 `Debug`、`FileCredentialStore::read_document` 改为打开句柄后先 `file.metadata()` 校验权限再读取、`tools/shared.rs` 优先按最长存在祖先校验白名单以消除文件存在性探测侧信道。至此 **TD-001** 全部闭环（`Fixed`）。
- **2026-12-29**：完成 **TD-001c** 实施：新增 `AuthManager`（常量时间密码校验、60s 失败限流、256-bit 内存会话 Cookie、Bearer 兼容、`Host`/`Origin` 中间件），`AppState::from_config` 未配密码时自动生成一次性启动密码，新增 `/api/auth/{status,login,logout}` 与前端 `LoginGate` / `401` 自动锁定 / 设置页锁定按钮并补齐前后端测试。
- **2026-12-29**：完成 **TD-001b** 实施：升级 `ToolContext` 为多目录白名单与默认拒绝（`deny_all`）、新增热重载 `WorkspacePolicyStore`（`workspace_policy.toml`）与 `GET/PUT /api/workspace-policy`、SQLite schema v7 新增会话 `extra_roots` 持久化并在 `SessionActor` 执行 turn 时动态拼接两级白名单、前端设置页与会话顶栏同步支持可视化配置。
- **2026-12-29**：完成 **TD-001a** 修复：新增 `POST /api/providers/{provider_id}/discover-models`、移除草稿端点 `credential_id` 字段、`discovery.rs` 禁用自动重定向并限制响应体为 `2 MiB`、前端 `SettingsDialog` 与 `providers.ts` 同步收口并补齐前后端测试。
- **2026-12-29**：基于 `b197a74` 完成首次全量前后端与基础设施技术债审计，建立跟踪文档（TD-001 ~ TD-016）；TD-001 进入方案决策阶段（`In Decision`）。
