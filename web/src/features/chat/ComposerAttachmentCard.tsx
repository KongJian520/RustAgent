import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Progress } from "@base-ui/react/progress";
import {
  AlertCircle,
  Check,
  File as FileIcon,
  RotateCw,
  X,
} from "lucide-react";
import {
  formatFileSize,
  type PendingAttachment,
} from "./attachments";

interface ComposerAttachmentCardProps {
  attachment: PendingAttachment;
  disabled?: boolean;
  onRemove: (attachmentId: string) => void;
  onRetry?: (attachmentId: string) => void;
}

/**
 * Compact composer attachment chip with live upload progress, retry, and cancel/remove.
 * Inspired by assistant-ui composer-attachments using Base UI Progress & Button primitives.
 */
export function ComposerAttachmentCard({
  attachment,
  disabled = false,
  onRemove,
  onRetry,
}: ComposerAttachmentCardProps) {
  const { t } = useTranslation();
  const isUploading = attachment.status === "uploading";
  const isUploaded = attachment.status === "uploaded";
  const isError = attachment.status === "error";

  const tooltip = isUploaded && attachment.uploaded
    ? `${attachment.uploaded.relative_path} (${formatFileSize(attachment.uploaded.size_bytes)})`
    : isError && attachment.error
      ? `${attachment.name} — ${attachment.error}`
      : `${attachment.name} (${formatFileSize(attachment.sizeBytes)})`;

  return (
    <div
      title={tooltip}
      className="relative flex max-w-[260px] items-center gap-2 overflow-hidden rounded-xl border py-1.5 pl-1.5 pr-2 transition-colors"
      style={{
        borderColor: isError
          ? "color-mix(in srgb, var(--status-error) 55%, transparent)"
          : "var(--border-hairline)",
        background: "var(--bg-subtle)",
        color: "var(--text-primary)",
      }}
    >
      {/* Thumbnail or file icon tile */}
      {attachment.previewUrl ? (
        <div
          className="relative h-8 w-8 shrink-0 overflow-hidden rounded-lg border"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-canvas)",
          }}
        >
          <img
            src={attachment.previewUrl}
            alt={attachment.name}
            className="h-full w-full object-cover"
          />
        </div>
      ) : (
        <div
          className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-canvas)",
            color: isError ? "var(--status-error)" : "var(--text-secondary)",
          }}
        >
          {isError ? (
            <AlertCircle className="h-4 w-4" />
          ) : (
            <FileIcon className="h-4 w-4" />
          )}
        </div>
      )}

      {/* Name + compact status subtitle */}
      <div className="min-w-0 flex-1">
        <div className="truncate font-mono text-[11.5px] font-medium leading-tight">
          {attachment.name}
        </div>
        <div
          className="mt-0.5 flex items-center gap-1 truncate text-[10.5px] leading-tight"
          style={{
            color: isError ? "var(--status-error)" : "var(--text-muted)",
          }}
        >
          {isUploading && (
            <span>
              {formatFileSize(attachment.sizeBytes)} · {attachment.progress}%
            </span>
          )}
          {isUploaded && (
            <>
              <Check
                className="h-3 w-3 shrink-0"
                style={{ color: "var(--status-run)" }}
              />
              <span className="truncate">
                {formatFileSize(attachment.sizeBytes)} · {t("attachmentUploaded")}
              </span>
            </>
          )}
          {attachment.status === "queued" && (
            <span className="truncate">
              {formatFileSize(attachment.sizeBytes)} · {t("attachmentQueued")}
            </span>
          )}
          {isError && (
            <span className="truncate">
              {attachment.error || t("attachmentUploadFailed")}
            </span>
          )}
        </div>
      </div>

      {/* Actions: retry (on error) + cancel/remove */}
      <div className="flex shrink-0 items-center gap-0.5">
        {isError && onRetry && (
          <Button
            type="button"
            disabled={disabled}
            onClick={() => onRetry(attachment.id)}
            aria-label={t("retryAttachment", { name: attachment.name })}
            title={t("retryAttachment", { name: attachment.name })}
            className="flex h-5 w-5 items-center justify-center rounded-md text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
          >
            <RotateCw className="h-3 w-3" />
          </Button>
        )}
        <Button
          type="button"
          disabled={disabled && !isUploading}
          onClick={() => onRemove(attachment.id)}
          aria-label={t("removeAttachment", { name: attachment.name })}
          title={
            isUploading
              ? t("cancelUpload", { name: attachment.name })
              : t("removeAttachment", { name: attachment.name })
          }
          className="flex h-5 w-5 items-center justify-center rounded-md text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
        >
          <X className="h-3 w-3" />
        </Button>
      </div>

      {/* Bottom edge upload progress bar */}
      {isUploading && (
        <Progress.Root
          value={attachment.progress}
          max={100}
          aria-label={attachment.name}
          className="pointer-events-none absolute inset-x-0 bottom-0 h-[2.5px]"
        >
          <Progress.Track
            className="h-full w-full overflow-hidden"
            style={{ background: "var(--border-hairline)" }}
          >
            <Progress.Indicator
              className="h-full transition-[width] duration-150 ease-out"
              style={{
                width: `${attachment.progress}%`,
                background: "var(--accent-warm)",
              }}
            />
          </Progress.Track>
        </Progress.Root>
      )}
    </div>
  );
}
