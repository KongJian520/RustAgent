//! Workspace-scoped file content search (`grep`) tool.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use crate::tools::glob::{
    IGNORED_DIR_NAMES, canonical_allowed_roots, compile_glob, normalize_slashes,
};
use crate::tools::schema::{ObjectSchema, PropertySchema};
use crate::tools::shared::{
    Access, optional_bool, optional_positive_usize, optional_string, parse_arguments,
    reject_unknown_keys, required_string, resolve_workspace_path,
};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

const DEFAULT_GREP_LIMIT: usize = 100;
const MAX_GREP_LIMIT: usize = 500;
const MAX_GREP_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GREP_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_LINE_PREVIEW_CHARS: usize = 500;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// Built-in tool that searches text files inside allowed workspace directories.
pub struct GrepTool;

#[async_trait]
impl Tool for GrepTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".to_owned(),
            description: "Search file contents using a regular expression or literal string inside allowed workspace directories. Skips binary files, `.git`, `node_modules`, and `target`.".to_owned(),
            schema: ObjectSchema::new()
                .property(
                    "pattern",
                    PropertySchema::string("Regular expression (or literal string when `literal` is true) to search for."),
                )
                .property(
                    "path",
                    PropertySchema::string("Optional file or directory path relative to the workspace root (defaults to `.`)."),
                )
                .property(
                    "glob",
                    PropertySchema::string("Optional glob filter for file paths (for example `**/*.rs`)."),
                )
                .property(
                    "case_insensitive",
                    PropertySchema::boolean("Perform case-insensitive matching when true."),
                )
                .property(
                    "literal",
                    PropertySchema::boolean("Treat `pattern` as a literal string instead of a regular expression."),
                )
                .property(
                    "limit",
                    PropertySchema::integer("Maximum number of matching lines to return (default 100, max 500).")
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
        if let Err(error) = reject_unknown_keys(
            map,
            &[
                "pattern",
                "path",
                "glob",
                "case_insensitive",
                "literal",
                "limit",
            ],
        ) {
            return ToolOutput::error(error);
        }
        let pattern = match required_string(map, "pattern") {
            Ok(value) if !value.is_empty() => value.to_owned(),
            Ok(_) => return ToolOutput::error("`pattern` must not be empty"),
            Err(error) => return ToolOutput::error(error),
        };
        let raw_path = match optional_string(map, "path") {
            Ok(Some(value)) if !value.trim().is_empty() => value.to_owned(),
            Ok(_) => ".".to_owned(),
            Err(error) => return ToolOutput::error(error),
        };
        let glob_filter = match optional_string(map, "glob") {
            Ok(Some(value)) if !value.trim().is_empty() => match compile_glob(value.trim()) {
                Ok(re) => Some(re),
                Err(error) => return ToolOutput::error(format!("invalid `glob` filter: {error}")),
            },
            Ok(_) => None,
            Err(error) => return ToolOutput::error(error),
        };
        let case_insensitive = match optional_bool(map, "case_insensitive") {
            Ok(value) => value,
            Err(error) => return ToolOutput::error(error),
        };
        let literal = match optional_bool(map, "literal") {
            Ok(value) => value,
            Err(error) => return ToolOutput::error(error),
        };
        let limit = match optional_positive_usize(map, "limit") {
            Ok(Some(value)) => value.min(MAX_GREP_LIMIT),
            Ok(None) => DEFAULT_GREP_LIMIT,
            Err(error) => return ToolOutput::error(error),
        };

        let effective_pattern = if literal {
            regex::escape(&pattern)
        } else {
            pattern
        };
        let regex = match RegexBuilder::new(&effective_pattern)
            .case_insensitive(case_insensitive)
            .build()
        {
            Ok(re) => re,
            Err(error) => return ToolOutput::error(format!("invalid regex pattern: {error}")),
        };

        let ctx = context.clone();
        match tokio::task::spawn_blocking(move || {
            run_grep(&ctx, &raw_path, &regex, glob_filter.as_ref(), limit)
        })
        .await
        {
            Ok(Ok(output)) => ToolOutput::success(output),
            Ok(Err(error)) => ToolOutput::error(error),
            Err(error) => ToolOutput::error(format!("grep task failed: {error}")),
        }
    }
}

fn run_grep(
    context: &ToolContext,
    raw_path: &str,
    regex: &Regex,
    glob_filter: Option<&Regex>,
    limit: usize,
) -> Result<String, String> {
    let target = resolve_workspace_path(context, raw_path, Access::Existing)?;
    let canonical_allowed = canonical_allowed_roots(context);

    let mut out = String::new();
    let mut match_count = 0usize;
    let mut truncated = false;

    if target.is_file() {
        let label = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(raw_path);
        search_file(
            &target,
            label,
            regex,
            limit,
            &mut match_count,
            &mut out,
            &mut truncated,
        );
    } else if target.is_dir() {
        let mut stack = vec![target.clone()];
        while let Some(dir) = stack.pop() {
            if context.cancel.is_cancelled() {
                return Err("grep cancelled".to_owned());
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect();
            children.sort();
            children.reverse();

            for path in children {
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    let Ok(resolved) = fs::canonicalize(&path) else {
                        continue;
                    };
                    if !canonical_allowed
                        .iter()
                        .any(|root| resolved.starts_with(root))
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
                if !meta.is_file() || meta.len() > MAX_GREP_FILE_BYTES {
                    continue;
                }
                let rel = normalize_slashes(path.strip_prefix(&target).unwrap_or(&path));
                if let Some(filter) = glob_filter
                    && !filter.is_match(&rel)
                {
                    continue;
                }
                search_file(
                    &path,
                    &rel,
                    regex,
                    limit,
                    &mut match_count,
                    &mut out,
                    &mut truncated,
                );
                if truncated {
                    break;
                }
            }
            if truncated {
                break;
            }
        }
    } else {
        return Err(format!(
            "path `{raw_path}` is neither a file nor a directory"
        ));
    }

    if match_count == 0 {
        return Ok("No matches found.".to_owned());
    }
    if truncated {
        let _ = write!(
            out,
            "\n[truncated at {match_count} matches; narrow `pattern`, `path`, or `glob`]"
        );
    }
    Ok(out.trim_end().to_owned())
}

fn search_file(
    path: &Path,
    label: &str,
    regex: &Regex,
    limit: usize,
    match_count: &mut usize,
    out: &mut String,
    truncated: &mut bool,
) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let mut probe = [0u8; BINARY_SNIFF_BYTES];
    let Ok(read_bytes) = file.read(&mut probe) else {
        return;
    };
    if probe[..read_bytes].contains(&0) {
        return;
    }

    let mut raw = Vec::with_capacity(read_bytes);
    raw.extend_from_slice(&probe[..read_bytes]);
    let remaining = MAX_GREP_FILE_BYTES.saturating_sub(read_bytes as u64);
    if file.take(remaining).read_to_end(&mut raw).is_err() {
        return;
    }
    let Ok(content) = String::from_utf8(raw) else {
        return;
    };

    for (index, line) in content.lines().enumerate() {
        if !regex.is_match(line) {
            continue;
        }
        let preview = truncate_line(line, MAX_LINE_PREVIEW_CHARS);
        let _ = writeln!(out, "{label}:{}: {preview}", index + 1);
        *match_count += 1;
        if *match_count >= limit || out.len() >= MAX_GREP_OUTPUT_BYTES {
            *truncated = true;
            return;
        }
    }
}

fn truncate_line(line: &str, max_chars: usize) -> String {
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::GrepTool;
    use crate::tools::{Tool, ToolContext, ToolStatus};

    #[tokio::test]
    async fn grep_tool_matches_lines_and_skips_binary_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("hello.rs"), "fn alpha() {}\nfn beta() {}\n").expect("rs");
        fs::write(dir.path().join("bin.dat"), b"\x00\x01alpha\x02").expect("bin");

        let ctx = ToolContext::new(dir.path());
        let output = GrepTool
            .call(&ctx, json!({"pattern": "alpha", "glob": "*.rs"}))
            .await;
        assert_eq!(output.status, ToolStatus::Success);
        assert!(output.content.contains("hello.rs:1: fn alpha() {}"));
        assert!(!output.content.contains("bin.dat"));
    }
}
