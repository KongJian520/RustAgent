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

/// File editing tool that replaces literal text within the workspace.
///
/// The `edit` tool takes `path`, `old_text`, `new_text`, and an optional
/// `replace_all` flag (default `false`). It fails when `old_text` is empty,
/// missing, or ambiguous unless `replace_all` is enabled.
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
        reject_unknown_keys(map, &["path", "old_text", "new_text", "replace_all"])?;
        let raw = required_string(map, "path")?;
        let old_text = required_string(map, "old_text")?;
        let new_text = required_string(map, "new_text")?;
        let replace_all = optional_bool(map, "replace_all")?;
        if old_text.is_empty() {
            return Err("`old_text` must not be empty".to_owned());
        }

        let path = resolve_workspace_path(&self.root, raw, Access::Existing)?;
        let content = read_utf8(&path, raw)?;
        let matches = content.matches(old_text).count();
        if matches == 0 {
            return Err(format!("`old_text` was not found in `{raw}`"));
        }
        if matches > 1 && !replace_all {
            return Err(format!(
                "`old_text` matched {matches} times in `{raw}`; provide more context or set \
                 `replace_all` to true"
            ));
        }

        let (updated, replaced) = if replace_all {
            (content.replace(old_text, new_text), matches)
        } else {
            (content.replacen(old_text, new_text, 1), 1)
        };
        atomic_write(&path, &updated, raw)?;
        let noun = if replaced == 1 {
            "occurrence"
        } else {
            "occurrences"
        };
        Ok(format!("replaced {replaced} {noun} in `{raw}`"))
    }
}

#[async_trait]
impl Tool for EditFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: EDIT_TOOL_NAME.to_owned(),
            description: "Replace literal text in a workspace file. By default `old_text` must \
                          match exactly once; set `replace_all` to replace every match. Paths \
                          are resolved relative to the workspace root."
                .to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative path (or absolute path inside the workspace)."
                    },
                    "old_text": {
                        "type": "string",
                        "description": "Exact literal text to find; must not be empty."
                    },
                    "new_text": {
                        "type": "string",
                        "description": "Replacement text for each match."
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace every match instead of requiring a unique match.",
                        "default": false
                    }
                },
                "required": ["path", "old_text", "new_text"],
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

/// Workspace-scoped file reading tool with optional 1-based line ranges.
///
/// The `read` tool takes `path` and optional inclusive `start_line` and
/// `end_line` bounds. Output lines are numbered as `"1: ..."`.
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
        reject_unknown_keys(map, &["path", "start_line", "end_line"])?;
        let raw = required_string(map, "path")?;
        let start_line = optional_u64(map, "start_line")?;
        let end_line = optional_u64(map, "end_line")?;
        let start = match start_line {
            Some(0) => return Err("`start_line` must be at least 1".to_owned()),
            Some(value) => usize::try_from(value)
                .map_err(|_| format!("`start_line` ({value}) is out of range"))?,
            None => 1,
        };
        let requested_end = match end_line {
            Some(0) => return Err("`end_line` must be at least 1".to_owned()),
            Some(value) => Some(
                usize::try_from(value)
                    .map_err(|_| format!("`end_line` ({value}) is out of range"))?,
            ),
            None => None,
        };
        if let Some(end) = requested_end
            && end < start
        {
            return Err(format!(
                "`end_line` ({end}) must be greater than or equal to `start_line` ({start})"
            ));
        }

        let path = resolve_workspace_path(&self.root, raw, Access::Existing)?;
        let content = read_utf8(&path, raw)?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        if total == 0 {
            if start > 1 {
                return Err(format!(
                    "`start_line` ({start}) is beyond the end of `{raw}` (empty file)"
                ));
            }
            return Ok(String::new());
        }
        if start > total {
            return Err(format!(
                "`start_line` ({start}) is beyond the end of `{raw}` ({total} lines)"
            ));
        }
        let end = requested_end.map_or(total, |end| end.min(total));
        let mut output = String::new();
        for (offset, line) in lines[start - 1..end].iter().enumerate() {
            if offset > 0 {
                output.push('\n');
            }
            output.push_str(&(start + offset).to_string());
            output.push_str(": ");
            output.push_str(line);
        }
        Ok(output)
    }
}

#[async_trait]
impl Tool for ReadFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: READ_TOOL_NAME.to_owned(),
            description: "Read a UTF-8 file from the workspace, optionally limited to an \
                          inclusive 1-based line range. Output lines are prefixed with their \
                          line number. Paths are resolved relative to the workspace root."
                .to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative path (or absolute path inside the workspace)."
                    },
                    "start_line": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "First line to return (1-based, inclusive). Defaults to 1."
                    },
                    "end_line": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Last line to return (1-based, inclusive). Defaults to the end of the file."
                    }
                },
                "required": ["path"],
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
/// The `write` tool takes `path` and `content`, creates missing parent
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
        reject_unknown_keys(map, &["path", "content"])?;
        let raw = required_string(map, "path")?;
        let content = required_string(map, "content")?;
        let path = resolve_workspace_path(&self.root, raw, Access::Create)?;
        atomic_write(&path, content, raw)?;
        Ok(format!("wrote {} bytes to `{raw}`", content.len()))
    }
}

#[async_trait]
impl Tool for WriteFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WRITE_TOOL_NAME.to_owned(),
            description: "Write UTF-8 content to a workspace file, creating parent directories \
                          as needed and replacing the file atomically. Paths are resolved \
                          relative to the workspace root."
                .to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative path (or absolute path inside the workspace)."
                    },
                    "content": {
                        "type": "string",
                        "description": "Full UTF-8 file content to write."
                    }
                },
                "required": ["path", "content"],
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

fn optional_u64(map: &Map<String, Value>, name: &str) -> Result<Option<u64>, String> {
    match map.get(name) {
        None => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("argument `{name}` must be a non-negative integer")),
        Some(_) => Err(format!("argument `{name}` must be a non-negative integer")),
    }
}

fn optional_bool(map: &Map<String, Value>, name: &str) -> Result<bool, String> {
    match map.get(name) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("argument `{name}` must be a boolean")),
    }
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
        return Err("`path` must not be empty".to_owned());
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
