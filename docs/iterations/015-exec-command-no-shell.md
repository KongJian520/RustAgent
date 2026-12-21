# Iteration 015 — 参数化 exec_command，去掉 sh -c

日期：2026-12-21

日志显示 worker 78% 的 shell_exec 以 `cd /workspace/<code>` 开头（`workdir` 参数仅用 6/2173 次），
且有 176 次 `python3 - <<EOF`；cwd 应由 harness 管、命令不应经过 shell。

- 新增 `exec_command` 工具（`harness-tools-local/src/exec.rs`）：
  `{ program: String, args: [String], cwd?: String, stdin?: String, timeout_secs?: u64 }`。
  - 直接 `tokio::process::Command::new(program).args(args)`，**不经过 sh**；args 原样传递，
    meta 字符、`$(...)`、`;` 不被解释。
  - cwd 默认 `WorkspaceView.root()`；`cwd` 走 `WorkspaceView.resolve_path`，越界报错。
    prompt 明确说明不要 `cd`，用 `cwd`。
  - stdin 通过 piped child stdin 写入；stdout/stderr 并发读；输出仍走 16KB artifact 逻辑。
  - 拒绝 shell 解释器作为 program（sh/bash/dash/zsh/ash/ksh/fish/csh/tcsh），避免绕过。
  - 进程生命周期：`process-wrap` 8.2.2（tokio1 feature）+ `TokioCommandWrap`：
    Unix `ProcessGroup::leader()`，Windows `JobObject`，`KillOnDrop`；timeout/cancel 时
    `kill()` 杀整个进程组并等子进程退出，不再调用外部 `kill` 命令，也不只杀直接子进程。
  - success 输出分离成 `finish_success`；新增 11 个 local tests：argv 原样（`;`/`$()`不执行）、
    默认 cwd/subdir、stdin、越界、拒绝 shell、timeout 杀孙进程。
- `tools.local` 默认注册 `exec_command`，**不再注册 `shell_exec`**（旧实现/测试暂时保留导出，
  方便比较，但模型看不到它）。
- `harness-policy` 的 command_prefix/regex 匹配扩展：有 `command` 字段时用旧逻辑；
  否则用 `program + args.join(" ")`，因此既有规则迁移为 `tool = "exec_command"`；
  `policy.toml` / `policy.tsecbench.toml` 同步。
- prompt 增加：工具调用已以 workspace root 为 cwd、不要 `cd`；用 exec_command 的
  program+args，多行代码用 fs_write 写脚本后以解释器 argv 运行。
- 更新 e2e_blackboard / e2e_tools_policy 脚本化模型为 exec_command（python3 -c）。
- 依赖新增：`process-wrap = 8.2.2`（原来考虑的 command-group 已停止维护，后继 process-wrap）。
- 验证：fmt / strict clippy / cargo test --workspace 全绿；0 个 `#[allow]`。
