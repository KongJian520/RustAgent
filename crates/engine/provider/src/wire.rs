//! OpenAI-compatible wire request projection, origin tagging, and vision image encoding.

use std::borrow::Cow;
use std::path::Path;

use base64::Engine as _;
use harness_protocol::{
    ChatMessage, ChatRequest, ImageAttachment, MessageOrigin, MessageRole, ToolSpec,
};
use serde::Serialize;

const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
enum ImageLoadError {
    #[error("failed to stat {path}: {source}")]
    Stat {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("image {path} exceeds {limit_mib} MiB limit")]
    TooLarge { path: String, limit_mib: u64 },
    #[error("failed to read {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("file {path} is not a supported image format")]
    UnsupportedFormat { path: String },
    #[error("image encoding task failed: {source}")]
    EncodeTask {
        #[source]
        source: tokio::task::JoinError,
    },
}

/// Projects a protocol [`ChatRequest`] into its OpenAI-compatible wire JSON representation
/// (text-only mode).
///
/// # Errors
///
/// Returns [`serde_json::Error`] if serializing the wire DTO fails.
pub fn project_wire_request_json(
    req: &ChatRequest,
    model: &str,
) -> Result<serde_json::Value, serde_json::Error> {
    project_wire_request_json_with_vision(req, model, false)
}

/// Projects a protocol [`ChatRequest`] into its OpenAI-compatible wire JSON representation,
/// optionally encoding attached images as `image_url` data URIs when `supports_vision` is `true`.
///
/// # Errors
///
/// Returns [`serde_json::Error`] if serializing the wire DTO fails.
pub fn project_wire_request_json_with_vision(
    req: &ChatRequest,
    model: &str,
    supports_vision: bool,
) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::to_value(WireChatRequest::from_protocol(
        req,
        model.to_owned(),
        supports_vision,
    ))
}

#[derive(Debug, Serialize)]
pub(crate) struct WireChatRequest {
    model: String,
    messages: Vec<WireMessage>,
    stream: bool,
    stream_options: WireStreamOptions,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
}

#[derive(Debug, Serialize)]
struct WireStreamOptions {
    include_usage: bool,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum WireContent {
    Text(String),
    Parts(Vec<WireContentPart>),
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireContentPart {
    Text { text: String },
    ImageUrl { image_url: WireImageUrl },
}

#[derive(Debug, Serialize)]
struct WireImageUrl {
    url: String,
}

#[derive(Debug, Serialize)]
struct WireMessage {
    role: &'static str,
    content: WireContent,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct WireToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunctionCall,
}

#[derive(Debug, Serialize)]
struct WireFunctionCall {
    name: String,
    arguments: String,
}

#[derive(Debug, Serialize)]
struct WireTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunctionDef,
}

#[derive(Debug, Serialize)]
struct WireFunctionDef {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

impl WireChatRequest {
    pub(crate) fn from_protocol(req: &ChatRequest, model: String, supports_vision: bool) -> Self {
        Self {
            model,
            messages: req
                .messages
                .iter()
                .enumerate()
                .map(|(idx, msg)| WireMessage::from_protocol(msg, idx == 0, supports_vision))
                .collect(),
            stream: true,
            stream_options: WireStreamOptions {
                include_usage: true,
            },
            tools: req.tools.iter().map(WireTool::from_protocol).collect(),
            tool_choice: req.tool_choice.clone(),
            max_tokens: req.max_tokens,
            temperature: req.temperature,
        }
    }

    pub(crate) async fn from_protocol_async(
        req: &ChatRequest,
        model: String,
        supports_vision: bool,
    ) -> Self {
        let needs_async_images = supports_vision
            && req.messages.iter().any(|msg| {
                !matches!(msg.role, MessageRole::Assistant | MessageRole::Tool)
                    && !msg.images.is_empty()
            });
        if !needs_async_images {
            return Self::from_protocol(req, model, supports_vision);
        }

        let mut messages = Vec::with_capacity(req.messages.len());
        for (idx, msg) in req.messages.iter().enumerate() {
            messages.push(WireMessage::from_protocol_async(msg, idx == 0, supports_vision).await);
        }
        Self {
            model,
            messages,
            stream: true,
            stream_options: WireStreamOptions {
                include_usage: true,
            },
            tools: req.tools.iter().map(WireTool::from_protocol).collect(),
            tool_choice: req.tool_choice.clone(),
            max_tokens: req.max_tokens,
            temperature: req.temperature,
        }
    }
}

impl WireContent {
    fn finish_vision_content(
        mut text: String,
        image_parts: Vec<WireContentPart>,
        warnings: &[String],
    ) -> Self {
        if !warnings.is_empty() {
            if !text.trim().is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&warnings.join("\n"));
        }
        if image_parts.is_empty() {
            return Self::Text(text);
        }
        let mut parts = Vec::with_capacity(image_parts.len() + 1);
        if !text.is_empty() {
            parts.push(WireContentPart::Text { text });
        }
        parts.extend(image_parts);
        Self::Parts(parts)
    }

    fn from_user(base_text: String, images: &[ImageAttachment], supports_vision: bool) -> Self {
        if images.is_empty() {
            return Self::Text(base_text);
        }
        if !supports_vision {
            let labels: Vec<String> = images
                .iter()
                .map(|img| {
                    img.label
                        .clone()
                        .unwrap_or_else(|| img.path.display().to_string())
                })
                .collect();
            let note = format!(
                "[注意：用户附带了 {} 张图片（{}），但当前模型仅配置为支持文本输入，未以视觉方式传入图片像素。]",
                images.len(),
                labels.join(", ")
            );
            let combined = if base_text.trim().is_empty() {
                note
            } else {
                format!("{base_text}\n\n{note}")
            };
            return Self::Text(combined);
        }

        let mut warnings = Vec::new();
        let mut image_parts = Vec::new();
        for img in images {
            match Self::load_image_data_uri(img) {
                Ok(url) => image_parts.push(WireContentPart::ImageUrl {
                    image_url: WireImageUrl { url },
                }),
                Err(err) => {
                    tracing::warn!(error = %err, "skipping unreadable image attachment");
                    warnings.push(format!("[图片加载失败：{err}]"));
                }
            }
        }
        Self::finish_vision_content(base_text, image_parts, &warnings)
    }

    async fn from_user_async(base_text: String, images: &[ImageAttachment]) -> Self {
        let mut warnings = Vec::new();
        let mut image_parts = Vec::new();
        for img in images {
            match Self::load_image_data_uri_async(img).await {
                Ok(url) => image_parts.push(WireContentPart::ImageUrl {
                    image_url: WireImageUrl { url },
                }),
                Err(err) => {
                    tracing::warn!(error = %err, "skipping unreadable image attachment");
                    warnings.push(format!("[图片加载失败：{err}]"));
                }
            }
        }
        Self::finish_vision_content(base_text, image_parts, &warnings)
    }

    fn encode_image_bytes(
        path: &Path,
        bytes: &[u8],
        fallback_mime: &str,
    ) -> Result<String, ImageLoadError> {
        let mime = Self::detect_image_mime(bytes, fallback_mime);
        if !mime.starts_with("image/") {
            return Err(ImageLoadError::UnsupportedFormat {
                path: path.display().to_string(),
            });
        }
        Ok(format!("data:{mime};base64,{}", Self::encode_base64(bytes)))
    }

    fn load_image_data_uri(img: &ImageAttachment) -> Result<String, ImageLoadError> {
        let meta = std::fs::metadata(&img.path).map_err(|source| ImageLoadError::Stat {
            path: img.path.display().to_string(),
            source,
        })?;
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(ImageLoadError::TooLarge {
                path: img.path.display().to_string(),
                limit_mib: MAX_IMAGE_BYTES / (1024 * 1024),
            });
        }
        let bytes = std::fs::read(&img.path).map_err(|source| ImageLoadError::Read {
            path: img.path.display().to_string(),
            source,
        })?;
        Self::encode_image_bytes(&img.path, &bytes, &img.mime)
    }

    async fn load_image_data_uri_async(img: &ImageAttachment) -> Result<String, ImageLoadError> {
        let meta = tokio::fs::metadata(&img.path)
            .await
            .map_err(|source| ImageLoadError::Stat {
                path: img.path.display().to_string(),
                source,
            })?;
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(ImageLoadError::TooLarge {
                path: img.path.display().to_string(),
                limit_mib: MAX_IMAGE_BYTES / (1024 * 1024),
            });
        }
        let bytes = tokio::fs::read(&img.path)
            .await
            .map_err(|source| ImageLoadError::Read {
                path: img.path.display().to_string(),
                source,
            })?;
        let path = img.path.clone();
        let fallback_mime = img.mime.clone();
        tokio::task::spawn_blocking(move || Self::encode_image_bytes(&path, &bytes, &fallback_mime))
            .await
            .map_err(|source| ImageLoadError::EncodeTask { source })?
    }

    fn detect_image_mime<'a>(bytes: &[u8], fallback: &'a str) -> Cow<'a, str> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Cow::Borrowed("image/png");
        }
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Cow::Borrowed("image/jpeg");
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return Cow::Borrowed("image/gif");
        }
        if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            return Cow::Borrowed("image/webp");
        }
        if fallback.starts_with("image/") {
            Cow::Borrowed(fallback)
        } else {
            Cow::Borrowed("application/octet-stream")
        }
    }

    fn encode_base64(input: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(input)
    }
}

impl WireMessage {
    fn resolve_role_and_text(msg: &ChatMessage, is_leading: bool) -> (&'static str, String) {
        match msg.role {
            MessageRole::Assistant => ("assistant", msg.content.clone()),
            MessageRole::Tool => ("tool", msg.content.clone()),
            _ => match msg.origin {
                MessageOrigin::Continuation => (
                    "user",
                    Self::prefix_with_origin_tag("[continuation]", &msg.content),
                ),
                MessageOrigin::Control => (
                    "user",
                    Self::prefix_with_origin_tag("[control]", &msg.content),
                ),
                MessageOrigin::CompactionSummary => (
                    "user",
                    Self::prefix_with_origin_tag("[compaction summary]", &msg.content),
                ),
                _ => {
                    let wire_role = if matches!(msg.role, MessageRole::System) && is_leading {
                        "system"
                    } else {
                        "user"
                    };
                    (wire_role, msg.content.clone())
                }
            },
        }
    }

    fn from_protocol(msg: &ChatMessage, is_leading: bool, supports_vision: bool) -> Self {
        let (role, text_content) = Self::resolve_role_and_text(msg, is_leading);
        let content = if role == "user" && !msg.images.is_empty() {
            WireContent::from_user(text_content, &msg.images, supports_vision)
        } else {
            WireContent::Text(text_content)
        };
        Self::finish(msg, role, content)
    }

    async fn from_protocol_async(
        msg: &ChatMessage,
        is_leading: bool,
        supports_vision: bool,
    ) -> Self {
        let (role, text_content) = Self::resolve_role_and_text(msg, is_leading);
        let content = if role == "user" && !msg.images.is_empty() {
            if supports_vision {
                WireContent::from_user_async(text_content, &msg.images).await
            } else {
                WireContent::from_user(text_content, &msg.images, false)
            }
        } else {
            WireContent::Text(text_content)
        };
        Self::finish(msg, role, content)
    }

    fn finish(msg: &ChatMessage, role: &'static str, content: WireContent) -> Self {
        let tool_calls = msg
            .tool_calls
            .iter()
            .map(|tc| WireToolCall {
                id: tc.id.as_str().to_owned(),
                kind: "function",
                function: WireFunctionCall {
                    name: tc.name.clone(),
                    arguments: tc.arguments.to_string(),
                },
            })
            .collect();
        Self {
            role,
            content,
            tool_calls,
            tool_call_id: msg.tool_call_id.as_ref().map(|id| id.as_str().to_owned()),
        }
    }

    fn prefix_with_origin_tag(tag: &str, content: &str) -> String {
        if content.is_empty() {
            tag.to_owned()
        } else {
            format!("{tag}\n{content}")
        }
    }
}

impl WireTool {
    fn from_protocol(spec: &ToolSpec) -> Self {
        Self {
            kind: "function",
            function: WireFunctionDef {
                name: spec.name.clone(),
                description: spec.description.clone(),
                parameters: spec.input_schema.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use harness_protocol::ToolCallId;

    use super::*;

    #[test]
    fn base64_encoder_matches_rfc4648_vectors() {
        assert_eq!(WireContent::encode_base64(b""), "");
        assert_eq!(WireContent::encode_base64(b"f"), "Zg==");
        assert_eq!(WireContent::encode_base64(b"fo"), "Zm8=");
        assert_eq!(WireContent::encode_base64(b"foo"), "Zm9v");
        assert_eq!(WireContent::encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn wire_projection_encodes_images_for_vision_models_and_degrades_for_text_only() {
        let tmp_path =
            std::env::temp_dir().join(format!("harness-vision-test-{}.png", std::process::id()));
        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        std::fs::write(&tmp_path, png_bytes).expect("write temp png");

        let req = ChatRequest {
            model: Some("gpt-4o".into()),
            messages: vec![ChatMessage::user_with_images(
                "看下这张图",
                vec![ImageAttachment {
                    path: tmp_path.clone(),
                    mime: "application/octet-stream".into(),
                    label: Some("shot.png".into()),
                }],
            )],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
        };

        let vision_wire = project_wire_request_json_with_vision(&req, "gpt-4o", true)
            .expect("project vision wire");
        let parts = vision_wire["messages"][0]["content"]
            .as_array()
            .expect("multipart array content");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "看下这张图");
        assert_eq!(parts[1]["type"], "image_url");
        let url = parts[1]["image_url"]["url"].as_str().expect("data uri");
        assert!(url.starts_with("data:image/png;base64,"), "got {url}");

        let text_wire = project_wire_request_json_with_vision(&req, "deepseek-chat", false)
            .expect("project text wire");
        let content = text_wire["messages"][0]["content"]
            .as_str()
            .expect("plain string content for text-only model");
        assert!(content.contains("看下这张图"));
        assert!(content.contains("shot.png"));
        assert!(content.contains("仅配置为支持文本输入"));

        let _ = std::fs::remove_file(&tmp_path);
    }

    #[test]
    fn wire_projection_maps_internal_origins_to_prefixed_user_without_leaking_origin() {
        let mut system_with_control_origin = ChatMessage::system("internal control");
        system_with_control_origin.origin = MessageOrigin::Control;

        let req = ChatRequest {
            model: Some("test-model".into()),
            messages: vec![
                ChatMessage::system("leading system"),
                ChatMessage::compaction_summary("earlier summary"),
                ChatMessage::user("actual user prompt"),
                ChatMessage::assistant("working on it"),
                ChatMessage::tool_result(ToolCallId::new("c1"), "tool output"),
                ChatMessage::continuation("continue verification"),
                system_with_control_origin,
            ],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
        };

        let wire = project_wire_request_json(&req, "test-model").expect("project wire json");
        let messages = wire["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 7);

        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "leading system");

        assert_eq!(messages[1]["role"], "user");
        assert_eq!(
            messages[1]["content"],
            "[compaction summary]\nearlier summary"
        );

        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"], "actual user prompt");

        assert_eq!(messages[3]["role"], "assistant");
        assert_eq!(messages[3]["content"], "working on it");

        assert_eq!(messages[4]["role"], "tool");
        assert_eq!(messages[4]["content"], "tool output");

        assert_eq!(messages[5]["role"], "user");
        assert_eq!(
            messages[5]["content"],
            "[continuation]\ncontinue verification"
        );

        assert_eq!(messages[6]["role"], "user");
        assert_eq!(messages[6]["content"], "[control]\ninternal control");

        for (idx, msg) in messages.iter().enumerate() {
            assert!(msg.get("origin").is_none());
            if idx > 0 {
                assert_ne!(msg["role"], "system");
            }
        }
    }
}
