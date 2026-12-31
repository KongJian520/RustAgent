//! Workspace-scoped `read_image` tool for inspecting image files visually.

use std::fs;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use super::schema::{ObjectSchema, PropertySchema};
use super::shared::{
    Access, parse_arguments, reject_unknown_keys, required_string, resolve_workspace_path,
};
use crate::model::{ImagePart, MAX_IMAGE_BYTES};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

/// Workspace-scoped image reading tool.
///
/// Validates the target path against the session's allowed workspace roots,
/// sniffs the image header bytes to verify it is a supported format
/// (`PNG`, `JPEG`, `WebP`, or `GIF`), and returns the image alongside a brief
/// text summary so multimodal models can inspect it.
pub struct ReadImageTool;

impl ReadImageTool {
    fn read_image(context: &ToolContext, arguments: &Value) -> Result<(String, ImagePart), String> {
        let map = parse_arguments(arguments)?;
        reject_unknown_keys(map, &["file_path"])?;
        let raw = required_string(map, "file_path")?;
        if raw.trim().is_empty() {
            return Err("file_path must be a non-empty string".to_owned());
        }

        let path = resolve_workspace_path(context, raw, Access::Existing)?;
        let metadata =
            fs::metadata(&path).map_err(|error| format!("failed to inspect `{raw}`: {error}"))?;
        if !metadata.is_file() {
            return Err(format!("`{raw}` is not a regular file"));
        }
        let size_bytes = metadata.len();
        if size_bytes == 0 {
            return Err(format!("image file `{raw}` is empty"));
        }
        if size_bytes > MAX_IMAGE_BYTES as u64 {
            return Err(format!(
                "image file `{raw}` is {size_bytes} bytes, exceeding the {MAX_IMAGE_BYTES}-byte inline image limit"
            ));
        }

        let bytes = fs::read(&path).map_err(|error| format!("failed to read `{raw}`: {error}"))?;
        let Some(mime_type) = sniff_image_mime(&bytes) else {
            return Err(format!(
                "`{raw}` is not a supported image format (expected PNG, JPEG, WebP, or GIF)"
            ));
        };

        let encoded = STANDARD.encode(&bytes);
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .map(ToOwned::to_owned);
        let image = ImagePart::new(mime_type, encoded, name)?;
        let summary = format!(
            "Loaded image `{}` ({mime_type}, {} bytes).",
            path.display(),
            bytes.len()
        );
        Ok((summary, image))
    }
}

#[async_trait]
impl Tool for ReadImageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_image".to_owned(),
            description: "Reads an image file (PNG, JPEG, WebP, or GIF) from the allowed workspace directories so you can inspect its visual content. Use this for uploaded or local images instead of the text-only `read` tool.".to_owned(),
            schema: ObjectSchema::new()
                .property(
                    "file_path",
                    PropertySchema::string(
                        "Path to the image file, relative to the workspace root or inside an allowed directory.",
                    ),
                )
                .required(&["file_path"])
                .into_value(),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let context = context.clone();
        match tokio::task::spawn_blocking(move || Self::read_image(&context, &arguments)).await {
            Ok(Ok((summary, image))) => ToolOutput::success_with_images(summary, vec![image]),
            Ok(Err(error)) => ToolOutput::error(error),
            Err(error) => ToolOutput::error(format!("read_image task failed: {error}")),
        }
    }
}

/// Sniffs canonical image MIME type from file header magic bytes.
fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::tempdir;

    use super::{ReadImageTool, sniff_image_mime};
    use crate::tools::{Tool, ToolContext, ToolStatus};

    const TINY_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R',
    ];

    #[test]
    fn sniff_image_mime_detects_supported_headers() {
        assert_eq!(sniff_image_mime(TINY_PNG), Some("image/png"));
        assert_eq!(
            sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(sniff_image_mime(b"GIF89a\x01\x00"), Some("image/gif"));
        assert_eq!(
            sniff_image_mime(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            Some("image/webp")
        );
        assert_eq!(sniff_image_mime(b"MZ\x90\x00"), None);
    }

    #[tokio::test]
    async fn read_image_loads_workspace_png_and_rejects_non_image() {
        let dir = tempdir().expect("tempdir");
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).expect("create uploads");
        std::fs::write(uploads.join("shot.png"), TINY_PNG).expect("write png");
        std::fs::write(uploads.join("app.exe"), b"MZ\x90\x00not an image").expect("write exe");

        let ctx = ToolContext::new(dir.path());
        let ok = ReadImageTool
            .call(&ctx, json!({ "file_path": "uploads/shot.png" }))
            .await;
        assert_eq!(ok.status, ToolStatus::Success);
        assert_eq!(ok.images.len(), 1);
        assert_eq!(ok.images[0].mime_type, "image/png");
        assert_eq!(ok.images[0].name.as_deref(), Some("shot.png"));

        let err = ReadImageTool
            .call(&ctx, json!({ "file_path": "uploads/app.exe" }))
            .await;
        assert_eq!(err.status, ToolStatus::Error);
        assert_eq!(err.images.len(), 0);
        assert!(err.content.contains("not a supported image format"));
    }
}
