import {
  AttachmentPrimitive,
  AuiIf,
  ComposerPrimitive,
} from "@assistant-ui/react";
import { FileText, X } from "lucide-react";
import type { UploadedFileItem } from "../types/protocol";

export function formatFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function ComposerAttachmentsStrip({ className = "" }: { className?: string }) {
  return (
    <AuiIf condition={(s) => s.composer.attachments.length > 0}>
      <div className={`flex items-center gap-1.5 flex-wrap ${className}`}>
        <ComposerPrimitive.Attachments>
          {({ attachment }) => {
            const size =
              "file" in attachment && attachment.file instanceof File
                ? attachment.file.size
                : undefined;
            return (
              <AttachmentPrimitive.Root
                key={attachment.id}
                className="inline-flex items-center gap-1.5 pl-2 pr-1 py-1 rounded-lg border text-[11.5px] max-w-[240px]"
                style={{
                  background: "var(--bg-subtle)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-primary)",
                }}
              >
                <FileText
                  className="w-3.5 h-3.5 shrink-0"
                  style={{ color: "var(--text-muted)" }}
                />
                <span className="truncate font-medium" title={attachment.name}>
                  <AttachmentPrimitive.Name />
                </span>
                {typeof size === "number" && (
                  <span
                    className="font-mono text-[10px] shrink-0"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {formatFileSize(size)}
                  </span>
                )}
                <AttachmentPrimitive.Remove
                  className="w-4 h-4 rounded flex items-center justify-center shrink-0 transition-colors hover:bg-black/10"
                  style={{ color: "var(--text-muted)" }}
                  aria-label="移除附件"
                  title="移除附件"
                >
                  <X className="w-3 h-3" />
                </AttachmentPrimitive.Remove>
              </AttachmentPrimitive.Root>
            );
          }}
        </ComposerPrimitive.Attachments>
      </div>
    </AuiIf>
  );
}

export function MessageAttachmentList({
  attachments,
}: {
  attachments?: UploadedFileItem[];
}) {
  if (!attachments || attachments.length === 0) return null;
  return (
    <div className="flex items-center gap-1.5 flex-wrap mt-2">
      {attachments.map((file) => (
        <span
          key={`${file.relativePath}-${file.uploadedAtMs}`}
          className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border text-[11.5px] max-w-[260px]"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-hairline)",
            color: "var(--text-secondary)",
          }}
          title={`已存入工作区：${file.relativePath}`}
        >
          <FileText
            className="w-3.5 h-3.5 shrink-0"
            style={{ color: "var(--text-muted)" }}
          />
          <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
            {file.name}
          </span>
          <span
            className="font-mono text-[10px] shrink-0"
            style={{ color: "var(--text-muted)" }}
          >
            {formatFileSize(file.size)}
          </span>
        </span>
      ))}
    </div>
  );
}
