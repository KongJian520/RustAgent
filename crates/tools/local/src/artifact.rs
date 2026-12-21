//! `read_artifact`: paged reader for full tool output spilled to the artifacts directory.

use std::path::Path;
use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec,
};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::settings::ToolSettings;

/// Reads byte ranges from a full-output artifact referenced by a tool result.
#[derive(Debug, Clone)]
pub struct ArtifactReadTool {
    settings: Arc<ToolSettings>,
}

impl ArtifactReadTool {
    /// Creates an artifact reader bound to the shared tool settings.
    #[must_use]
    pub fn new(settings: Arc<ToolSettings>) -> Self {
        Self { settings }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactArgs {
    artifact: String,
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    limit: Option<u32>,
}

impl Tool for ArtifactReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_artifact".into(),
            description: "Read a byte range of a full tool-output artifact from disk. The \
                artifact path is the one printed in the tool output marker (`full output saved \
                to ...`). Response includes next_offset and eof; repeat with next_offset to read \
                the rest. No shell piping/head/tail needed."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "artifact": {"type": "string", "description": "Artifact path (or basename inside the artifacts directory) from the tool output marker."},
                    "offset": {"type": "integer", "minimum": 0, "description": "Byte offset to start reading (default 0)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 16384, "description": "Max bytes to return this call (default 4096)."}
                },
                "required": ["artifact"],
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
            let args: ArtifactArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            if args.artifact.trim().is_empty() {
                return Ok(ToolOutput::error("artifact must not be empty"));
            }
            let root = match tokio::fs::canonicalize(&self.settings.artifacts_dir).await {
                Ok(root) => root,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "artifacts dir unavailable: {err}"
                    )));
                }
            };
            let namespace = crate::settings::artifact_namespace(ctx.workspace.root());
            let allowed_root = match tokio::fs::canonicalize(root.join(&namespace)).await {
                Ok(path) => path,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "no artifacts for this challenge: {err}"
                    )));
                }
            };
            let candidate = Path::new(args.artifact.trim());
            let joined = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                allowed_root.join(candidate)
            };
            let canonical = match tokio::fs::canonicalize(&joined).await {
                Ok(path) => path,
                Err(err) => return Ok(ToolOutput::error(format!("cannot open artifact: {err}"))),
            };
            if !canonical.starts_with(&allowed_root) {
                return Ok(ToolOutput::error(
                    "artifact path is outside this challenge's artifacts directory",
                ));
            }
            let mut file = match tokio::fs::File::open(&canonical).await {
                Ok(file) => file,
                Err(err) => return Ok(ToolOutput::error(format!("cannot open artifact: {err}"))),
            };
            let total = match file.metadata().await {
                Ok(meta) => meta.len(),
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "artifact metadata failed: {err}"
                    )));
                }
            };
            let offset = args.offset.unwrap_or(0).min(total);
            let limit = usize::try_from(args.limit.unwrap_or(4096).clamp(1, 16384)).unwrap_or(4096);
            if let Err(err) = file.seek(SeekFrom::Start(offset)).await {
                return Ok(ToolOutput::error(format!("artifact seek failed: {err}")));
            }
            let max_read = limit.saturating_add(4);
            let mut buf = Vec::with_capacity(max_read.min(16384));
            if let Err(err) = (&mut file)
                .take(max_read as u64)
                .read_to_end(&mut buf)
                .await
            {
                return Ok(ToolOutput::error(format!("artifact read failed: {err}")));
            }
            // Never cut a multi-byte UTF-8 character at the page boundary. Read a few extra
            // bytes, then return the largest valid prefix no larger than `limit` (or the
            // smallest valid prefix if a single character is bigger than the limit).
            let mut take = buf.len().min(limit);
            while take > 0 && std::str::from_utf8(&buf[..take]).is_err() {
                take -= 1;
            }
            if take == 0 && !buf.is_empty() {
                take = (1..=buf.len().min(4))
                    .find(|candidate| std::str::from_utf8(&buf[..*candidate]).is_ok())
                    .unwrap_or(buf.len().min(4));
            }
            buf.truncate(take);
            let next_offset = offset.saturating_add(buf.len() as u64);
            let eof = next_offset >= total;
            let content = String::from_utf8_lossy(&buf);
            Ok(ToolOutput::ok(format!(
                "artifact: {}\ntotal_bytes: {total}\noffset: {offset}\nnext_offset: {next_offset}\neof: {eof}\ncontent:\n{content}",
                canonical.display()
            )))
        })
    }
}
