//! `shell_exec`: run a shell command inside the workspace with timeout, cancellation,
//! output capture, and artifact spilling.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec, ToolStatus,
};
use serde::Deserialize;
use serde_json::json;

use crate::settings::ToolSettings;

/// Runs `sh -c <command>` with captured output and a hard wall-clock timeout.
#[derive(Debug, Clone)]
pub struct ShellExecTool {
    settings: Arc<ToolSettings>,
}

impl ShellExecTool {
    /// Creates a shell tool bound to the shared limits.
    #[must_use]
    pub fn new(settings: Arc<ToolSettings>) -> Self {
        Self { settings }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArgs {
    command: String,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    workdir: Option<String>,
}

#[cfg(unix)]
pub(crate) fn kill_process_group(pid: Option<u32>) {
    use std::process::Command;
    if let Some(pid) = pid {
        let _ = Command::new("kill")
            .arg("-KILL")
            .arg(format!("-{pid}"))
            .status();
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: Option<u32>) {}

impl Tool for ShellExecTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell_exec".into(),
            description: "Run a non-interactive shell command inside the workspace via \
                `sh -c`. Returns exit code, stdout and stderr. Use it for builds, tests, \
                scripts, and network probing. Interactive/TUI programs are not supported. \
                Prefer a timeout_secs for long-running or potentially hanging commands."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Shell command line passed to sh -c."},
                    "timeout_secs": {"type": "integer", "minimum": 1, "description": "Wall-clock timeout; capped by the harness."},
                    "workdir": {"type": "string", "description": "Working directory relative to the workspace root (default workspace root)."}
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: ShellArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            if args.command.trim().is_empty() {
                return Ok(ToolOutput::error("command must not be empty"));
            }

            let cwd = if let Some(raw) = &args.workdir {
                match ctx
                    .workspace
                    .resolve_path(Path::new(raw))
                    .map_err(|err| ToolOutput::error(err.to_string()))
                {
                    Ok(path) => path,
                    Err(out) => return Ok(out),
                }
            } else {
                ctx.workspace.root().to_path_buf()
            };
            if !cwd.is_dir() {
                return Ok(ToolOutput::error(format!(
                    "workdir `{}` does not exist or is not a directory",
                    args.workdir.as_deref().unwrap_or(".")
                )));
            }

            let requested = Duration::from_secs(
                args.timeout_secs
                    .unwrap_or_else(|| self.settings.default_timeout.as_secs().max(1)),
            );
            let timeout = requested
                .min(self.settings.max_timeout)
                .max(Duration::from_secs(1));

            let mut command = tokio::process::Command::new("sh");
            command
                .arg("-c")
                .arg(&args.command)
                .current_dir(&cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            #[cfg(unix)]
            {
                command.process_group(0);
            }

            let child = match command.spawn() {
                Ok(child) => child,
                Err(err) => {
                    return Ok(ToolOutput::error(format!("failed to spawn shell: {err}")));
                }
            };
            let pid = child.id();
            let wait = child.wait_with_output();
            tokio::pin!(wait);

            let outcome = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    kill_process_group(pid);
                    return Err(ProtocolError::Cancelled);
                }
                res = tokio::time::timeout(timeout, wait.as_mut()) => res,
            };

            match outcome {
                Err(_elapsed) => {
                    kill_process_group(pid);
                    Ok(ToolOutput::error(format!(
                        "command timed out after {}s and was killed\ncommand: {}",
                        timeout.as_secs(),
                        args.command
                    )))
                }
                Ok(Err(err)) => Ok(ToolOutput::error(format!(
                    "failed to execute command: {err}"
                ))),
                Ok(Ok(output)) => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let exit = output
                        .status
                        .code()
                        .map_or_else(|| "signal".to_owned(), |code| code.to_string());
                    let mut text = format!("exit_code: {exit}\nstdout:\n{stdout}");
                    if !stdout.is_empty() && !stdout.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str("stderr:\n");
                    text.push_str(&stderr);
                    if !stderr.is_empty() && !stderr.ends_with('\n') {
                        text.push('\n');
                    }
                    let status = if output.status.success() {
                        ToolStatus::Success
                    } else {
                        ToolStatus::Error
                    };
                    let mut final_output = self
                        .settings
                        .finalize("shell_exec", &call.call_id, text, status)
                        .await;
                    if let Some(artifact) = &final_output.artifact_path {
                        final_output.content.push_str(&format!(
                            "\n[full output saved to {}]\n",
                            artifact.display()
                        ));
                    }
                    Ok(final_output)
                }
            }
        })
    }
}
