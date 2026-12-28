//! Workspace-scoped `read` tool with DSH-compatible windows.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::shared::{
    Access, optional_positive_usize, parse_arguments, read_utf8, reject_unknown_keys,
    required_string, resolve_workspace_path,
};
use crate::tool::{Tool, ToolOutput, ToolSpec};

/// Default and maximum number of lines returned by a single `read` call.
pub const READ_LIMIT: usize = 2000;
/// Maximum characters returned for one line before truncation.
pub const READ_MAX_LINE_LENGTH: usize = 2000;
/// Maximum bytes returned for the selected lines of one `read` call.
pub const READ_MAX_BYTES: usize = 50 * 1024;

/// Workspace-scoped file reading tool with DSH-compatible windows.
///
/// The `read` tool takes `file_path` and optional 1-based `offset` / positive
/// `limit` bounds. Output is a line-numbered `<content>` envelope with a
/// continuation or end-of-file footer, capped by [`READ_LIMIT`],
/// [`READ_MAX_LINE_LENGTH`], and [`READ_MAX_BYTES`].
pub struct ReadFileTool {
    root: std::path::PathBuf,
}

impl ReadFileTool {
    /// Creates a read tool rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn read(&self, arguments: &Value) -> Result<String, String> {
        let map = parse_arguments(arguments)?;
        reject_unknown_keys(map, &["file_path", "offset", "limit"])?;
        let raw = required_string(map, "file_path")?;
        if raw.trim().is_empty() {
            return Err("file_path must be a non-empty string".to_owned());
        }
        let offset = optional_positive_usize(map, "offset")?.unwrap_or(1);
        let limit = optional_positive_usize(map, "limit")?.unwrap_or(READ_LIMIT);
        if limit > READ_LIMIT {
            return Err(format!("limit must be less than or equal to {READ_LIMIT}"));
        }

        let path = resolve_workspace_path(&self.root, raw, Access::Existing)?;
        let content = read_utf8(&path, raw)?;
        let display = path.display();
        let lines: Vec<&str> = content.lines().collect();
        let total_lines = lines.len();
        if offset > total_lines && !(total_lines == 0 && offset == 1) {
            return Err(format!(
                "offset {offset} is out of range for \"{display}\" ({total_lines} lines)"
            ));
        }

        let start_index = offset.saturating_sub(1);
        let end_index = start_index.saturating_add(limit).min(total_lines);
        let mut output_lines = Vec::new();
        let mut output_bytes = 0_usize;
        let mut truncated_by_bytes = false;
        for (line_index, line_text) in lines.iter().enumerate().take(end_index).skip(start_index) {
            let text = truncate_line(line_text, READ_MAX_LINE_LENGTH);
            let separator_bytes = usize::from(!output_lines.is_empty());
            let line_bytes = text.len().saturating_add(separator_bytes);
            if output_bytes.saturating_add(line_bytes) > READ_MAX_BYTES {
                truncated_by_bytes = true;
                break;
            }
            output_bytes = output_bytes.saturating_add(line_bytes);
            output_lines.push(format!("{}: {text}", line_index + 1));
        }

        let end_line = if output_lines.is_empty() {
            offset.saturating_sub(1)
        } else {
            offset.saturating_add(output_lines.len().saturating_sub(1))
        };
        let next_offset = end_line.saturating_add(1);
        let footer = if truncated_by_bytes {
            format!(
                "(Output capped. Showing lines {offset}-{end_line}. Use offset={next_offset} to continue.)"
            )
        } else if end_line < total_lines {
            format!(
                "(Showing lines {offset}-{end_line} of {total_lines}. Use offset={next_offset} to continue.)"
            )
        } else {
            format!("(End of file - total {total_lines} lines)")
        };
        let body = if output_lines.is_empty() {
            footer
        } else {
            format!("{}\n\n{footer}", output_lines.join("\n"))
        };
        Ok(format!(
            "<path>{display}</path>\n<type>file</type>\n<content>\n{body}\n</content>"
        ))
    }
}

#[async_trait]
impl Tool for ReadFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read".to_owned(),
            description: "Read a UTF-8 text file and return line-numbered content.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to read, resolved by the filesystem backend."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based first line to return. Defaults to 1."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": format!("Maximum number of lines to return. Defaults to {READ_LIMIT}.")
                    }
                },
                "required": ["file_path"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, arguments: Value) -> ToolOutput {
        match self.read(&arguments) {
            Ok(content) => ToolOutput::success(content),
            Err(error) => ToolOutput::error(error),
        }
    }
}

fn truncate_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_owned();
    }
    let prefix: String = line.chars().take(max_chars).collect();
    format!("{prefix}... (line truncated to {max_chars} chars)")
}
