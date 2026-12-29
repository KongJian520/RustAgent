//! Workspace-scoped `write` tool with atomic replacement.

use async_trait::async_trait;
use serde_json::Value;

use super::schema::{ObjectSchema, PropertySchema};
use super::shared::{
    Access, atomic_write, parse_arguments, reject_unknown_keys, required_string,
    resolve_workspace_path,
};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

/// Workspace-scoped file writing tool with atomic replacement.
///
/// The `write` tool takes `file_path` and `content`, creates missing parent
/// directories, writes through a temporary file in the destination directory,
/// and persists it over the target.
pub struct WriteFileTool;

impl WriteFileTool {
    fn write(context: &ToolContext, arguments: &Value) -> Result<String, String> {
        let map = parse_arguments(arguments)?;
        reject_unknown_keys(map, &["file_path", "content"])?;
        let raw = required_string(map, "file_path")?;
        if raw.trim().is_empty() {
            return Err("file_path must be a non-empty string".to_owned());
        }
        let body = required_string(map, "content")?;
        let path = resolve_workspace_path(&context.workspace_root, raw, Access::Create)?;
        let existed = path.exists();
        atomic_write(&path, body, raw)?;
        let verb = if existed { "Updated" } else { "Created" };
        Ok(format!(
            "<path>{}</path>\n<type>file</type>\n<content>\n{verb} file\n</content>",
            path.display()
        ))
    }
}

#[async_trait]
impl Tool for WriteFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write".to_owned(),
            description: "Create or fully replace a UTF-8 text file.".to_owned(),
            schema: ObjectSchema::new()
                .property(
                    "file_path",
                    PropertySchema::string(
                        "Path to write, resolved by the filesystem backend. Provide \
                         `file_path` before `content` in the arguments.",
                    ),
                )
                .property(
                    "content",
                    PropertySchema::string("Full UTF-8 text content to write."),
                )
                .required(&["file_path", "content"])
                .into_value(),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        match Self::write(context, &arguments) {
            Ok(message) => ToolOutput::success(message),
            Err(error) => ToolOutput::error(error),
        }
    }
}
