//! Filesystem tools: read, write, edit, list, and regex search inside the workspace.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, EffectClass, ProtocolError, Tool, ToolExecContext, ToolInvocation,
    ToolMutability, ToolOutput, ToolSpec, ToolStatus, WorkspaceAccess,
};
use regex::RegexBuilder;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::settings::ToolSettings;

fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolOutput> {
    serde_json::from_value(args)
        .map_err(|err| ToolOutput::error(format!("invalid arguments: {err}")))
}

fn resolve(ctx: &ToolExecContext, raw: &str) -> Result<PathBuf, ToolOutput> {
    ctx.workspace
        .resolve_path(Path::new(raw))
        .map_err(|err| ToolOutput::error(err.to_string()))
}

fn ensure_writable(ctx: &ToolExecContext) -> Result<(), ToolOutput> {
    if ctx.workspace.access() == WorkspaceAccess::ReadWrite {
        Ok(())
    } else {
        Err(ToolOutput::error(
            "workspace is mounted read-only; write operations are not permitted",
        ))
    }
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(max_chars).collect();
    clipped.push_str(" …[line truncated]");
    clipped
}

// ---------------------------------------------------------------------------
// fs_read
// ---------------------------------------------------------------------------

/// Reads a slice of a text file with line numbers.
#[derive(Debug, Clone)]
pub struct FsReadTool {
    settings: Arc<ToolSettings>,
}

impl FsReadTool {
    /// Creates a reader bound to the shared tool limits.
    #[must_use]
    pub fn new(settings: Arc<ToolSettings>) -> Self {
        Self { settings }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FsReadArgs {
    path: String,
    start_line: Option<usize>,
    max_lines: Option<usize>,
}

async fn read_line_bounded<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<(usize, bool)> {
    use tokio::io::AsyncBufReadExt;

    let mut total_consumed: usize = 0;
    let mut truncated = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        let (consume, found_newline) = match available.iter().position(|byte| *byte == b'\n') {
            Some(idx) => (idx + 1, true),
            None => (available.len(), false),
        };
        let chunk = &available[..consume];
        let payload = chunk.strip_suffix(b"\n").unwrap_or(chunk);
        if buf.len() < max_bytes {
            let remaining = max_bytes - buf.len();
            let to_copy = payload.len().min(remaining);
            buf.extend_from_slice(&payload[..to_copy]);
            if to_copy < payload.len() {
                truncated = true;
            }
        } else if !payload.is_empty() {
            truncated = true;
        }
        reader.consume(consume);
        total_consumed = total_consumed.saturating_add(consume);
        if found_newline {
            break;
        }
    }

    Ok((total_consumed, truncated))
}

async fn read_file_lines_window(
    resolved: &Path,
    display_path: &str,
    start: usize,
    want: usize,
    max_line_chars: usize,
) -> Result<String, ToolOutput> {
    const MAX_RAW_LINE_BYTES: usize = 1024 * 1024;

    let file = tokio::fs::File::open(resolved)
        .await
        .map_err(|err| ToolOutput::error(format!("cannot read `{display_path}`: {err}")))?;
    let end_line_exclusive = start.saturating_add(want);

    let mut reader = tokio::io::BufReader::new(file);
    let mut buf = Vec::new();
    let mut total: usize = 0;
    let mut body = String::new();
    loop {
        buf.clear();
        let (n, truncated) = read_line_bounded(&mut reader, &mut buf, MAX_RAW_LINE_BYTES)
            .await
            .map_err(|err| ToolOutput::error(format!("cannot read `{display_path}`: {err}")))?;
        if n == 0 {
            break;
        }
        total += 1;
        if total >= start && total < end_line_exclusive {
            let slice = buf.as_slice();
            let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
            let line = String::from_utf8_lossy(slice);
            let mut formatted = clip_chars(&line, max_line_chars);
            if truncated {
                formatted.push_str(" …[raw line exceeded 1 MiB limit]");
            }
            let _ = writeln!(body, "{total:>6}│{formatted}");
        }
    }

    if total == 0 {
        return Ok(format!("{display_path} (empty file, 0 bytes)"));
    }
    if start > total {
        return Ok(format!(
            "{display_path} has {total} lines; start_line {start} is past EOF"
        ));
    }

    let end_idx = end_line_exclusive.saturating_sub(1).min(total);
    let mut out = format!("{display_path} ({total} lines total)\n");
    out.push_str(&body);
    if end_idx < total {
        let _ = writeln!(
            out,
            "... ({} more lines; call fs_read with start_line={} to continue)",
            total - end_idx,
            end_idx + 1
        );
    }
    Ok(out)
}

impl Tool for FsReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fs_read".into(),
            description: "Read a text file from the workspace, returning line numbers. Use \
                start_line/max_lines for large files instead of reading everything at once."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the workspace root (absolute paths inside the workspace also work)."},
                    "start_line": {"type": "integer", "minimum": 1, "description": "1-based first line to return (default 1)."},
                    "max_lines": {"type": "integer", "minimum": 1, "description": "Maximum number of lines to return."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: FsReadArgs = match parse_args(call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            let resolved = match resolve(&ctx, &args.path) {
                Ok(path) => path,
                Err(out) => return Ok(out),
            };
            let metadata = match tokio::fs::metadata(&resolved).await {
                Ok(meta) => meta,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "cannot read `{}`: {err}",
                        args.path
                    )));
                }
            };
            if metadata.is_dir() {
                return Ok(ToolOutput::error(format!(
                    "`{}` is a directory; use fs_list instead",
                    args.path
                )));
            }
            if metadata.len() == 0 {
                return Ok(ToolOutput::ok(format!(
                    "{} (empty file, 0 bytes)",
                    args.path
                )));
            }
            let start = args.start_line.unwrap_or(1).max(1);
            let want = args
                .max_lines
                .unwrap_or(self.settings.max_read_lines)
                .clamp(1, self.settings.max_read_lines.max(1));
            let out = match read_file_lines_window(
                &resolved,
                &args.path,
                start,
                want,
                self.settings.max_line_chars,
            )
            .await
            {
                Ok(out) => out,
                Err(err_out) => return Ok(err_out),
            };
            Ok(self
                .settings
                .finalize(
                    &crate::settings::artifact_namespace(ctx.workspace.root()),
                    "fs_read",
                    &call.call_id,
                    out,
                    ToolStatus::Success,
                )
                .await)
        })
    }
}

// ---------------------------------------------------------------------------
// fs_write
// ---------------------------------------------------------------------------

/// Writes (or appends) a file inside the workspace.
#[derive(Debug, Clone)]
pub struct FsWriteTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FsWriteArgs {
    path: String,
    content: String,
    #[serde(default)]
    append: bool,
}

impl Tool for FsWriteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fs_write".into(),
            description: "Create or overwrite a workspace file with the given content. Set \
                append=true to append instead. Parent directories are created as needed."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "append": {"type": "boolean", "default": false}
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::MutatesWorkspace,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::Idempotent
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: FsWriteArgs = match parse_args(call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            if let Err(out) = ensure_writable(&ctx) {
                return Ok(out);
            }
            let resolved = match resolve(&ctx, &args.path) {
                Ok(path) => path,
                Err(out) => return Ok(out),
            };
            if resolved.is_dir() {
                return Ok(ToolOutput::error(format!("`{}` is a directory", args.path)));
            }
            if let Some(parent) = resolved.parent() {
                if let Err(err) = tokio::fs::create_dir_all(parent).await {
                    return Ok(ToolOutput::error(format!(
                        "cannot create parent directory: {err}"
                    )));
                }
            }
            let result = if args.append {
                use tokio::io::AsyncWriteExt;
                match tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&resolved)
                    .await
                {
                    Ok(mut file) => file
                        .write_all(args.content.as_bytes())
                        .await
                        .map(|()| args.content.len()),
                    Err(err) => Err(err),
                }
            } else {
                tokio::fs::write(&resolved, args.content.as_bytes())
                    .await
                    .map(|()| args.content.len())
            };
            match result {
                Ok(bytes) => Ok(ToolOutput::ok(format!(
                    "{} {bytes} bytes to {}",
                    if args.append { "appended" } else { "wrote" },
                    args.path
                ))),
                Err(err) => Ok(ToolOutput::error(format!(
                    "cannot write `{}`: {err}",
                    args.path
                ))),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// fs_edit
// ---------------------------------------------------------------------------

/// Replaces an exact string in a workspace file.
#[derive(Debug, Clone)]
pub struct FsEditTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FsEditArgs {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

impl Tool for FsEditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fs_edit".into(),
            description: "Replace an exact text occurrence in a workspace file. By default \
                old_string must occur exactly once; set replace_all=true to replace every \
                occurrence."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean", "default": false}
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::MutatesWorkspace,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::Idempotent
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            const MAX_EDIT_FILE_BYTES: u64 = 16 * 1024 * 1024;
            let args: FsEditArgs = match parse_args(call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            if let Err(out) = ensure_writable(&ctx) {
                return Ok(out);
            }
            if args.old_string.is_empty() {
                return Ok(ToolOutput::error("old_string must not be empty"));
            }
            let resolved = match resolve(&ctx, &args.path) {
                Ok(path) => path,
                Err(out) => return Ok(out),
            };
            let metadata = match tokio::fs::metadata(&resolved).await {
                Ok(meta) => meta,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "cannot read `{}`: {err}",
                        args.path
                    )));
                }
            };
            if metadata.len() > MAX_EDIT_FILE_BYTES {
                return Ok(ToolOutput::error(format!(
                    "cannot edit `{}`: file size {} bytes exceeds {MAX_EDIT_FILE_BYTES} byte limit",
                    args.path,
                    metadata.len()
                )));
            }
            let text = match tokio::fs::read_to_string(&resolved).await {
                Ok(text) => text,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "cannot read `{}`: {err}",
                        args.path
                    )));
                }
            };
            let count = text.matches(&args.old_string).count();
            if count == 0 {
                return Ok(ToolOutput::error(format!(
                    "old_string was not found in {}",
                    args.path
                )));
            }
            if count > 1 && !args.replace_all {
                return Ok(ToolOutput::error(format!(
                    "old_string occurs {count} times in {}; include more context or set \
                     replace_all=true",
                    args.path
                )));
            }
            let updated = if args.replace_all {
                text.replace(&args.old_string, &args.new_string)
            } else {
                text.replacen(&args.old_string, &args.new_string, 1)
            };
            if let Err(err) = tokio::fs::write(&resolved, updated.as_bytes()).await {
                return Ok(ToolOutput::error(format!(
                    "cannot write `{}`: {err}",
                    args.path
                )));
            }
            let replaced = if args.replace_all { count } else { 1 };
            Ok(ToolOutput::ok(format!(
                "replaced {replaced} occurrence(s) in {}",
                args.path
            )))
        })
    }
}

// ---------------------------------------------------------------------------
// fs_list
// ---------------------------------------------------------------------------

/// Lists a directory inside the workspace.
#[derive(Debug, Clone)]
pub struct FsListTool {
    settings: Arc<ToolSettings>,
}

impl FsListTool {
    /// Creates a directory lister bound to the shared tool limits.
    #[must_use]
    pub fn new(settings: Arc<ToolSettings>) -> Self {
        Self { settings }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FsListArgs {
    #[serde(default)]
    path: Option<String>,
}

impl Tool for FsListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fs_list".into(),
            description: "List files and directories in a workspace directory (non-recursive)."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Directory relative to the workspace root (default '.')."}
                },
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: FsListArgs = match parse_args(call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            let raw = args.path.as_deref().unwrap_or(".");
            let resolved = match resolve(&ctx, raw) {
                Ok(path) => path,
                Err(out) => return Ok(out),
            };
            let metadata = match tokio::fs::metadata(&resolved).await {
                Ok(meta) => meta,
                Err(err) => {
                    return Ok(ToolOutput::error(format!("cannot list `{raw}`: {err}")));
                }
            };
            if !metadata.is_dir() {
                return Ok(ToolOutput::error(format!(
                    "`{raw}` is not a directory; use fs_read for files"
                )));
            }
            let mut entries = Vec::new();
            let mut reader = match tokio::fs::read_dir(&resolved).await {
                Ok(reader) => reader,
                Err(err) => {
                    return Ok(ToolOutput::error(format!("cannot list `{raw}`: {err}")));
                }
            };
            loop {
                match reader.next_entry().await {
                    Ok(Some(entry)) => {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let file_type = entry.file_type().await.ok();
                        let is_dir = file_type.as_ref().is_some_and(std::fs::FileType::is_dir);
                        let is_symlink = file_type
                            .as_ref()
                            .is_some_and(std::fs::FileType::is_symlink);
                        let size = entry.metadata().await.map_or(0, |m| m.len());
                        entries.push((name, is_dir, is_symlink, size));
                    }
                    Ok(None) => break,
                    Err(err) => {
                        return Ok(ToolOutput::error(format!("cannot list `{raw}`: {err}")));
                    }
                }
            }
            entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let limit = 500usize;
            let total = entries.len();
            let mut out = format!("{raw} ({total} entries)\n");
            for (name, is_dir, is_symlink, size) in entries.iter().take(limit) {
                let kind = if *is_dir {
                    "d"
                } else if *is_symlink {
                    "l"
                } else {
                    "f"
                };
                if *is_dir {
                    let _ = writeln!(out, "{kind} {name}/");
                } else {
                    let _ = writeln!(out, "{kind} {name} ({size} bytes)");
                }
            }
            if total > limit {
                let _ = writeln!(out, "... ({} more entries omitted)", total - limit);
            }
            Ok(self
                .settings
                .finalize(
                    &crate::settings::artifact_namespace(ctx.workspace.root()),
                    "fs_list",
                    &call.call_id,
                    out,
                    ToolStatus::Success,
                )
                .await)
        })
    }
}

// ---------------------------------------------------------------------------
// fs_search
// ---------------------------------------------------------------------------

/// Recursively searches workspace text files with a regular expression.
#[derive(Debug, Clone)]
pub struct FsSearchTool {
    settings: Arc<ToolSettings>,
}

impl FsSearchTool {
    /// Creates a search tool bound to the shared tool limits.
    #[must_use]
    pub fn new(settings: Arc<ToolSettings>) -> Self {
        Self { settings }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FsSearchArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    max_results: Option<usize>,
    #[serde(default)]
    case_insensitive: bool,
}

struct SearchOutcome {
    lines: Vec<String>,
    hit_limit: bool,
}

fn search_directory(
    root: &Path,
    start: PathBuf,
    regex: &regex::Regex,
    max_results: usize,
    max_file_bytes: u64,
) -> SearchOutcome {
    const SKIP_DIRS: [&str; 4] = [".git", "node_modules", "target", ".harness"];
    let mut lines = Vec::new();
    let mut stack = vec![start];
    let mut hit_limit = false;
    while let Some(current) = stack.pop() {
        if lines.len() >= max_results {
            hit_limit = true;
            break;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&current) else {
            continue;
        };
        if metadata.is_dir() {
            let mut children: Vec<PathBuf> = match std::fs::read_dir(&current) {
                Ok(reader) => reader
                    .flatten()
                    .filter(|entry| {
                        !entry.file_type().is_ok_and(|t| t.is_symlink())
                            && !SKIP_DIRS.contains(&entry.file_name().to_string_lossy().as_ref())
                    })
                    .map(|entry| entry.path())
                    .collect(),
                Err(_) => continue,
            };
            children.sort();
            children.reverse();
            stack.extend(children);
            continue;
        }
        if !metadata.is_file() || metadata.len() > max_file_bytes {
            continue;
        }
        let Ok(bytes) = std::fs::read(&current) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let display = current
            .strip_prefix(root)
            .unwrap_or(&current)
            .display()
            .to_string();
        for (index, line) in text.lines().enumerate() {
            if regex.is_match(line) {
                lines.push(format!(
                    "{display}:{}: {}",
                    index + 1,
                    clip_chars(line.trim(), 240)
                ));
                if lines.len() >= max_results {
                    hit_limit = true;
                    break;
                }
            }
        }
    }
    SearchOutcome { lines, hit_limit }
}

impl Tool for FsSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fs_search".into(),
            description: "Recursively search text files in the workspace with a regular \
                expression. Skips binary files, .git, node_modules, target and .harness."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Rust/PCRE-style regular expression."},
                    "path": {"type": "string", "description": "Directory or file to search (default workspace root)."},
                    "max_results": {"type": "integer", "minimum": 1},
                    "case_insensitive": {"type": "boolean", "default": false}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: FsSearchArgs = match parse_args(call.arguments) {
                Ok(args) => args,
                Err(out) => return Ok(out),
            };
            let regex = match RegexBuilder::new(&args.pattern)
                .case_insensitive(args.case_insensitive)
                .build()
            {
                Ok(regex) => regex,
                Err(err) => return Ok(ToolOutput::error(format!("invalid regex: {err}"))),
            };
            let raw = args.path.as_deref().unwrap_or(".");
            let resolved = match resolve(&ctx, raw) {
                Ok(path) => path,
                Err(out) => return Ok(out),
            };
            if !resolved.exists() {
                return Ok(ToolOutput::error(format!("path `{raw}` does not exist")));
            }
            let max_results = args
                .max_results
                .unwrap_or(self.settings.max_search_results)
                .clamp(1, self.settings.max_search_results.max(1));
            let root = ctx.workspace.root().to_path_buf();
            let max_file_bytes = self.settings.max_search_file_bytes;
            let outcome = match tokio::task::spawn_blocking(move || {
                search_directory(&root, resolved, &regex, max_results, max_file_bytes)
            })
            .await
            {
                Ok(outcome) => outcome,
                Err(err) => {
                    return Ok(ToolOutput::error(format!("search task failed: {err}")));
                }
            };
            let mut out = if outcome.lines.is_empty() {
                format!("No matches for /{}/ under {raw}", args.pattern)
            } else {
                let mut text = format!(
                    "{} match(es) for /{}/ under {raw}:\n",
                    outcome.lines.len(),
                    args.pattern
                );
                text.push_str(&outcome.lines.join("\n"));
                if outcome.hit_limit {
                    text.push_str("\n... (result limit reached; narrow the pattern or path)");
                }
                text
            };
            out.push('\n');
            Ok(self
                .settings
                .finalize(
                    &crate::settings::artifact_namespace(ctx.workspace.root()),
                    "fs_search",
                    &call.call_id,
                    out,
                    ToolStatus::Success,
                )
                .await)
        })
    }
}
