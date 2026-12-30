//! Workspace-scoped file pattern matching (`glob`) tool.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;

use crate::tools::schema::{ObjectSchema, PropertySchema};
use crate::tools::shared::{
    Access, optional_positive_usize, optional_string, parse_arguments, reject_unknown_keys,
    required_string, resolve_workspace_path,
};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

const DEFAULT_GLOB_LIMIT: usize = 200;
const MAX_GLOB_LIMIT: usize = 1_000;
const MAX_VISITED_ENTRIES: usize = 50_000;

pub(super) const IGNORED_DIR_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".next",
    "dist",
    "__pycache__",
];

/// Built-in tool that finds files matching a glob pattern inside allowed workspace directories.
pub struct GlobTool;

#[async_trait]
impl Tool for GlobTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "glob".to_owned(),
            description: "Find files matching a glob pattern (for example `**/*.rs` or `src/*.ts`) inside the allowed workspace directories. Skips `.git`, `node_modules`, and `target` by default.".to_owned(),
            schema: ObjectSchema::new()
                .property(
                    "pattern",
                    PropertySchema::string("Glob pattern matched against relative file paths (supports `*`, `**`, `?`, `{a,b}`)."),
                )
                .property(
                    "path",
                    PropertySchema::string("Optional base directory relative to the workspace root (defaults to `.`)."),
                )
                .property(
                    "limit",
                    PropertySchema::integer("Maximum number of file paths to return (default 200, max 1000).")
                        .minimum(1),
                )
                .required(&["pattern"])
                .into_value(),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let map = match parse_arguments(&arguments) {
            Ok(map) => map,
            Err(error) => return ToolOutput::error(error),
        };
        if let Err(error) = reject_unknown_keys(map, &["pattern", "path", "limit"]) {
            return ToolOutput::error(error);
        }
        let pattern = match required_string(map, "pattern") {
            Ok(value) if !value.trim().is_empty() => value.trim().to_owned(),
            Ok(_) => return ToolOutput::error("`pattern` must not be empty"),
            Err(error) => return ToolOutput::error(error),
        };
        let raw_path = match optional_string(map, "path") {
            Ok(Some(value)) if !value.trim().is_empty() => value.to_owned(),
            Ok(_) => ".".to_owned(),
            Err(error) => return ToolOutput::error(error),
        };
        let limit = match optional_positive_usize(map, "limit") {
            Ok(Some(value)) => value.min(MAX_GLOB_LIMIT),
            Ok(None) => DEFAULT_GLOB_LIMIT,
            Err(error) => return ToolOutput::error(error),
        };

        let regex = match compile_glob(&pattern) {
            Ok(regex) => regex,
            Err(error) => return ToolOutput::error(format!("invalid glob pattern: {error}")),
        };

        let ctx = context.clone();
        match tokio::task::spawn_blocking(move || run_glob(&ctx, &raw_path, &regex, limit)).await {
            Ok(Ok(output)) => ToolOutput::success(output),
            Ok(Err(error)) => ToolOutput::error(error),
            Err(error) => ToolOutput::error(format!("glob task failed: {error}")),
        }
    }
}

fn run_glob(
    context: &ToolContext,
    raw_path: &str,
    regex: &Regex,
    limit: usize,
) -> Result<String, String> {
    let base_dir = resolve_workspace_path(context, raw_path, Access::Existing)?;
    if !base_dir.is_dir() {
        return Err(format!("path `{raw_path}` is not a directory"));
    }
    let canonical_allowed = canonical_allowed_roots(context);

    let mut matches = Vec::new();
    let mut stack = vec![base_dir.clone()];
    let mut visited = 0usize;
    let mut truncated = false;

    while let Some(dir) = stack.pop() {
        if context.cancel.is_cancelled() {
            return Err("glob cancelled".to_owned());
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        children.sort();

        for path in children {
            visited += 1;
            if visited > MAX_VISITED_ENTRIES {
                truncated = true;
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let Ok(target) = fs::canonicalize(&path) else {
                    continue;
                };
                if !canonical_allowed
                    .iter()
                    .any(|root| target.starts_with(root))
                {
                    continue;
                }
            }
            if meta.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !IGNORED_DIR_NAMES.contains(&name) {
                    stack.push(path);
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let rel = path.strip_prefix(&base_dir).unwrap_or(&path);
            let normalized = normalize_slashes(rel);
            if regex.is_match(&normalized) {
                matches.push(normalized);
                if matches.len() >= limit {
                    truncated = true;
                    break;
                }
            }
        }
        if truncated {
            break;
        }
    }

    matches.sort();
    if matches.is_empty() {
        return Ok("No matching files found.".to_owned());
    }
    let mut out = matches.join("\n");
    if truncated {
        let _ = write!(
            out,
            "\n\n[truncated at {} results; narrow `pattern` or `path` to see more]",
            matches.len()
        );
    }
    Ok(out)
}

pub(super) fn canonical_allowed_roots(context: &ToolContext) -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(context.allowed_roots.len());
    for root in &context.allowed_roots {
        if let Ok(canonical) = fs::canonicalize(root)
            && !roots.contains(&canonical)
        {
            roots.push(canonical);
        }
    }
    roots
}

pub(super) fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Compiles a standard glob expression (`*`, `**`, `?`, `{a,b}`) into an anchored regex.
pub(super) fn compile_glob(pattern: &str) -> Result<Regex, regex::Error> {
    let normalized = pattern.replace('\\', "/");
    let chars: Vec<char> = normalized.chars().collect();
    let mut out = String::with_capacity(chars.len() * 2 + 4);
    out.push('^');
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    i += 2;
                    if i < chars.len() && chars[i] == '/' {
                        i += 1;
                        out.push_str("(?:.*/)?");
                    } else {
                        out.push_str(".*");
                    }
                } else {
                    i += 1;
                    out.push_str("[^/]*");
                }
            }
            '?' => {
                i += 1;
                out.push_str("[^/]");
            }
            '{' => {
                if let Some(end) = chars[i + 1..].iter().position(|&c| c == '}') {
                    let group: String = chars[i + 1..i + 1 + end].iter().collect();
                    let alts: Vec<String> = group.split(',').map(regex::escape).collect();
                    out.push_str("(?:");
                    out.push_str(&alts.join("|"));
                    out.push(')');
                    i += end + 2;
                } else {
                    out.push_str("\\{");
                    i += 1;
                }
            }
            other => {
                out.push_str(&regex::escape(&other.to_string()));
                i += 1;
            }
        }
    }
    out.push('$');
    Regex::new(&out)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::{GlobTool, compile_glob};
    use crate::tools::{Tool, ToolContext, ToolStatus};

    #[test]
    fn compile_glob_supports_double_star_and_braces() {
        let re = compile_glob("src/**/*.{ts,tsx}").expect("glob");
        assert!(re.is_match("src/index.ts"));
        assert!(re.is_match("src/a/b/App.tsx"));
        assert!(!re.is_match("src/a/b/App.js"));
    }

    #[tokio::test]
    async fn glob_tool_finds_files_and_skips_ignored_dirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("src")).expect("src");
        fs::create_dir_all(dir.path().join("node_modules/pkg")).expect("nm");
        fs::write(dir.path().join("src/main.rs"), "fn main() {}").expect("main");
        fs::write(dir.path().join("node_modules/pkg/ignored.rs"), "").expect("ignored");

        let ctx = ToolContext::new(dir.path());
        let output = GlobTool.call(&ctx, json!({"pattern": "**/*.rs"})).await;
        assert_eq!(output.status, ToolStatus::Success);
        assert!(output.content.contains("src/main.rs"));
        assert!(!output.content.contains("ignored.rs"));
    }
}
