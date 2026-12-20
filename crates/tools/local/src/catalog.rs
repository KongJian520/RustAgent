//! Meta-tools providing lazy discovery of the preinstalled security tool catalog:
//! `tool_search` (browse), `tool_load` (activate a tool's schema) and `tool_unload`.

use std::fmt::Write as _;
use std::sync::Weak;

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec,
};
use serde::Deserialize;
use serde_json::json;

use crate::registry::LocalToolRegistry;

/// Name of the catalog search meta-tool.
pub const TOOL_SEARCH: &str = "tool_search";
/// Name of the catalog load meta-tool.
pub const TOOL_LOAD: &str = "tool_load";
/// Name of the catalog unload meta-tool.
pub const TOOL_UNLOAD: &str = "tool_unload";

fn parse_args<T: serde::de::DeserializeOwned>(args: &serde_json::Value) -> Result<T, ToolOutput> {
    serde_json::from_value(args.clone())
        .map_err(|err| ToolOutput::error(format!("invalid arguments: {err}")))
}

fn summarize(description: &str, max_chars: usize) -> String {
    let one_line = description
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if one_line.chars().count() <= max_chars {
        return one_line;
    }
    let mut out: String = one_line.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Searches the hidden optional tool catalog by keywords.
#[derive(Clone)]
pub struct ToolSearchTool {
    registry: Weak<LocalToolRegistry>,
}

impl ToolSearchTool {
    /// Creates a search tool bound to `registry` without creating a reference cycle.
    #[must_use]
    pub fn new(registry: Weak<LocalToolRegistry>) -> Self {
        Self { registry }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

impl Tool for ToolSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_SEARCH.into(),
            description: "Search the optional catalog of preinstalled security tools (nmap, \
                sqlmap, ffuf, gobuster, hydra, gdb, ...) without loading their schemas. \
                Use this whenever you need a capability not in your current tool list; \
                then call tool_load(name) to activate a matching tool. Query '*' lists all."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Keywords, e.g. 'sql injection', 'web fuzz', 'debugger', or '*'."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 25, "description": "Maximum hits (default 10)."}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: SearchArgs = match parse_args(&call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            let Some(registry) = self.registry.upgrade() else {
                return Ok(ToolOutput::error("tool catalog is no longer available"));
            };
            let hits = registry.search_catalog(&args.query, args.limit.unwrap_or(10).clamp(1, 25));
            if hits.is_empty() {
                return Ok(ToolOutput::ok(format!(
                    "No optional catalog tools matched `{}`. Use query '*' to list the whole catalog.",
                    args.query
                )));
            }
            let mut out = format!(
                "Found {} catalog tool(s) for `{}`:\n",
                hits.len(),
                args.query
            );
            for (spec, loaded) in &hits {
                let _ = writeln!(
                    out,
                    "- [{}] {} — {} (call `tool_load` with {{\"name\":\"{}\"}} to activate)",
                    if *loaded { "loaded" } else { "lazy" },
                    spec.name,
                    summarize(&spec.description, 220),
                    spec.name
                );
            }
            out.push_str("Loaded tools appear in your tool list on the next model step.");
            Ok(ToolOutput::ok(out))
        })
    }
}

/// Activates one catalog tool so its full schema is included in later model requests.
#[derive(Clone)]
pub struct ToolLoadTool {
    registry: Weak<LocalToolRegistry>,
}

impl ToolLoadTool {
    /// Creates a load tool bound to `registry`.
    #[must_use]
    pub fn new(registry: Weak<LocalToolRegistry>) -> Self {
        Self { registry }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadArgs {
    name: String,
}

impl Tool for ToolLoadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_LOAD.into(),
            description: "Activate a catalog tool by name (see tool_search). After loading, its \
                full schema appears in your tool list on the next step and you can call it. \
                Loading a tool uses context, so unload tools you no longer need with tool_unload."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Exact catalog tool name, e.g. sqlmap_scan."}
                },
                "required": ["name"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: LoadArgs = match parse_args(&call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            let Some(registry) = self.registry.upgrade() else {
                return Ok(ToolOutput::error("tool catalog is no longer available"));
            };
            match registry.load(args.name.trim()) {
                Ok(spec) => Ok(ToolOutput::ok(format!(
                    "Loaded `{}`. {}\nIt is available in your tool list from the next step; \
                     call it directly by name.",
                    spec.name,
                    summarize(&spec.description, 400)
                ))),
                Err(err) => Ok(ToolOutput::error(err)),
            }
        })
    }
}

/// Hides a loaded catalog tool again to free context.
#[derive(Clone)]
pub struct ToolUnloadTool {
    registry: Weak<LocalToolRegistry>,
}

impl ToolUnloadTool {
    /// Creates an unload tool bound to `registry`.
    #[must_use]
    pub fn new(registry: Weak<LocalToolRegistry>) -> Self {
        Self { registry }
    }
}

impl Tool for ToolUnloadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_UNLOAD.into(),
            description: "Unload a previously loaded catalog tool so its schema stops occupying \
                context. Use tool_search / tool_load to bring it back later."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: LoadArgs = match parse_args(&call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            let Some(registry) = self.registry.upgrade() else {
                return Ok(ToolOutput::error("tool catalog is no longer available"));
            };
            match registry.unload(args.name.trim()) {
                Ok(()) => Ok(ToolOutput::ok(format!(
                    "Unloaded `{}`. Use tool_search / tool_load to activate it again if needed.",
                    args.name.trim()
                ))),
                Err(err) => Ok(ToolOutput::error(err)),
            }
        })
    }
}
