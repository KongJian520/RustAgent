//! Session workspace file uploads, listing, and multimodal image attachment extraction.

use std::fmt::Write as _;

use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::Json;
use harness_protocol::{now_unix_ms, ImageAttachment};
use tokio::io::AsyncWriteExt;

use super::event_bus::push_audit;
use super::runtime::AppState;
use super::types::UploadedFileItem;

fn sanitize_upload_filename(raw: &str) -> String {
    let base = std::path::Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric()
                || matches!(c, '.' | '-' | '_')
                || (!c.is_ascii() && !c.is_control())
            {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        format!("upload-{}.bin", now_unix_ms())
    } else {
        trimmed.chars().take(120).collect()
    }
}

async fn dedupe_upload_name(dir: &std::path::Path, candidate: &str) -> String {
    if !tokio::fs::try_exists(dir.join(candidate))
        .await
        .unwrap_or(false)
    {
        return candidate.to_owned();
    }
    let path = std::path::Path::new(candidate);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str());
    for idx in 1..=9999_u32 {
        let next = match ext {
            Some(e) if !e.is_empty() => format!("{stem}-{idx}.{e}"),
            _ => format!("{stem}-{idx}"),
        };
        if !tokio::fs::try_exists(dir.join(&next))
            .await
            .unwrap_or(false)
        {
            return next;
        }
    }
    format!("{stem}-{}", now_unix_ms())
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let tenths = (bytes * 10) / 1024;
        format!("{}.{} KB", tenths / 10, tenths % 10)
    } else {
        let hundredths = (bytes * 100) / (1024 * 1024);
        format!("{}.{:02} MB", hundredths / 100, hundredths % 100)
    }
}

fn is_image_attachment(item: &UploadedFileItem) -> bool {
    if item.mime.to_ascii_lowercase().starts_with("image/") {
        return true;
    }
    let ext = std::path::Path::new(&item.relative_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif")
    )
}

fn resolve_image_mime(item: &UploadedFileItem) -> String {
    let lower = item.mime.trim().to_ascii_lowercase();
    if lower.starts_with("image/") {
        return lower;
    }
    let ext = std::path::Path::new(&item.relative_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg".to_owned(),
        Some("webp") => "image/webp".to_owned(),
        Some("gif") => "image/gif".to_owned(),
        _ => "image/png".to_owned(),
    }
}

pub(crate) fn extract_image_attachments(
    workspace_dir: &std::path::Path,
    files: &[UploadedFileItem],
) -> Vec<ImageAttachment> {
    files
        .iter()
        .filter(|item| is_image_attachment(item))
        .map(|item| ImageAttachment {
            path: workspace_dir.join(&item.relative_path),
            mime: resolve_image_mime(item),
            label: Some(item.relative_path.clone()),
        })
        .collect()
}

pub(crate) fn format_attachments_notice(files: &[UploadedFileItem]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let has_images = files.iter().any(is_image_attachment);
    let mut out = String::from("[用户上传附件（已保存到当前会话工作区）]");
    for f in files {
        let _ = write!(
            out,
            "\n- {} ({}, {})",
            f.relative_path,
            format_bytes_human(f.size),
            f.mime
        );
    }
    if has_images {
        out.push_str(
            "\n图片附件在当前模型支持视觉输入时已随本轮消息直接附带；所有附件亦保存在上述相对路径下，必要时可用 read_file 或 exec_command 检查。",
        );
    } else {
        out.push_str("\n请直接使用 read_file 或 exec_command 读取/分析上述相对路径。");
    }
    out
}

pub(crate) async fn list_session_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<UploadedFileItem>>, StatusCode> {
    let rt = state.get_session(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(rt.read_snapshot().uploads))
}

pub(crate) async fn upload_session_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    mut multipart: Multipart,
) -> Result<Json<Vec<UploadedFileItem>>, (StatusCode, String)> {
    let rt = state
        .get_session(&id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("session {id} not found")))?;

    let uploads_dir = rt.workspace_dir.join("uploads");
    tokio::fs::create_dir_all(&uploads_dir)
        .await
        .map_err(|err| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create uploads directory: {err}"),
            )
        })?;

    let mut saved = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|err| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid multipart payload: {err}"),
        )
    })? {
        let raw_name = field.file_name().unwrap_or("upload.bin").to_owned();
        let mime = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_owned();
        let safe_name = sanitize_upload_filename(&raw_name);
        let final_name = dedupe_upload_name(&uploads_dir, &safe_name).await;
        let target = uploads_dir.join(&final_name);
        let mut file = tokio::fs::File::create(&target).await.map_err(|err| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create uploaded file `{final_name}`: {err}"),
            )
        })?;
        let mut size: u64 = 0;
        let mut field = field;
        loop {
            let chunk = match field.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(err) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&target).await;
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("failed to read uploaded file `{final_name}`: {err}"),
                    ));
                }
            };
            if let Err(err) = file.write_all(&chunk).await {
                drop(file);
                let _ = tokio::fs::remove_file(&target).await;
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to save uploaded file `{final_name}`: {err}"),
                ));
            }
            size = size.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        }
        if let Err(err) = file.flush().await {
            drop(file);
            let _ = tokio::fs::remove_file(&target).await;
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to flush uploaded file `{final_name}`: {err}"),
            ));
        }
        let item = UploadedFileItem {
            name: final_name.clone(),
            relative_path: format!("uploads/{final_name}"),
            size,
            mime,
            uploaded_at_ms: now_unix_ms(),
        };
        saved.push(item);
    }

    if saved.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "no files uploaded".to_owned()));
    }

    rt.update_snapshot(|s| {
        s.uploads.extend(saved.clone());
    });
    let summary = saved
        .iter()
        .map(|f| format!("{} ({})", f.relative_path, format_bytes_human(f.size)))
        .collect::<Vec<_>>()
        .join(", ");
    push_audit(&rt, "FilesUploaded", summary);
    tracing::info!(session_id = %id, count = saved.len(), "saved uploaded workspace files");
    Ok(Json(saved))
}
