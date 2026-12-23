//! Lazy catalog entries for preinstalled command-line security tools.
//!
//! Each [`CliTool`] executes its binary directly with an argv array (no shell), enforces a
//! timeout, spills large output to an artifact and is registered via `register_lazy` — its
//! schema only reaches the model after `tool_search` + `tool_load`.

use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::sha256::domain_separated_sha256_hex;
use harness_protocol::{
    ConcurrencyClass, EffectClass, ProtocolError, Tool, ToolExecContext, ToolInvocation,
    ToolMutability, ToolOutput, ToolSpec,
};
use serde::Deserialize;
use serde_json::json;

use crate::exec::ExecCommandTool;
use crate::settings::ToolSettings;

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
    /// Effect-journal classification. Read-like scanners are explicitly idempotent;
    /// attacks or process execution that can mutate external/local state are side-effecting.
    pub effect_class: EffectClass,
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

    fn effect_class(&self) -> EffectClass {
        self.def.effect_class
    }

    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        if self.def.effect_class != EffectClass::SideEffecting {
            return None;
        }
        let session = inv.session_id.to_string();
        let args = inv
            .arguments
            .get("args")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut parts: Vec<&[u8]> = vec![session.as_bytes(), self.def.name.as_bytes()];
        for arg in &args {
            parts.push(arg.as_bytes());
        }
        Some(domain_separated_sha256_hex("harness.cli_tool.v1", &parts))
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
            // Reuse the same argv-only, process-wrap, bounded-capture implementation as
            // exec_command. Convert this tool's {args, timeout_secs} into its schema.
            let mut forwarded = call;
            forwarded.arguments = json!({
                "program": self.def.binary,
                "args": args.args,
                "timeout_secs": timeout_secs
            });
            ExecCommandTool::new(Arc::clone(&self.settings))
                .execute(forwarded, ctx)
                .await
        })
    }
}
