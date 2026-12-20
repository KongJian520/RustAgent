# Iteration 001 — 行动层：`tools.local` + `policy.default`

日期：2026-12-20

## 假设

harness 只有「聊天」能力时，任何自主解题都无从谈起。第一步先让它**能安全地动手**：
在既有微内核上补齐 Phase 2 缺失的本地工具与工具前策略门禁，不改动内核与 runner。

## 变更

- 新增 `crates/tools/local`（`harness-tools-local`，plugin id `tools.local`）
  - 提供 `ToolRegistry` 与 `WorkspaceView` 两个 capability。
  - 工具：`fs_read`（行号/分段）、`fs_write`、`fs_edit`、`fs_list`、`fs_search`（正则递归）、
    `shell_exec`（`sh -c`、超时、取消、进程组回收、退出码）。
  - `LocalWorkspace` 做词法归一化 + 已存在祖先的 `canonicalize`，阻止 `..` 与符号链接逃逸。
  - 输出超过 `max_inline_output_bytes` 时落盘到 `.harness/artifacts/<tool>-<call_id>.log`，
    上下文只保留首尾预览 + 路径。
- 新增 `crates/policy`（`harness-policy`，plugin id `policy.default`）
  - 解析 `policy.toml`：`default_action`、`rules[]`（`tool` / `mutability` / `command_prefix` /
    `command_regex` / `action` / `reason`），按文件顺序 first-match-wins。
  - 以 `Priority::HIGH` 注册 `BeforeToolHook`；`deny` 与未接入审批通道的 `ask` 都短路成
    `ToolOutput::denied(...)` 返回给模型，不执行工具。
  - `unattended_ask_action = "allow" | "deny"`（默认 `deny`）。
- `crates/app`：`PluginCatalog` 注册两个新插件；`profiles/local-coding.toml` 显式声明
  `unattended_ask_action = "deny"`。
- 新增 `crates/app/tests/e2e_tools_policy.rs`：脚本化 `ModelProvider` 发出真实 tool call，
  经 `ReactRunner → Context → BeforeToolHook → ShellExecTool → JSONL/SQLite` 全链路验证。

## 验证

- `cargo test --workspace` 全绿。
- 新测试覆盖：模型收到 6 个工具 spec；`shell_exec` 生成文件并把 stdout 作为 tool message
  回灌给模型；策略拒绝 `rm -rf` 后目标文件仍在；未命中白名单的命令在无人值守下降级为 deny。

## 已知边界

- 尚无交互式审批（`ask` 只能降级为 allow/deny）；`PolicyGate` / 审批记忆留待后续。
- 工具输出目前只在结束时返回，没有逐 chunk 的流式 `OutputSink` 转发。
- `shell_exec` 超时会 best-effort `kill -KILL -<pgid>`；非 Unix 平台只依赖 `kill_on_drop`。
- `fs_search` 跳过 `.git` / `node_modules` / `target` / `.harness` 与二进制文件。
