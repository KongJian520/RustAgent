//! Shared argument parsing, workspace path checks, and atomic file helpers.

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Existing,
    Create,
}

pub(super) fn parse_arguments(arguments: &Value) -> Result<&Map<String, Value>, String> {
    arguments
        .as_object()
        .ok_or_else(|| "arguments must be a JSON object".to_owned())
}

pub(super) fn reject_unknown_keys(
    map: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), String> {
    if let Some(key) = map.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unknown argument `{key}`"));
    }
    Ok(())
}

pub(super) fn required_string<'a>(
    map: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a str, String> {
    match map.get(name) {
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(format!("argument `{name}` must be a string")),
        None => Err(format!("missing required argument `{name}`")),
    }
}

pub(super) fn optional_string<'a>(
    map: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, String> {
    match map.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("argument `{name}` must be a string")),
    }
}

pub(super) fn optional_positive_usize(
    map: &Map<String, Value>,
    name: &str,
) -> Result<Option<usize>, String> {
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

pub(super) fn optional_bool(map: &Map<String, Value>, name: &str) -> Result<bool, String> {
    match map.get(name) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("argument `{name}` must be a boolean")),
    }
}

use crate::tools::ToolContext;

pub(super) fn resolve_workspace_path(
    context: &ToolContext,
    raw: &str,
    access: Access,
) -> Result<PathBuf, String> {
    if context.allowed_roots.is_empty() {
        return Err(
            "file access is disabled: no allowed workspace directories are configured".to_owned(),
        );
    }

    let mut canonical_allowed = Vec::with_capacity(context.allowed_roots.len());
    for root in &context.allowed_roots {
        if let Ok(canonical) = fs::canonicalize(root)
            && !canonical_allowed.contains(&canonical)
        {
            canonical_allowed.push(canonical);
        }
    }
    if canonical_allowed.is_empty() {
        return Err("no configured workspace directories are accessible".to_owned());
    }

    let candidate = candidate_path(&context.workspace_root, raw)?;
    // Check containment against the longest existing ancestor first so
    // nonexistent paths outside the allowlist fail with the same escape error
    // instead of leaking host filesystem existence.
    let preliminary = resolve_creatable(&candidate, raw)?;
    if !canonical_allowed
        .iter()
        .any(|root| preliminary.starts_with(root))
    {
        return Err(format!(
            "path `{raw}` escapes the allowed workspace directories"
        ));
    }

    let resolved = match access {
        Access::Existing => {
            let final_path = fs::canonicalize(&candidate)
                .map_err(|error| format!("failed to resolve path `{raw}`: {error}"))?;
            if !canonical_allowed
                .iter()
                .any(|root| final_path.starts_with(root))
            {
                return Err(format!(
                    "path `{raw}` escapes the allowed workspace directories"
                ));
            }
            final_path
        }
        Access::Create => preliminary,
    };
    Ok(resolved)
}

fn candidate_path(workspace_root: &Path, raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("file_path must be a non-empty string".to_owned());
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
        if workspace_root.as_os_str().is_empty() {
            return Err(format!(
                "relative path `{raw}` requires a session workspace root"
            ));
        }
        let canonical_root = fs::canonicalize(workspace_root).map_err(|error| {
            format!(
                "workspace root `{}` is not accessible: {error}",
                workspace_root.display()
            )
        })?;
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

/// Upper bound on file size read into memory by text-based workspace tools
/// (`read` / `edit`) to prevent accidental OOM on huge binary or log files.
pub const MAX_TEXT_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn read_utf8(path: &Path, raw: &str) -> Result<String, String> {
    let path_metadata =
        fs::metadata(path).map_err(|error| format!("failed to inspect `{raw}`: {error}"))?;
    if path_metadata.is_dir() {
        return Err(format!("path `{raw}` is a directory"));
    }
    let file = File::open(path).map_err(|error| format!("failed to open `{raw}`: {error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("failed to inspect `{raw}`: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("path `{raw}` is a directory"));
    }
    if metadata.len() > MAX_TEXT_FILE_BYTES {
        return Err(format!(
            "file `{raw}` is too large ({} bytes; maximum supported size is {MAX_TEXT_FILE_BYTES} bytes)",
            metadata.len()
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("failed to read `{raw}`: {error}"))?;
    if bytes.len() as u64 > MAX_TEXT_FILE_BYTES {
        return Err(format!(
            "file `{raw}` exceeds maximum supported size of {MAX_TEXT_FILE_BYTES} bytes"
        ));
    }
    String::from_utf8(bytes)
        .map_err(|error| format!("file `{raw}` is not valid UTF-8: {}", error.utf8_error()))
}

pub(super) fn atomic_write(path: &Path, content: &str, raw: &str) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::{MAX_TEXT_FILE_BYTES, read_utf8};

    #[test]
    fn read_utf8_rejects_files_exceeding_max_text_file_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("oversized.txt");
        let file = File::create(&path).expect("create file");
        file.set_len(MAX_TEXT_FILE_BYTES + 1)
            .expect("set oversized length");

        let error = read_utf8(&path, "oversized.txt").expect_err("oversized file must be rejected");
        assert!(error.contains("too large"), "unexpected error: {error}");
    }
}
