import type { UploadedFileResponse } from "../../api/types";

export type AttachmentStatus = "queued" | "uploading" | "uploaded" | "error";

/** Client-local file tracked through upload into the session workspace. */
export interface PendingAttachment {
  id: string;
  file: File;
  name: string;
  sizeBytes: number;
  mimeType: string;
  /** Object URL for image thumbnails; revoked when removed or cleared. */
  previewUrl?: string;
  status: AttachmentStatus;
  /** Upload progress percentage in [0, 100]. */
  progress: number;
  /** Backend metadata populated once saved under `<workspace>/uploads/`. */
  uploaded?: UploadedFileResponse;
  /** Error message when `status === "error"`. */
  error?: string;
}

let nextAttachmentId = 0;

function generateAttachmentId(): string {
  nextAttachmentId += 1;
  return `att-${Date.now().toString(36)}-${nextAttachmentId}`;
}

export function createPendingAttachment(
  file: File,
  initialStatus: AttachmentStatus = "queued",
): PendingAttachment {
  const mimeType = file.type || "application/octet-stream";
  const isPreviewableImage =
    mimeType.startsWith("image/") &&
    typeof URL !== "undefined" &&
    typeof URL.createObjectURL === "function";
  return {
    id: generateAttachmentId(),
    file,
    name: file.name || "upload.bin",
    sizeBytes: file.size,
    mimeType,
    previewUrl: isPreviewableImage ? URL.createObjectURL(file) : undefined,
    status: initialStatus,
    progress: 0,
  };
}

export function revokeAttachmentPreview(attachment: PendingAttachment): void {
  if (
    attachment.previewUrl &&
    typeof URL !== "undefined" &&
    typeof URL.revokeObjectURL === "function"
  ) {
    URL.revokeObjectURL(attachment.previewUrl);
  }
}

export function formatFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

/**
 * Formats uploaded workspace files into a compact, tool-ready reference block
 * appended to the user message so the agent knows exact workspace paths.
 */
export function formatUploadedFilesPrompt(
  uploaded: readonly UploadedFileResponse[],
  userText: string,
): string {
  const trimmed = userText.trim();
  if (uploaded.length === 0) return trimmed;
  const lines = uploaded.map((file) => {
    const size = formatFileSize(file.size_bytes);
    const isImage = file.mime_type.toLowerCase().startsWith("image/");
    const hint = isImage ? " — use `read_image` to inspect" : "";
    return `- \`${file.relative_path}\` (${size}, ${file.mime_type}${hint})`;
  });
  const block = `[Uploaded files in workspace]\n${lines.join("\n")}`;
  return trimmed.length > 0 ? `${trimmed}\n\n${block}` : block;
}
