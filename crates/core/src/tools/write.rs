//! Workspace-scoped `write` tool with atomic replacement.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::shared::{
    Access, atomic_write, parse_arguments, reject_unknown_keys, required_string,
    resolve_workspace_path,
};
use crate::tool::{Tool, ToolOutput, ToolSpec};

/// Workspace-scoped file writing tool with atomic replacement.
///
/// The `write` tool takes `file_path` and `content`, creates missing parent
/// directories, writes through a temporary file in the destination directory,
/// and persists it over the target.
pub struct WriteFileTool {
    root: std::path::PathBuf,
}

impl WriteFileTool {
    /// Creates a write tool rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn write(&self, arguments: &Value) -> Result<String, String> {
        let map = parse_arguments(arguments)?;
        reject_unknown_keys(map, &["file_path", "content"])?;
        let raw = required_string(map, "file_path")?;
        if raw.trim().is_empty() {
            return Err("file_path must be a non-empty string".to_owned());
        }
        let content = required_string(map, "content")?;
        let path = resolve_workspace_path(&self.root, raw, Access::Create)?;
        let existed = path.exists();
        atomic_write(&path, content, raw)?;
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
            schema: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to write, resolved by the filesystem backend. Provide `file_path` before `content` in the arguments."
                    },
                    "content": {
                        "type": "string",
                        "description": "Full UTF-8 text content to write."
                    }
                },
                "required": ["file_path", "content"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, arguments: Value) -> ToolOutput {
        match self.write(&arguments) {
            Ok(message) => ToolOutput::success(message),
            Err(error) => ToolOutput::error(error),
        }
    }
}
