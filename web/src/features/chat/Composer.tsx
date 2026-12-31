import {
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Form } from "@base-ui/react/form";
import {
  ArrowUp,
  File as FileIcon,
  Loader2,
  Paperclip,
  Square,
  X,
} from "lucide-react";
import type {
  PresetInfo,
  ProviderResponse,
  TokenUsage,
} from "../../api/types";
import {
  formatFileSize,
  type PendingAttachment,
} from "./attachments";
import { parseComposerCommand } from "./commands";
import { ContextMeter } from "./ContextMeter";
import { ModelSelector } from "./ModelSelector";
import { PresetSelector } from "./PresetSelector";

interface ComposerProps {
  providers: ProviderResponse[];
  presets: PresetInfo[];
  selectedProviderId: string;
  selectedModelId: string;
  selectedPresetId: string;
  workspaceRoot: string;
  systemPromptOverride: string;
  draft: string;
  disabled: boolean;
  sending: boolean;
  compacting: boolean;
  isRunning: boolean;
  stopping: boolean;
  showContextMeter: boolean;
  showPresetSelector: boolean;
  contextUsedTokens: number | null;
  contextWindow: number | null;
  lastCallUsage: TokenUsage | null;
  sessionTotalUsage: TokenUsage;
  pendingFiles: PendingAttachment[];
  onDraftChange: (value: string) => void;
  onAttachFiles: (files: File[]) => void;
  onRemoveFile: (attachmentId: string) => void;
  onSelectModel: (providerId: string, modelId: string) => void;
  onSelectPreset: (presetId: string) => void;
  onWorkspaceRootChange: (value: string) => void;
  onSystemPromptOverrideChange: (value: string) => void;
  onOpenSettings: () => void;
  onSend: (content: string, files: PendingAttachment[]) => Promise<void>;
  onCompact: (() => Promise<void>) | null;
  onStop: () => void;
}

export function Composer({
  providers,
  presets,
  selectedProviderId,
  selectedModelId,
  selectedPresetId,
  workspaceRoot,
  systemPromptOverride,
  draft,
  disabled,
  sending,
  compacting,
  isRunning,
  stopping,
  showContextMeter,
  showPresetSelector,
  contextUsedTokens,
  contextWindow,
  lastCallUsage,
  sessionTotalUsage,
  pendingFiles,
  onDraftChange,
  onAttachFiles,
  onRemoveFile,
  onSelectModel,
  onSelectPreset,
  onWorkspaceRootChange,
  onSystemPromptOverrideChange,
  onOpenSettings,
  onSend,
  onCompact,
  onStop,
}: ComposerProps) {
  const { t } = useTranslation();
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [draggingFiles, setDraggingFiles] = useState(false);

  const hasModel = Boolean(selectedProviderId && selectedModelId);
  const inputDisabled = disabled || sending || compacting;

  useEffect(() => {
    void draft;
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 180)}px`;
  }, [draft]);

  const submit = async () => {
    const content = draft.trim();
    if ((!content && pendingFiles.length === 0) || inputDisabled) return;
    // `/compact` is only a command when no files are attached.
    if (
      pendingFiles.length === 0 &&
      parseComposerCommand(content) === "compact" &&
      onCompact
    ) {
      await onCompact();
      return;
    }
    if (!hasModel) return;
    await onSend(content, pendingFiles);
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void submit();
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      event.keyCode !== 229 &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      void submit();
    }
  };

  const handleFileInputChange = (event: ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(event.target.files ?? []);
    // Reset so picking the same file again still fires `change`.
    event.target.value = "";
    if (files.length > 0) {
      onAttachFiles(files);
    }
  };

  const handlePaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const clipboard = event.clipboardData;
    if (!clipboard) return;
    const files: File[] = [];
    for (const item of Array.from(clipboard.items ?? [])) {
      if (item.kind === "file") {
        const file = item.getAsFile();
        if (file) files.push(file);
      }
    }
    if (files.length === 0) {
      for (const file of Array.from(clipboard.files ?? [])) {
        files.push(file);
      }
    }
    if (files.length > 0) {
      event.preventDefault();
      onAttachFiles(files);
    }
  };

  const handleDragOver = (event: DragEvent<HTMLFormElement>) => {
    if (inputDisabled) return;
    if (Array.from(event.dataTransfer.types).includes("Files")) {
      event.preventDefault();
      if (!draggingFiles) setDraggingFiles(true);
    }
  };

  const handleDragLeave = (event: DragEvent<HTMLFormElement>) => {
    if (event.currentTarget.contains(event.relatedTarget as Node | null)) {
      return;
    }
    setDraggingFiles(false);
  };

  const handleDrop = (event: DragEvent<HTMLFormElement>) => {
    setDraggingFiles(false);
    if (inputDisabled) return;
    const files = Array.from(event.dataTransfer.files ?? []);
    if (files.length > 0) {
      event.preventDefault();
      onAttachFiles(files);
    }
  };

  const isCompactCommand =
    parseComposerCommand(draft) === "compact" && onCompact !== null;
  const canSend =
    !inputDisabled &&
    (draft.trim().length > 0 || pendingFiles.length > 0) &&
    (hasModel || (isCompactCommand && pendingFiles.length === 0));

  return (
    <div className="w-full shrink-0 px-5 pb-5 pt-2">
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        tabIndex={-1}
        aria-hidden="true"
        onChange={handleFileInputChange}
      />
      <Form
        onSubmit={handleSubmit}
        onDragOver={handleDragOver}
        onDragLeave={handleDragLeave}
        onDrop={handleDrop}
        className="v1-composer chat-width-col flex flex-col gap-2 px-3.5 pb-2.5 pt-3 transition-colors"
        style={
          draggingFiles
            ? { borderColor: "var(--accent-warm)" }
            : undefined
        }
      >
        {pendingFiles.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 px-1.5 pb-1">
            {pendingFiles.map((attachment) =>
              attachment.previewUrl ? (
                <div
                  key={attachment.id}
                  title={`${attachment.name} (${formatFileSize(attachment.sizeBytes)})`}
                  className="relative h-14 w-14 overflow-hidden rounded-lg border"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-subtle)",
                  }}
                >
                  <img
                    src={attachment.previewUrl}
                    alt={attachment.name}
                    className="h-full w-full object-cover"
                  />
                  <Button
                    type="button"
                    disabled={inputDisabled}
                    onClick={() => onRemoveFile(attachment.id)}
                    aria-label={t("removeAttachment", {
                      name: attachment.name,
                    })}
                    className="absolute right-1 top-1 flex h-5 w-5 items-center justify-center rounded-full bg-black/60 text-white transition-colors hover:bg-black/80 disabled:opacity-40"
                  >
                    <X className="h-3 w-3" />
                  </Button>
                </div>
              ) : (
                <div
                  key={attachment.id}
                  title={attachment.name}
                  className="flex max-w-[240px] items-center gap-2 rounded-lg border px-2.5 py-1.5 text-[12px]"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-subtle)",
                    color: "var(--text-primary)",
                  }}
                >
                  <FileIcon
                    className="h-3.5 w-3.5 shrink-0"
                    style={{ color: "var(--text-muted)" }}
                  />
                  <span className="min-w-0 flex-1 truncate font-mono text-[11.5px]">
                    {attachment.name}
                  </span>
                  <span
                    className="shrink-0 text-[11px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {formatFileSize(attachment.sizeBytes)}
                  </span>
                  <Button
                    type="button"
                    disabled={inputDisabled}
                    onClick={() => onRemoveFile(attachment.id)}
                    aria-label={t("removeAttachment", {
                      name: attachment.name,
                    })}
                    className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
                  >
                    <X className="h-3 w-3" />
                  </Button>
                </div>
              ),
            )}
          </div>
        )}
        <textarea
          ref={textareaRef}
          rows={1}
          value={draft}
          disabled={inputDisabled}
          aria-label={t("messageInputAria")}
          onChange={(e) => onDraftChange(e.target.value)}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
          placeholder={
            hasModel
              ? onCompact
                ? t("messagePlaceholderCompact")
                : t("messagePlaceholder")
              : t("configureModelHint")
          }
          className="thin-scroll max-h-44 min-h-[28px] w-full resize-none bg-transparent px-1.5 text-[14.5px] leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] outline-none disabled:opacity-50"
        />

        {/* V1 Pill-Free Bottom Toolbar */}
        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <div className="flex min-w-0 items-center gap-1">
            <Button
              type="button"
              onClick={() => fileInputRef.current?.click()}
              disabled={inputDisabled}
              aria-label={t("attachImages")}
              title={t("attachImages")}
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{ color: "var(--text-secondary)" }}
            >
              <Paperclip className="h-4 w-4" />
            </Button>
            {showContextMeter && (
              <ContextMeter
                usedTokens={contextUsedTokens}
                contextWindow={contextWindow}
                lastCallUsage={lastCallUsage}
                sessionTotalUsage={sessionTotalUsage}
              />
            )}
            {showPresetSelector && (
              <PresetSelector
                presets={presets}
                selectedPresetId={selectedPresetId}
                workspaceRoot={workspaceRoot}
                systemPromptOverride={systemPromptOverride}
                disabled={inputDisabled}
                onSelect={onSelectPreset}
                onWorkspaceRootChange={onWorkspaceRootChange}
                onSystemPromptOverrideChange={onSystemPromptOverrideChange}
              />
            )}
          </div>
          <div className="ml-auto flex min-w-0 max-w-full items-center gap-1.5">
            <ModelSelector
              providers={providers}
              selectedProviderId={selectedProviderId}
              selectedModelId={selectedModelId}
              onSelect={onSelectModel}
              onOpenSettings={onOpenSettings}
            />

            {isRunning && (
              <Button
                type="button"
                onClick={onStop}
                disabled={stopping}
                aria-label={stopping ? t("stopping") : t("stop")}
                className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-white transition-transform active:scale-95 disabled:opacity-50"
                style={{ background: "var(--status-error)" }}
              >
                <Square className="h-3 w-3 fill-current" />
              </Button>
            )}

            <Button
              type="submit"
              disabled={!canSend}
              aria-label={
                compacting ? t("compacting") : sending ? t("sending") : t("send")
              }
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full transition-all active:scale-95 disabled:opacity-35"
              style={{
                background: "var(--accent-solid)",
                color: "var(--accent-solid-text)",
              }}
            >
              {compacting ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <ArrowUp className="h-4 w-4" />
              )}
            </Button>
          </div>
        </div>
      </Form>
    </div>
  );
}
