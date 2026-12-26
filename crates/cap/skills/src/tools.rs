//! Read-only tools exposing progressive skill loading (`skill_load`, `skill_read_resource`).

use std::fmt::Write as _;
use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec,
};
use serde_json::json;

use crate::store::SkillRegistry;

/// Canonical tool name for loading a skill's full instructions.
pub const SKILL_LOAD: &str = "skill_load";

/// Canonical tool name for reading a bundled file inside a skill directory.
pub const SKILL_READ_RESOURCE: &str = "skill_read_resource";

/// Tool that loads a skill's full `SKILL.md` instructions and lists its bundled resources.
#[derive(Debug, Clone)]
pub struct SkillLoadTool {
    registry: Arc<SkillRegistry>,
}

impl SkillLoadTool {
    /// Creates a [`SkillLoadTool`] backed by `registry`.
    #[must_use]
    pub fn new(registry: Arc<SkillRegistry>) -> Self {
        Self { registry }
    }
}

impl Tool for SkillLoadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SKILL_LOAD.into(),
            description: "Load the full instructions and bundled resource list for a skill listed \
                          in <available_skills>."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact skill name from <available_skills>."
                    }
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
            let Some(name) = call
                .arguments
                .get("name")
                .and_then(serde_json::Value::as_str)
            else {
                return Ok(ToolOutput::error("missing required string argument `name`"));
            };

            let loaded = match self.registry.load_skill(name) {
                Ok(skill) => skill,
                Err(err) => return Ok(ToolOutput::error(err.to_string())),
            };

            let mut out = String::new();
            let _ = writeln!(out, "# Skill: {}", loaded.meta.name);
            let _ = writeln!(out, "Description: {}", loaded.meta.description);
            if !loaded.meta.allowed_tools.is_empty() {
                let _ = writeln!(
                    out,
                    "Recommended tools: {}",
                    loaded.meta.allowed_tools.join(", ")
                );
            }
            if !loaded.meta.resources.is_empty() {
                let _ = writeln!(out, "Bundled resources (read via `{SKILL_READ_RESOURCE}`):");
                for resource in &loaded.meta.resources {
                    let _ = writeln!(out, "- {resource}");
                }
            }
            out.push('\n');
            out.push_str(&loaded.body);

            Ok(ToolOutput::ok(out))
        })
    }
}

/// Tool that reads a bundled reference, script, or asset file from a skill directory.
#[derive(Debug, Clone)]
pub struct SkillReadResourceTool {
    registry: Arc<SkillRegistry>,
}

impl SkillReadResourceTool {
    /// Creates a [`SkillReadResourceTool`] backed by `registry`.
    #[must_use]
    pub fn new(registry: Arc<SkillRegistry>) -> Self {
        Self { registry }
    }
}

impl Tool for SkillReadResourceTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SKILL_READ_RESOURCE.into(),
            description: "Read a bundled file (e.g. under references/, scripts/, assets/) from a \
                          skill previously inspected with skill_load."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact skill name from <available_skills>."
                    },
                    "path": {
                        "type": "string",
                        "description": "Relative path inside the skill directory (e.g. references/guide.md)."
                    }
                },
                "required": ["name", "path"],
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
            let Some(name) = call
                .arguments
                .get("name")
                .and_then(serde_json::Value::as_str)
            else {
                return Ok(ToolOutput::error("missing required string argument `name`"));
            };
            let Some(path) = call
                .arguments
                .get("path")
                .and_then(serde_json::Value::as_str)
            else {
                return Ok(ToolOutput::error("missing required string argument `path`"));
            };

            match self.registry.read_resource(name, path) {
                Ok(content) => Ok(ToolOutput::ok(content)),
                Err(err) => Ok(ToolOutput::error(err.to_string())),
            }
        })
    }
}
