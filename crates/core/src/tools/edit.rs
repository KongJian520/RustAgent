//! Workspace-scoped `edit` tool for literal replacements.

use async_trait::async_trait;
use serde_json::Value;

use super::schema::{ObjectSchema, PropertySchema};
use super::shared::{
    Access, atomic_write, optional_bool, parse_arguments, read_utf8, reject_unknown_keys,
    required_string, resolve_workspace_path,
};
use crate::tools::{Tool, ToolOutput, ToolSpec};

/// Edit an existing UTF-8 text file by replacing literal text.
///
/// The `edit` tool takes `file_path`, `old_string`, `new_string`, and an
/// optional `replace_all` flag (default `false`). It fails when `old_string`
/// is empty, equals `new_string`, is missing, or is ambiguous unless
/// `replace_all` is enabled.
pub struct EditFileTool {
    root: std::path::PathBuf,
}

impl EditFileTool {
    /// Creates an edit tool rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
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
            name: "edit".to_owned(),
            description: "Edit an existing UTF-8 text file by replacing literal text.".to_owned(),
            schema: ObjectSchema::new()
                .property(
                    "file_path",
                    PropertySchema::string(
                        "Path to edit, resolved by the filesystem backend. Provide `file_path` \
                         before `old_string` and `new_string` in the arguments.",
                    ),
                )
                .property(
                    "old_string",
                    PropertySchema::string("Literal text to replace."),
                )
                .property(
                    "new_string",
                    PropertySchema::string(
                        "Literal replacement text. Use an empty string to delete the match.",
                    ),
                )
                .property(
                    "replace_all",
                    PropertySchema::boolean(
                        "Replace all matches. Defaults to false; when false, old_string must \
                         appear exactly once.",
                    ),
                )
                .required(&["file_path", "old_string", "new_string"])
                .into_value(),
        }
    }

    async fn call(&self, arguments: Value) -> ToolOutput {
        match self.edit(&arguments) {
            Ok(message) => ToolOutput::success(message),
            Err(error) => ToolOutput::error(error),
        }
    }
}
