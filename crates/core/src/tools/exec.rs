//! Controlled shell command execution (`exec`) tool with working-directory
//! allowlist validation, bounded output, timeout, and cooperative cancellation.

use std::fmt::Write as _;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

use crate::tools::schema::{ObjectSchema, PropertySchema};
use crate::tools::shared::{
    Access, optional_positive_usize, optional_string, parse_arguments, reject_unknown_keys,
    required_string, resolve_workspace_path,
};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

const DEFAULT_TIMEOUT_SECS: usize = 60;
const MAX_TIMEOUT_SECS: usize = 600;
const MAX_EXEC_OUTPUT_BYTES: usize = 64 * 1024;

/// Built-in tool that executes shell commands inside an allowed working directory.
pub struct ExecTool;

#[async_trait]
impl Tool for ExecTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "exec".to_owned(),
            description: "Execute a shell command in the workspace directory (uses `cmd /C` on Windows and `sh -c` on Unix). Enforces a timeout, output cap, and cancellation.".to_owned(),
            schema: ObjectSchema::new()
                .property(
                    "command",
                    PropertySchema::string("Shell command string to execute."),
                )
                .property(
                    "cwd",
                    PropertySchema::string("Optional working directory relative to the workspace root (must be inside allowed directories)."),
                )
                .property(
                    "timeout_secs",
                    PropertySchema::integer("Command timeout in seconds (default 60, max 600).")
                        .minimum(1),
                )
                .required(&["command"])
                .into_value(),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let map = match parse_arguments(&arguments) {
            Ok(map) => map,
            Err(error) => return ToolOutput::error(error),
        };
        if let Err(error) = reject_unknown_keys(map, &["command", "cwd", "timeout_secs"]) {
            return ToolOutput::error(error);
        }
        let command = match required_string(map, "command") {
            Ok(value) if !value.trim().is_empty() => value.to_owned(),
            Ok(_) => return ToolOutput::error("`command` must not be empty"),
            Err(error) => return ToolOutput::error(error),
        };
        let raw_cwd = match optional_string(map, "cwd") {
            Ok(Some(value)) if !value.trim().is_empty() => value.to_owned(),
            Ok(_) => ".".to_owned(),
            Err(error) => return ToolOutput::error(error),
        };
        let timeout_secs = match optional_positive_usize(map, "timeout_secs") {
            Ok(Some(value)) => value.min(MAX_TIMEOUT_SECS),
            Ok(None) => DEFAULT_TIMEOUT_SECS,
            Err(error) => return ToolOutput::error(error),
        };

        let cwd = match resolve_workspace_path(context, &raw_cwd, Access::Existing) {
            Ok(path) if path.is_dir() => path,
            Ok(_) => {
                return ToolOutput::error(format!(
                    "working directory `{raw_cwd}` is not a directory"
                ));
            }
            Err(error) => return ToolOutput::error(error),
        };

        let mut cmd = build_shell_command(&command);
        cmd.current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                return ToolOutput::error(format!("failed to spawn shell command: {error}"));
            }
        };

        let stdout_task = child
            .stdout
            .take()
            .map(|stream| tokio::spawn(read_bounded(stream, MAX_EXEC_OUTPUT_BYTES)));
        let stderr_task = child
            .stderr
            .take()
            .map(|stream| tokio::spawn(read_bounded(stream, MAX_EXEC_OUTPUT_BYTES)));

        let timeout = Duration::from_secs(u64::try_from(timeout_secs).unwrap_or(60));
        let status = tokio::select! {
            biased;
            () = context.cancel.cancelled() => {
                kill_process_tree(&mut child).await;
                return ToolOutput::error("command cancelled by user");
            }
            () = tokio::time::sleep(timeout) => {
                kill_process_tree(&mut child).await;
                return ToolOutput::error(format!("command timed out after {timeout_secs}s"));
            }
            res = child.wait() => match res {
                Ok(status) => status,
                Err(error) => return ToolOutput::error(format!("failed to wait for command: {error}")),
            }
        };

        let (stdout, stdout_trunc) = join_output(stdout_task).await;
        let (stderr, stderr_trunc) = join_output(stderr_task).await;

        let code = status.code().unwrap_or(-1);
        let mut rendered = String::new();
        let _ = writeln!(rendered, "exit_code: {code}");
        if !stdout.is_empty() {
            let _ = writeln!(rendered, "\nstdout:\n{stdout}");
            if stdout_trunc {
                rendered.push_str("\n[stdout truncated at 64 KiB]\n");
            }
        }
        if !stderr.is_empty() {
            let _ = writeln!(rendered, "\nstderr:\n{stderr}");
            if stderr_trunc {
                rendered.push_str("\n[stderr truncated at 64 KiB]\n");
            }
        }
        let trimmed = rendered.trim_end().to_owned();
        if status.success() {
            ToolOutput::success(trimmed)
        } else {
            ToolOutput::error(trimmed)
        }
    }
}

#[cfg(windows)]
fn build_shell_command(command: &str) -> Command {
    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/C", command]);
    cmd
}

#[cfg(not(windows))]
fn build_shell_command(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", command]);
    cmd
}

async fn kill_process_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

async fn read_bounded<R>(mut reader: R, limit: usize) -> (String, bool)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let remaining = limit - buf.len();
                    let take = n.min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }
    (String::from_utf8_lossy(&buf).into_owned(), truncated)
}

async fn join_output(task: Option<tokio::task::JoinHandle<(String, bool)>>) -> (String, bool) {
    match task {
        Some(handle) => handle.await.unwrap_or_else(|_| (String::new(), false)),
        None => (String::new(), false),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::ExecTool;
    use crate::tools::{Tool, ToolContext, ToolStatus};

    #[tokio::test]
    async fn exec_tool_runs_command_inside_workspace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = ToolContext::new(dir.path());
        let output = ExecTool
            .call(&ctx, json!({"command": "echo hello_exec"}))
            .await;
        assert_eq!(output.status, ToolStatus::Success);
        assert!(output.content.contains("exit_code: 0"));
        assert!(output.content.contains("hello_exec"));
    }

    #[tokio::test]
    async fn exec_tool_refuses_when_workspace_allowlist_is_empty() {
        let ctx = ToolContext::deny_all();
        let output = ExecTool.call(&ctx, json!({"command": "echo nope"})).await;
        assert_eq!(output.status, ToolStatus::Error);
        assert!(output.content.contains("disabled"));
    }
}
