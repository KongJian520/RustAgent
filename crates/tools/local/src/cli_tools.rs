//! Lazy catalog entries for preinstalled command-line security tools.
//!
//! Each [`CliTool`] executes its binary directly with an argv array (no shell), enforces a
//! timeout, spills large output to an artifact and is registered via `register_lazy` — its
//! schema only reaches the model after `tool_search` + `tool_load`.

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
use crate::shell::kill_process_group;

/// Static definition of one CLI-backed catalog tool.
#[derive(Debug, Clone, Copy)]
pub struct CliToolDef {
    /// Tool name exposed to the model.
    pub name: &'static str,
    /// Executable looked up on PATH.
    pub binary: &'static str,
    /// Human/model-facing description of what the tool does and typical flags.
    pub description: &'static str,
    /// Example argument array, e.g. `["-sV", "10.0.0.1"]`.
    pub example: &'static str,
    /// Side-effect classification.
    pub mutability: ToolMutability,
    /// Default timeout in seconds when the call does not provide one.
    pub default_timeout_secs: u64,
}

/// A lazily loaded preinstalled CLI tool.
#[derive(Debug, Clone)]
pub struct CliTool {
    def: CliToolDef,
    settings: Arc<ToolSettings>,
}

impl CliTool {
    /// Creates a CLI tool from its static definition and shared limits.
    #[must_use]
    pub fn new(def: CliToolDef, settings: Arc<ToolSettings>) -> Self {
        Self { def, settings }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CliArgs {
    args: Vec<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

impl Tool for CliTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.def.name.into(),
            description: format!(
                "{}\n\nInvocation: `{}` is executed directly with the argv array in `args` \
                 (no shell involved — do not include the binary name itself). Example args: {}",
                self.def.description, self.def.binary, self.def.example
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "args": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Argument vector passed to the binary, e.g. [\"-sV\", \"10.0.0.1\"]."
                    },
                    "timeout_secs": {"type": "integer", "minimum": 1, "description": "Optional wall-clock timeout (bounded by the harness)."}
                },
                "required": ["args"],
                "additionalProperties": false
            }),
            mutability: self.def.mutability,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: CliArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let timeout_secs = args
                .timeout_secs
                .unwrap_or(self.def.default_timeout_secs)
                .max(1)
                .min(self.settings.max_timeout.as_secs().max(1));
            let timeout = Duration::from_secs(timeout_secs);

            let mut command = tokio::process::Command::new(self.def.binary);
            command
                .args(&args.args)
                .current_dir(ctx.workspace.root())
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
                    return Ok(ToolOutput::error(format!(
                        "failed to spawn `{}`: {err}",
                        self.def.binary
                    )));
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
                        "`{}` timed out after {}s and was killed (args: {:?})",
                        self.def.binary, timeout_secs, args.args
                    )))
                }
                Ok(Err(err)) => Ok(ToolOutput::error(format!(
                    "failed to execute `{}`: {err}",
                    self.def.binary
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
                    Ok(self
                        .settings
                        .finalize(self.def.name, &call.call_id, text, status)
                        .await)
                }
            }
        })
    }
}
