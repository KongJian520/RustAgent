//! Shared argument parsing, workspace path checks, and atomic file helpers.

use std::fs;
use std::io::Write as _;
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

pub(super) fn resolve_workspace_path(
    root: &Path,
    raw: &str,
    access: Access,
) -> Result<PathBuf, String> {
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

pub(super) fn read_utf8(path: &Path, raw: &str) -> Result<String, String> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("failed to inspect `{raw}`: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("path `{raw}` is a directory"));
    }
    let bytes = fs::read(path).map_err(|error| format!("failed to read `{raw}`: {error}"))?;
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
