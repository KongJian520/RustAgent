//! Streaming multipart file upload into a session's `<workspace>/uploads/` directory.

use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Multipart, Path as AxumPath, State};
use axum::http::StatusCode;
use harness_core::SessionId;
use harness_core::sessions::SessionRuntimeError;
use serde::Serialize;
use tokio::fs::{self, File, OpenOptions};
use tokio::io::AsyncWriteExt as _;
use ts_rs::TS;

use crate::api::ApiError;
use crate::state::AppState;

/// Directory inside each session workspace where uploaded files are stored.
pub(crate) const UPLOADS_DIR_NAME: &str = "uploads";
/// Safety cap for a single multipart upload request (256 MiB).
pub(crate) const SESSION_FILE_UPLOAD_LIMIT_BYTES: usize = 256 * 1024 * 1024;
const MAX_FILENAME_LEN: usize = 180;
const MAX_DEDUP_ATTEMPTS: usize = 10_000;

/// Metadata for one file saved into a session workspace.
#[derive(Debug, Serialize, TS)]
pub(crate) struct UploadedFileResponse {
    /// Final saved filename inside `uploads/`.
    pub(crate) name: String,
    /// Workspace-relative POSIX-style path (e.g. `uploads/report.pdf`).
    pub(crate) relative_path: String,
    /// File size in bytes.
    #[ts(type = "number")]
    pub(crate) size_bytes: u64,
    /// Best-effort MIME type reported by the client or inferred from extension.
    pub(crate) mime_type: String,
}

/// Response body for `POST /api/sessions/{id}/files`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct UploadSessionFilesResponse {
    /// Files saved into the session workspace in upload order.
    pub(crate) files: Vec<UploadedFileResponse>,
}

/// Streams one or more multipart files into `<session_workspace>/uploads/`.
pub(super) async fn upload_session_files(
    State(state): State<AppState>,
    path: Result<AxumPath<String>, PathRejection>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<UploadSessionFilesResponse>), ApiError> {
    let session_id = ApiError::parse_session_path(path)?;
    let session = state
        .sessions
        .load_session(&session_id)
        .await?
        .ok_or(SessionRuntimeError::NotFound(session_id))?;

    let uploads_dir = session.summary.workspace_root.join(UPLOADS_DIR_NAME);
    fs::create_dir_all(&uploads_dir).await.map_err(|error| {
        ApiError::Internal(format!(
            "failed to create uploads directory `{}`: {error}",
            uploads_dir.display()
        ))
    })?;

    let mut uploaded = Vec::new();
    let mut total_bytes: u64 = 0;

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|error| ApiError::BadRequest(format!("invalid multipart upload: {error}")))?
    {
        let raw_name = field
            .file_name()
            .map(ToOwned::to_owned)
            .or_else(|| field.name().map(ToOwned::to_owned))
            .unwrap_or_else(|| "upload.bin".to_owned());
        let client_mime = field
            .content_type()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);

        let sanitized = sanitize_upload_filename(&raw_name);
        let (final_name, final_path, mut file) =
            create_unique_upload_file(&uploads_dir, &sanitized).await?;

        let mut file_bytes: u64 = 0;
        let write_result: Result<(), ApiError> = async {
            while let Some(chunk) = field.chunk().await.map_err(|error| {
                ApiError::BadRequest(format!("failed to read upload stream: {error}"))
            })? {
                let chunk_len = chunk.len() as u64;
                if total_bytes.saturating_add(chunk_len) > SESSION_FILE_UPLOAD_LIMIT_BYTES as u64 {
                    return Err(ApiError::BadRequest(format!(
                        "upload exceeds the {SESSION_FILE_UPLOAD_LIMIT_BYTES}-byte limit"
                    )));
                }
                file.write_all(&chunk).await.map_err(|error| {
                    ApiError::Internal(format!(
                        "failed to write uploaded file `{}`: {error}",
                        final_path.display()
                    ))
                })?;
                file_bytes = file_bytes.saturating_add(chunk_len);
                total_bytes = total_bytes.saturating_add(chunk_len);
            }
            file.flush().await.map_err(|error| {
                ApiError::Internal(format!(
                    "failed to flush uploaded file `{}`: {error}",
                    final_path.display()
                ))
            })?;
            Ok(())
        }
        .await;

        if let Err(error) = write_result {
            drop(file);
            let _ = fs::remove_file(&final_path).await;
            return Err(error);
        }

        let mime_type = resolve_mime_type(&final_name, client_mime.as_deref());
        uploaded.push(UploadedFileResponse {
            relative_path: format!("{UPLOADS_DIR_NAME}/{final_name}"),
            name: final_name,
            size_bytes: file_bytes,
            mime_type,
        });
    }

    if uploaded.is_empty() {
        return Err(ApiError::BadRequest(
            "multipart body must include at least one file".to_owned(),
        ));
    }

    Ok((
        StatusCode::CREATED,
        Json(UploadSessionFilesResponse { files: uploaded }),
    ))
}

/// Removes a previously uploaded file from `<session_workspace>/uploads/`.
///
/// Rejects path traversal or multi-segment names; deleting an already-absent
/// file succeeds idempotently with `204 No Content`.
pub(super) async fn delete_session_file(
    State(state): State<AppState>,
    path: Result<AxumPath<(String, String)>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let AxumPath((raw_session_id, raw_name)) = path?;
    let session_id =
        SessionId::new(raw_session_id).map_err(|error| ApiError::BadRequest(error.to_string()))?;
    if !is_safe_upload_segment(&raw_name) {
        return Err(ApiError::BadRequest("invalid uploaded filename".to_owned()));
    }
    let session = state
        .sessions
        .load_session(&session_id)
        .await?
        .ok_or(SessionRuntimeError::NotFound(session_id))?;

    let target = session
        .summary
        .workspace_root
        .join(UPLOADS_DIR_NAME)
        .join(&raw_name);
    match fs::remove_file(&target).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(StatusCode::NO_CONTENT),
        Err(error) => Err(ApiError::Internal(format!(
            "failed to remove uploaded file `{}`: {error}",
            target.display()
        ))),
    }
}

fn is_safe_upload_segment(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    !name.contains('/') && !name.contains('\\') && !name.contains('\0')
}

/// Resolves the best-effort MIME type for an uploaded file.
fn resolve_mime_type(filename: &str, client_mime: Option<&str>) -> String {
    if let Some(mime) = client_mime
        && mime != "application/octet-stream"
    {
        return mime.to_owned();
    }
    mime_guess::from_path(filename)
        .first_or_octet_stream()
        .essence_str()
        .to_owned()
}

/// Sanitizes an untrusted client filename into a safe single-segment filename.
fn sanitize_upload_filename(raw: &str) -> String {
    // Take only the last path segment across both POSIX and Windows separators.
    let segment = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();

    let mut cleaned: String = segment
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();

    // Trim leading/trailing dots and spaces so Windows never strips them or treats
    // `.` / `..` as traversal.
    cleaned = cleaned.trim_matches(|ch| ch == '.' || ch == ' ').to_owned();
    if cleaned.is_empty() {
        return "upload.bin".to_owned();
    }

    // Truncate long names while preserving extension when possible.
    if cleaned.chars().count() > MAX_FILENAME_LEN {
        let (stem, ext) = split_stem_ext(&cleaned);
        let max_stem = MAX_FILENAME_LEN.saturating_sub(ext.chars().count());
        let short_stem: String = stem.chars().take(max_stem.max(1)).collect();
        cleaned = format!("{short_stem}{ext}");
    }

    // Guard Windows reserved device names (`CON`, `NUL`, `COM1`, etc.).
    let (stem, ext) = split_stem_ext(&cleaned);
    if is_windows_reserved_name(stem) {
        cleaned = format!("_{stem}{ext}");
    }

    cleaned
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

fn is_windows_reserved_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

async fn create_unique_upload_file(
    uploads_dir: &Path,
    sanitized_name: &str,
) -> Result<(String, PathBuf, File), ApiError> {
    let (stem, ext) = split_stem_ext(sanitized_name);
    for attempt in 0..MAX_DEDUP_ATTEMPTS {
        let candidate_name = if attempt == 0 {
            sanitized_name.to_owned()
        } else {
            format!("{stem} ({attempt}){ext}")
        };
        let candidate_path = uploads_dir.join(&candidate_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate_path)
            .await
        {
            Ok(file) => return Ok((candidate_name, candidate_path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(ApiError::Internal(format!(
                    "failed to create upload file `{}`: {error}",
                    candidate_path.display()
                )));
            }
        }
    }
    Err(ApiError::Internal(format!(
        "failed to allocate unique filename for `{sanitized_name}`"
    )))
}

#[cfg(test)]
mod tests {
    use super::{is_safe_upload_segment, sanitize_upload_filename};

    #[test]
    fn sanitize_upload_filename_strips_traversal_and_reserved_names() {
        assert_eq!(sanitize_upload_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_upload_filename(r"C:\Users\demo\easytier-cli.exe"),
            "easytier-cli.exe"
        );
        assert_eq!(sanitize_upload_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_upload_filename("..."), "upload.bin");
        assert_eq!(sanitize_upload_filename("bad:name*?.bin"), "bad_name__.bin");
    }

    #[test]
    fn is_safe_upload_segment_rejects_traversal_and_separators() {
        assert!(is_safe_upload_segment("easytier-cli.exe"));
        assert!(is_safe_upload_segment("report (1).pdf"));
        assert!(!is_safe_upload_segment(""));
        assert!(!is_safe_upload_segment("."));
        assert!(!is_safe_upload_segment(".."));
        assert!(!is_safe_upload_segment("../secret.txt"));
        assert!(!is_safe_upload_segment(r"sub\file.bin"));
    }
}
