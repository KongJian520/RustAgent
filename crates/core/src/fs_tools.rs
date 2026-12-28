//! Workspace-scoped file tools (`read`, `write`, `edit`).
//!
//! All three tools share one path-boundary check: relative paths resolve
//! against the workspace root, while absolute paths are accepted only when
//! they stay inside the canonical root. `..` components, escaping symlinks,
//! and dangling symlinks are rejected with readable errors instead of
//! silently touching files outside the workspace.

use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tempfile::NamedTempFile;

use crate::tool::{Tool, ToolOutput, ToolSpec};

const READ_TOOL_NAME: &str = "read";
const WRITE_TOOL_NAME: &str = "write";
const EDIT_TOOL_NAME: &str = "edit";

/// Default and maximum number of lines returned by a single `read` call.
pub const READ_LIMIT: usize = 2000;
/// Maximum characters returned for one line before truncation.
pub const READ_MAX_LINE_LENGTH: usize = 2000;
/// Maximum bytes returned for the selected lines of one `read` call.
pub const READ_MAX_BYTES: usize = 50 * 1024;

/// Edit an existing UTF-8 text file by replacing literal text.
///
/// The `edit` tool takes `file_path`, `old_string`, `new_string`, and an
/// optional `replace_all` flag (default `false`). It fails when `old_string`
/// is empty, equals `new_string`, is missing, or is ambiguous unless
/// `replace_all` is enabled.
pub struct EditFileTool {
    root: PathBuf,
}

impl EditFileTool {
    /// Creates an edit tool rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn edit(&self, arguments: &Value) -> Result<String, String> {
        let map = parse_arguments(arguments)?;
        reject_unknown_keys(
            map,
            &["file_path", "old_string", "new_string", "replace_all"],
        )?;
        let raw = required_string(map, "file_path")?;
        if raw.trim().is_empty() {
            return Err("file_path must be a non-empty string".to_owned());
        }
        let old_string = required_string(map, "old_string")?;
        let new_string = required_string(map, "new_string")?;
        let replace_all = optional_bool(map, "replace_all")?;
        if old_string.is_empty() {
            return Err("old_string must be a non-empty string".to_owned());
        }
        if old_string == new_string {
            return Err("old_string and new_string must differ".to_owned());
        }

        let path = resolve_workspace_path(&self.root, raw, Access::Existing)?;
        let content = read_utf8(&path, raw)?;
        let matches = content.matches(old_string).count();
        if matches == 0 {
            return Err(format!("old_string was not found in `{raw}`"));
        }
        if matches > 1 && !replace_all {
            return Err(format!(
                "old_string matched {matches} times in `{raw}`; provide more context or set \
                 `replace_all` to true"
            ));
        }

        let updated = if replace_all {
            content.replace(old_string, new_string)
        } else {
            content.replacen(old_string, new_string, 1)
        };
        atomic_write(&path, &updated, raw)?;
        let display = path.display();
        if replace_all {
            Ok(format!(
                "The file {display} has been updated. All occurrences were successfully replaced."
            ))
        } else {
            Ok(format!("The file {display} has been updated successfully."))
        }
    }
}

#[async_trait]
impl Tool for EditFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: EDIT_TOOL_NAME.to_owned(),
            description: "Edit an existing UTF-8 text file by replacing literal text.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to edit, resolved by the filesystem backend. Provide `file_path` before `old_string` and `new_string` in the arguments."
                    },
                    "old_string": {
                        "type": "string",
                        "description": "Literal text to replace."
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Literal replacement text. Use an empty string to delete the match."
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace all matches. Defaults to false; when false, old_string must appear exactly once."
                    }
                },
                "required": ["file_path", "old_string", "new_string"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, arguments: Value) -> ToolOutput {
        match self.edit(&arguments) {
            Ok(message) => ToolOutput::success(message),
            Err(error) => ToolOutput::error(error),
        }
    }
}

/// Workspace-scoped file reading tool with DSH-compatible windows.
///
/// The `read` tool takes `file_path` and optional 1-based `offset` / positive
/// `limit` bounds. Output is a line-numbered `<content>` envelope with a
/// continuation or end-of-file footer, capped by [`READ_LIMIT`],
/// [`READ_MAX_LINE_LENGTH`], and [`READ_MAX_BYTES`].
pub struct ReadFileTool {
    root: PathBuf,
}

impl ReadFileTool {
    /// Creates a read tool rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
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
            name: READ_TOOL_NAME.to_owned(),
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

/// Workspace-scoped file writing tool with atomic replacement.
///
/// The `write` tool takes `file_path` and `content`, creates missing parent
/// directories, writes through a temporary file in the destination directory,
/// and persists it over the target.
pub struct WriteFileTool {
    root: PathBuf,
}

impl WriteFileTool {
    /// Creates a write tool rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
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
            name: WRITE_TOOL_NAME.to_owned(),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Existing,
    Create,
}

fn parse_arguments(arguments: &Value) -> Result<&Map<String, Value>, String> {
    arguments
        .as_object()
        .ok_or_else(|| "arguments must be a JSON object".to_owned())
}

fn reject_unknown_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = map.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unknown argument `{key}`"));
    }
    Ok(())
}

fn required_string<'a>(map: &'a Map<String, Value>, name: &str) -> Result<&'a str, String> {
    match map.get(name) {
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(format!("argument `{name}` must be a string")),
        None => Err(format!("missing required argument `{name}`")),
    }
}

fn optional_positive_usize(map: &Map<String, Value>, name: &str) -> Result<Option<usize>, String> {
    match map.get(name) {
        None => Ok(None),
        Some(Value::Number(number)) => {
            let Some(value) = number.as_u64().filter(|&value| value > 0) else {
                return Err(format!("{name} must be a positive integer"));
            };
            usize::try_from(value)
                .map(Some)
                .map_err(|_| format!("{name} must be a positive integer"))
        }
        Some(_) => Err(format!("{name} must be a positive integer")),
    }
}

fn optional_bool(map: &Map<String, Value>, name: &str) -> Result<bool, String> {
    match map.get(name) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("argument `{name}` must be a boolean")),
    }
}

fn truncate_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_owned();
    }
    let prefix: String = line.chars().take(max_chars).collect();
    format!("{prefix}... (line truncated to {max_chars} chars)")
}

fn resolve_workspace_path(root: &Path, raw: &str, access: Access) -> Result<PathBuf, String> {
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        format!(
            "workspace root `{}` is not accessible: {error}",
            root.display()
        )
    })?;
    let candidate = candidate_path(&canonical_root, raw)?;
    let resolved = match access {
        Access::Existing => fs::canonicalize(&candidate)
            .map_err(|error| format!("failed to resolve path `{raw}`: {error}"))?,
        Access::Create => resolve_creatable(&candidate, raw)?,
    };
    if !resolved.starts_with(&canonical_root) {
        return Err(format!(
            "path `{raw}` escapes the workspace root `{}`",
            canonical_root.display()
        ));
    }
    Ok(resolved)
}

fn candidate_path(canonical_root: &Path, raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("`file_path` must not be empty".to_owned());
    }
    let raw_path = Path::new(raw);
    if raw_path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!("path `{raw}` must not contain `..` components"));
    }
    if raw_path.is_absolute() {
        Ok(raw_path.to_path_buf())
    } else {
        Ok(canonical_root.join(raw_path))
    }
}

/// Resolves a path that may not exist yet by canonicalizing its longest
/// existing ancestor and re-attaching the missing trailing components.
fn resolve_creatable(candidate: &Path, raw: &str) -> Result<PathBuf, String> {
    let mut ancestor = candidate.to_path_buf();
    let mut trailing = Vec::new();
    loop {
        match fs::canonicalize(&ancestor) {
            Ok(mut resolved) => {
                for component in trailing.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match fs::symlink_metadata(&ancestor) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(format!(
                            "path `{raw}` contains a dangling symlink `{}`",
                            ancestor.display()
                        ));
                    }
                    Ok(_) => {
                        return Err(format!("failed to resolve path `{raw}`: {error}"));
                    }
                    Err(_) => {}
                }
                let Some(name) = ancestor.file_name() else {
                    return Err(format!("failed to resolve path `{raw}`: {error}"));
                };
                trailing.push(name.to_os_string());
                if !ancestor.pop() {
                    return Err(format!("failed to resolve path `{raw}`: {error}"));
                }
            }
            Err(error) => {
                return Err(format!("failed to resolve path `{raw}`: {error}"));
            }
        }
    }
}

fn read_utf8(path: &Path, raw: &str) -> Result<String, String> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("failed to inspect `{raw}`: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("path `{raw}` is a directory"));
    }
    let bytes = fs::read(path).map_err(|error| format!("failed to read `{raw}`: {error}"))?;
    String::from_utf8(bytes)
        .map_err(|error| format!("file `{raw}` is not valid UTF-8: {}", error.utf8_error()))
}

fn atomic_write(path: &Path, content: &str, raw: &str) -> Result<(), String> {
    if path.is_dir() {
        return Err(format!("path `{raw}` is a directory"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("path `{raw}` has no parent directory"))?;
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "failed to create parent directory `{}`: {error}",
            parent.display()
        )
    })?;
    let permissions = fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions());
    let mut temporary = NamedTempFile::new_in(parent).map_err(|error| {
        format!(
            "failed to create temporary file in `{}`: {error}",
            parent.display()
        )
    })?;
    if let Some(permissions) = permissions {
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|error| format!("failed to preserve permissions for `{raw}`: {error}"))?;
    }
    temporary
        .write_all(content.as_bytes())
        .map_err(|error| format!("failed to write `{raw}`: {error}"))?;
    temporary
        .flush()
        .map_err(|error| format!("failed to flush `{raw}`: {error}"))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("failed to sync `{raw}`: {error}"))?;
    temporary
        .persist(path)
        .map_err(|error| format!("failed to persist `{raw}`: {}", error.error))?;
    Ok(())
}
