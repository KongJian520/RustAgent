//! `exec_command`: argv-based process execution without a shell.
//!
//! The harness, not the model, owns the working directory. Args are passed literally to the
//! program; pipes, redirects, globs, and variable expansion are not interpreted.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::BoxFuture;
use harness_protocol::sha256::domain_separated_sha256_hex;
use harness_protocol::{
    ConcurrencyClass, EffectClass, ProtocolError, Tool, ToolCallId, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolSpec, ToolStatus,
};
#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{KillOnDrop, TokioCommandWrap};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;

use crate::settings::ToolSettings;

const SHELL_PROGRAMS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ash", "ksh", "fish", "csh", "tcsh",
];

/// Hard memory cap for each captured stream. Data beyond this is drained and discarded so
/// a runaway child cannot OOM the harness or get SIGPIPE.
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

type CaptureResult = std::io::Result<(Vec<u8>, u64)>;
type CaptureTask = JoinHandle<CaptureResult>;

async fn read_capped(mut reader: impl AsyncRead + Unpin) -> std::io::Result<(Vec<u8>, u64)> {
    let mut captured = Vec::new();
    let mut total = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        let remaining = MAX_CAPTURE_BYTES.saturating_sub(captured.len());
        if remaining > 0 {
            captured.extend_from_slice(&buf[..n.min(remaining)]);
        }
    }
    Ok((captured, total))
}

fn captured_text(mut bytes: Vec<u8>, total: u64, stream: &str) -> String {
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if total > bytes.len() as u64 {
        let discarded = total - bytes.len() as u64;
        bytes.clear();
        return format!(
            "{text}\n[... {stream} capture capped at {MAX_CAPTURE_BYTES} bytes; {discarded} more bytes discarded ...]"
        );
    }
    text
}

fn program_basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

fn is_shell_program(program: &str) -> bool {
    let base = program_basename(program);
    SHELL_PROGRAMS
        .iter()
        .any(|shell| shell.eq_ignore_ascii_case(base))
}

async fn collect_output(handle: Option<CaptureTask>) -> (Vec<u8>, u64) {
    match handle {
        Some(handle) => match handle.await {
            Ok(Ok(captured)) => captured,
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "exec_command output read failed");
                (Vec::new(), 0)
            }
            Err(_) => (Vec::new(), 0),
        },
        None => (Vec::new(), 0),
    }
}

fn abort_output(stdout: Option<CaptureTask>, stderr: Option<CaptureTask>) {
    if let Some(handle) = stdout {
        handle.abort();
    }
    if let Some(handle) = stderr {
        handle.abort();
    }
}

/// Runs a program directly with an argv vector inside the workspace.
#[derive(Debug, Clone)]
pub struct ExecCommandTool {
    settings: Arc<ToolSettings>,
}

impl ExecCommandTool {
    /// Creates an argv-based exec tool bound to the shared limits.
    #[must_use]
    pub fn new(settings: Arc<ToolSettings>) -> Self {
        Self { settings }
    }

    async fn run_command(
        &self,
        args: &ExecArgs,
        cwd: &Path,
        call_id: &ToolCallId,
        ctx: &ToolExecContext,
    ) -> Result<ToolOutput, ProtocolError> {
        let requested = Duration::from_secs(
            args.timeout_secs
                .unwrap_or_else(|| self.settings.default_timeout.as_secs().max(1)),
        );
        let timeout = requested
            .min(self.settings.max_timeout)
            .max(Duration::from_secs(1));

        let mut command = tokio::process::Command::new(&args.program);
        command
            .args(&args.args)
            .current_dir(cwd)
            .stdin(if args.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut wrapped: TokioCommandWrap = command.into();
        #[cfg(unix)]
        wrapped.wrap(ProcessGroup::leader());
        #[cfg(windows)]
        wrapped.wrap(JobObject);
        wrapped.wrap(KillOnDrop);

        let mut child = match wrapped.spawn() {
            Ok(child) => child,
            Err(err) => {
                let hint = if err.kind() == std::io::ErrorKind::PermissionDenied {
                    "; if this is a local script or binary, make it executable first (chmod +x)"
                } else {
                    ""
                };
                return Ok(ToolOutput::error(format!(
                    "failed to spawn `{}`: {err}{hint}",
                    args.program
                )));
            }
        };
        if let Some(mut stdin) = child.stdin().take() {
            let input = args.stdin.clone().unwrap_or_default();
            tokio::spawn(async move {
                if let Err(err) = stdin.write_all(input.as_bytes()).await {
                    tracing::debug!(error = %err, "exec_command stdin writer failed");
                }
            });
        }
        let stdout_task = child
            .stdout()
            .take()
            .map(|stdout| tokio::spawn(read_capped(stdout)));
        let stderr_task = child
            .stderr()
            .take()
            .map(|stderr| tokio::spawn(read_capped(stderr)));

        let wait_outcome = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => None,
            result = tokio::time::timeout(timeout, Box::into_pin(child.wait())) => Some(result),
        };

        match wait_outcome {
            None => {
                let _ = Box::into_pin(child.kill()).await;
                abort_output(stdout_task, stderr_task);
                Err(ProtocolError::Cancelled)
            }
            Some(Err(_elapsed)) => {
                let _ = Box::into_pin(child.kill()).await;
                abort_output(stdout_task, stderr_task);
                Ok(ToolOutput::error(format!(
                    "command timed out after {}s and was killed\nprogram: {}\nargs: {:?}",
                    timeout.as_secs(),
                    args.program,
                    args.args
                )))
            }
            Some(Ok(Err(err))) => {
                abort_output(stdout_task, stderr_task);
                Ok(ToolOutput::error(format!(
                    "failed to wait for `{}`: {err}",
                    args.program
                )))
            }
            Some(Ok(Ok(status))) => {
                self.finish_success(
                    status,
                    stdout_task,
                    stderr_task,
                    call_id,
                    &crate::settings::artifact_namespace(ctx.workspace.root()),
                )
                .await
            }
        }
    }

    async fn finish_success(
        &self,
        status: std::process::ExitStatus,
        stdout_task: Option<CaptureTask>,
        stderr_task: Option<CaptureTask>,
        call_id: &ToolCallId,
        namespace: &str,
    ) -> Result<ToolOutput, ProtocolError> {
        let (stdout_bytes, stdout_total) = collect_output(stdout_task).await;
        let (stderr_bytes, stderr_total) = collect_output(stderr_task).await;
        let stdout = captured_text(stdout_bytes, stdout_total, "stdout");
        let stderr = captured_text(stderr_bytes, stderr_total, "stderr");
        let exit = status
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
        let tool_status = if status.success() {
            ToolStatus::Success
        } else {
            ToolStatus::Error
        };
        let mut final_output = self
            .settings
            .finalize(namespace, "exec_command", call_id, text, tool_status)
            .await;
        if let Some(artifact) = &final_output.artifact_path {
            let _ = writeln!(
                final_output.content,
                "\n[full output saved to {}]",
                artifact.display()
            );
        }
        Ok(final_output)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecArgs {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

impl Tool for ExecCommandTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "exec_command".into(),
            description: "Run one program directly WITHOUT a shell: program + args are passed \
                literally (no pipes, redirection, globbing, command substitution or variable \
                expansion). The framework already sets the working directory to the workspace \
                root: do NOT add `cd`; pass a relative `cwd` only for a subdirectory. Use \
                `python3` with a script file for multi-line work, or its `-c` argument. Do not \
                set `program` to a shell interpreter (sh/bash/...) or to `exec_command` itself. \
                Use the `timeout_secs` field for time limits instead of wrapping with the \
                `timeout` binary. Returns exit_code, stdout and stderr; timeout/cancel kills \
                the whole process group."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "program": {"type": "string", "description": "Executable name or path, e.g. curl, python3, nmap, ffuf (resolved via PATH when relative)."},
                    "args": {"type": "array", "items": {"type": "string"}, "description": "Argument vector passed literally, e.g. [\"-sS\", \"-i\", \"http://host/\"]."},
                    "cwd": {"type": "string", "description": "Working directory relative to the workspace root (default: the root itself)."},
                    "stdin": {"type": "string", "description": "Optional text piped to the program's stdin."},
                    "timeout_secs": {"type": "integer", "minimum": 1, "description": "Wall-clock timeout; capped by the harness."}
                },
                "required": ["program", "args"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::SideEffecting
    }

    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        let session = inv.session_id.to_string();
        let program = inv
            .arguments
            .get("program")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let args = inv
            .arguments
            .get("args")
            .and_then(serde_json::Value::as_array)
            .map(|args| {
                args.iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let cwd = inv
            .arguments
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let stdin = inv
            .arguments
            .get("stdin")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let mut parts: Vec<&[u8]> = vec![
            session.as_bytes(),
            program.as_bytes(),
            cwd.as_bytes(),
            stdin.as_bytes(),
        ];
        for arg in &args {
            parts.push(arg.as_bytes());
        }
        Some(domain_separated_sha256_hex(
            "harness.exec_command.v1",
            &parts,
        ))
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: ExecArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let program = args.program.trim();
            if program.is_empty() {
                return Ok(ToolOutput::error("program must not be empty"));
            }
            if program.contains(char::is_whitespace) || program.contains('\0') {
                return Ok(ToolOutput::error(
                    "program must be a single executable name/path; pass arguments via `args`",
                ));
            }
            if is_shell_program(program) {
                return Ok(ToolOutput::error(
                    "shell interpreters are not allowed through exec_command; use python3 \
                     or write a script and run its interpreter with argv",
                ));
            }
            let base = program_basename(program);
            if base.eq_ignore_ascii_case("exec_command") {
                return Ok(ToolOutput::error(
                    "program must be an executable name/path, not the tool name `exec_command`; \
                     pass the real program (for example `python3` or `curl`)",
                ));
            }
            if base.eq_ignore_ascii_case("timeout") && args.args.iter().any(|arg| arg == "-c") {
                return Ok(ToolOutput::error(
                    "`timeout -c` is not a Python launcher; pass program `python3` with \
                     args [\"-c\", ...] and set the `timeout_secs` field instead",
                ));
            }
            let cwd = if let Some(raw) = &args.cwd {
                match ctx.workspace.resolve_path(Path::new(raw)) {
                    Ok(path) => path,
                    Err(err) => return Ok(ToolOutput::error(err.to_string())),
                }
            } else {
                ctx.workspace.root().to_path_buf()
            };
            if !cwd.is_dir() {
                return Ok(ToolOutput::error(format!(
                    "cwd `{}` does not exist or is not a directory",
                    args.cwd.as_deref().unwrap_or(".")
                )));
            }
            self.run_command(&args, &cwd, &call.call_id, &ctx).await
        })
    }
}
