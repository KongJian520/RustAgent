//! Shared limits, artifact spilling, and UTF-8 safe output truncation helpers.

use std::path::{Path, PathBuf};
use std::time::Duration;

use harness_protocol::{ToolCallId, ToolOutput, ToolStatus};

/// Command execution backend for `exec_command`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExecutionBackend {
    /// Run processes directly on the host OS inside the workspace.
    #[default]
    Local,
    /// Run processes inside an ephemeral Docker container with the workspace mounted at `/workspace`.
    Docker {
        /// Docker image name (e.g. `ubuntu:24.04`, `kalilinux/kali-rolling`).
        image: String,
        /// Docker network mode (e.g. `bridge`, `host`, `none`).
        network: String,
        /// Mount container root filesystem read-only (workspace remains writable).
        read_only_root: bool,
    },
}

/// Runtime limits shared by every local tool instance.
#[derive(Debug, Clone)]
pub struct ToolSettings {
    /// Directory where oversized tool output is spilled.
    pub artifacts_dir: PathBuf,
    /// Maximum inline bytes returned to the model before spilling to an artifact.
    pub max_inline_output_bytes: usize,
    /// Timeout applied when the model does not request one explicitly.
    pub default_timeout: Duration,
    /// Upper bound accepted for model-requested timeouts.
    pub max_timeout: Duration,
    /// Maximum lines returned by a single `fs_read` call.
    pub max_read_lines: usize,
    /// Maximum characters kept per line by `fs_read`.
    pub max_line_chars: usize,
    /// Default maximum matches returned by `fs_search`.
    pub max_search_results: usize,
    /// Maximum size of a single file scanned by `fs_search`.
    pub max_search_file_bytes: u64,
    /// Process execution backend (`Local` or `Docker`).
    pub execution_backend: ExecutionBackend,
}

/// Stable directory name for a worker's challenge workspace root. Artifacts are stored
/// under `artifacts_dir/<namespace>/...` and `read_artifact` can only see its own namespace.
#[must_use]
pub fn artifact_namespace(root: &Path) -> String {
    let raw = root.file_name().map_or_else(
        || "default".to_owned(),
        |name| name.to_string_lossy().to_string(),
    );
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = if cleaned.is_empty() {
        "default".to_owned()
    } else {
        cleaned
    };
    // FNV-1a over the full path: stable across processes/compiler versions and avoids
    // collisions when two different workspaces share the same basename (e.g. /a/work).
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in root.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hex = format!("{hash:016x}");
    format!("{cleaned}-{}", &hex[..8])
}

impl ToolSettings {
    /// Builds the artifact path for a given tool invocation.
    #[must_use]
    pub fn spill_path(&self, namespace: &str, tool: &str, call: &ToolCallId) -> PathBuf {
        let safe_tool: String = tool
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        self.artifacts_dir
            .join(namespace)
            .join(format!("{safe_tool}-{call}.log"))
    }

    /// Wraps full tool output: passes it through when small, otherwise spills to disk and
    /// returns a head/tail preview.
    pub async fn finalize(
        &self,
        namespace: &str,
        tool: &str,
        call: &ToolCallId,
        full: String,
        status: ToolStatus,
    ) -> ToolOutput {
        let max = self.max_inline_output_bytes.max(128);
        if full.len() <= max {
            return ToolOutput {
                status,
                content: full,
                artifact_path: None,
                progress_updates: Vec::new(),
            };
        }

        let path = self.spill_path(namespace, tool, call);
        if let Some(parent) = path.parent()
            && let Err(err) = tokio::fs::create_dir_all(parent).await
        {
            return ToolOutput {
                status,
                content: format!("\n\n... [output truncated; artifact dir failed: {err}] ...\n\n"),
                artifact_path: None,
                progress_updates: Vec::new(),
            };
        }
        match tokio::fs::write(&path, full.as_bytes()).await {
            Ok(()) => {
                let marker = format!(
                    "\n\n... [output truncated: {} bytes total; full output saved to {}] ...\n\n",
                    full.len(),
                    path.display()
                );
                let preview = truncate_middle(&full, max, &marker);
                ToolOutput {
                    status,
                    content: preview,
                    artifact_path: Some(path),
                    progress_updates: Vec::new(),
                }
            }
            Err(err) => {
                let marker =
                    format!("\n\n... [output truncated; artifact write failed: {err}] ...\n\n");
                ToolOutput {
                    status,
                    content: truncate_middle(&full, max, &marker),
                    artifact_path: None,
                    progress_updates: Vec::new(),
                }
            }
        }
    }
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// Truncates `text` to roughly `max_bytes`, keeping the start and end around `marker`.
#[must_use]
pub fn truncate_middle(text: &str, max_bytes: usize, marker: &str) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let budget = max_bytes.saturating_sub(marker.len()).max(64);
    let head_len = budget / 2;
    let tail_len = budget - head_len;
    let head_end = floor_boundary(text, head_len);
    let tail_start = ceil_boundary(text, text.len().saturating_sub(tail_len));
    let head = &text[..head_end];
    let tail = &text[tail_start.min(text.len())..];
    format!("{head}{marker}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_valid_utf8_and_both_ends() {
        let text = format!("{}中间{}", "a".repeat(400), "尾".repeat(400));
        let out = truncate_middle(&text, 500, "\n[...cut...]\n");
        assert!(out.is_char_boundary(out.len()));
        assert!(out.starts_with("aaaa"));
        assert!(out.ends_with("尾尾尾"));
        assert!(out.contains("[...cut...]"));
        assert!(out.len() <= 520);
    }

    #[test]
    fn short_text_is_untouched() {
        assert_eq!(truncate_middle("hello", 100, "[x]"), "hello");
    }
}
