import {
  useEffect,
  useMemo,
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
import { AnimatePresence, motion } from "motion/react";
import {
  ArrowUp,
  BookOpen,
  Loader2,
  Paperclip,
  Square,
  Terminal,
} from "lucide-react";
import type {
  PresetInfo,
  ProviderResponse,
  SkillInfo,
  TokenUsage,
} from "../../api/types";
import type { PendingAttachment } from "./attachments";
import {
  applySlashMenuSelection,
  COMPACT_COMMAND,
  extractActiveSlashQuery,
  filterSlashMenuItems,
  parseComposerCommand,
  TODOS_COMMAND,
  type SlashMenuItem,
} from "./commands";
import { ComposerAttachmentCard } from "./ComposerAttachmentCard";
import { ContextMeter } from "./ContextMeter";
import { ModelSelector } from "./ModelSelector";
import { PresetSelector } from "./PresetSelector";
import type { ReasoningEffortChoice } from "./ReasoningEffortSelector";

interface ComposerProps {
  providers: ProviderResponse[];
  presets: PresetInfo[];
  skills?: SkillInfo[];
  selectedProviderId: string;
  selectedModelId: string;
  selectedPresetId: string;
  reasoningEffort: ReasoningEffortChoice;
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
  onRetryFile?: (attachmentId: string) => void;
  onSelectModel: (providerId: string, modelId: string) => void;
  onSelectPreset: (presetId: string) => void;
  onReasoningEffortChange: (effort: ReasoningEffortChoice) => void;
  onWorkspaceRootChange: (value: string) => void;
  onSystemPromptOverrideChange: (value: string) => void;
  onOpenSettings: () => void;
  onSend: (content: string, files: PendingAttachment[]) => Promise<void>;
  onCompact: (() => Promise<void>) | null;
  onToggleTodos?: (() => void) | null;
  onStop: () => void;
}

export function Composer({
  providers,
  presets,
  skills = [],
  selectedProviderId,
  selectedModelId,
  selectedPresetId,
  reasoningEffort,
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
  onRetryFile,
  onSelectModel,
  onSelectPreset,
  onReasoningEffortChange,
  onWorkspaceRootChange,
  onSystemPromptOverrideChange,
  onOpenSettings,
  onSend,
  onCompact,
  onToggleTodos,
  onStop,
}: ComposerProps) {
  const { t } = useTranslation();
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [draggingFiles, setDraggingFiles] = useState(false);
  const [caretPos, setCaretPos] = useState(0);
  const [slashDismissedAt, setSlashDismissedAt] = useState<string | null>(null);
  const [slashIndex, setSlashIndex] = useState(0);

  const hasModel = Boolean(selectedProviderId && selectedModelId);
  const inputDisabled = disabled || sending || compacting;

  const slashItems = useMemo<SlashMenuItem[]>(() => {
    const list: SlashMenuItem[] = [];
    if (onCompact) {
      list.push({
        id: "cmd:compact",
        trigger: COMPACT_COMMAND,
        kind: "command",
        description: t("slashCompactDesc"),
      });
    }
    if (onToggleTodos) {
      list.push({
        id: "cmd:todos",
        trigger: TODOS_COMMAND,
        kind: "command",
        description: t("slashTodosDesc"),
      });
    }
    for (const skill of skills) {
      if (!skill.enabled) continue;
      list.push({
        id: `skill:${skill.name}`,
        trigger: `/${skill.name}`,
        kind: "skill",
        description: skill.description,
      });
    }
    return list;
  }, [onCompact, onToggleTodos, skills, t]);

  const activeSlashMatch = useMemo(() => {
    if (inputDisabled) return null;
    const match = extractActiveSlashQuery(draft, caretPos);
    if (!match) return null;
    if (slashDismissedAt === `${match.start}:${match.query}`) return null;
    return match;
  }, [caretPos, draft, inputDisabled, slashDismissedAt]);

  const filteredSlashItems = useMemo(
    () =>
      activeSlashMatch
        ? filterSlashMenuItems(slashItems, activeSlashMatch.query)
        : [],
    [activeSlashMatch, slashItems],
  );

  const slashMenuOpen =
    activeSlashMatch !== null && filteredSlashItems.length > 0;
  const clampedSlashIndex =
    filteredSlashItems.length > 0
      ? Math.min(slashIndex, filteredSlashItems.length - 1)
      : 0;

  const selectSlashItem = (item: SlashMenuItem) => {
    if (!activeSlashMatch) return;
    const { nextDraft, nextCaret } = applySlashMenuSelection(
      draft,
      activeSlashMatch,
      item,
    );
    onDraftChange(nextDraft);
    setCaretPos(nextCaret);
    setSlashDismissedAt(null);
    setSlashIndex(0);
    window.requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (!el) return;
      el.focus();
      el.setSelectionRange(nextCaret, nextCaret);
    });
  };

  useEffect(() => {
    void draft;
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 180)}px`;
  }, [draft]);

  const hasUploadingFiles = pendingFiles.some(
    (item) => item.status === "uploading",
  );
  const hasFailedFiles = pendingFiles.some((item) => item.status === "error");

  const submit = async () => {
    const content = draft.trim();
    if (
      (!content && pendingFiles.length === 0) ||
      inputDisabled ||
      hasUploadingFiles ||
      hasFailedFiles
    ) {
      return;
    }
    // Slash commands are only intercepted when no files are attached.
    if (pendingFiles.length === 0) {
      const cmd = parseComposerCommand(content);
      if (cmd === "compact" && onCompact) {
        await onCompact();
        return;
      }
      if (cmd === "todos" && onToggleTodos) {
        onDraftChange("");
        onToggleTodos();
        return;
      }
    }
    if (!hasModel) return;
    await onSend(content, pendingFiles);
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void submit();
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (slashMenuOpen && !event.nativeEvent.isComposing) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSlashIndex((prev) => (prev + 1) % filteredSlashItems.length);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        setSlashIndex(
          (prev) =>
            (prev - 1 + filteredSlashItems.length) % filteredSlashItems.length,
        );
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        if (activeSlashMatch) {
          setSlashDismissedAt(
            `${activeSlashMatch.start}:${activeSlashMatch.query}`,
          );
        }
        return;
      }
      if (
        (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) &&
        event.keyCode !== 229
      ) {
        const chosen = filteredSlashItems[clampedSlashIndex];
        if (chosen) {
          event.preventDefault();
          if (
            event.key === "Enter" &&
            chosen.kind === "command" &&
            draft.trim() === chosen.trigger
          ) {
            void submit();
            return;
          }
          selectSlashItem(chosen);
          return;
        }
      }
    }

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

  const parsedCmd = parseComposerCommand(draft);
  const isInterceptedCommand =
    (parsedCmd === "compact" && onCompact !== null) ||
    (parsedCmd === "todos" && Boolean(onToggleTodos));
  const canSend =
    !inputDisabled &&
    !hasUploadingFiles &&
    !hasFailedFiles &&
    (draft.trim().length > 0 || pendingFiles.length > 0) &&
    (hasModel || (isInterceptedCommand && pendingFiles.length === 0));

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
        className="v1-composer chat-width-col relative flex flex-col gap-2 px-3.5 pb-2.5 pt-3 transition-colors"
        style={
          draggingFiles
            ? { borderColor: "var(--accent-warm)" }
            : undefined
        }
      >
        <AnimatePresence>
          {slashMenuOpen && (
            <motion.div
              key="slash-menu"
              initial={{ opacity: 0, y: 6 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: 4 }}
              transition={{ duration: 0.14, ease: [0.22, 1, 0.36, 1] }}
              role="listbox"
              aria-label={t("slashMenuAria")}
              className="popover-surface thin-scroll absolute inset-x-0 bottom-full z-40 mb-2 max-h-[220px] overflow-y-auto rounded-xl p-1.5"
            >
              {filteredSlashItems.map((item, idx) => {
                const active = idx === clampedSlashIndex;
                return (
                  <button
                    key={item.id}
                    type="button"
                    role="option"
                    aria-selected={active}
                    onMouseEnter={() => setSlashIndex(idx)}
                    onMouseDown={(event) => {
                      event.preventDefault();
                      selectSlashItem(item);
                    }}
                    className="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left transition-colors"
                    style={{
                      background: active ? "var(--bg-hover)" : "transparent",
                    }}
                  >
                    {item.kind === "skill" ? (
                      <BookOpen
                        className="h-3.5 w-3.5 shrink-0"
                        style={{ color: "var(--accent-warm)" }}
                      />
                    ) : (
                      <Terminal
                        className="h-3.5 w-3.5 shrink-0"
                        style={{ color: "var(--text-muted)" }}
                      />
                    )}
                    <code
                      className="shrink-0 font-mono text-[12px] font-medium"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {item.trigger}
                    </code>
                    <span
                      className="min-w-0 flex-1 truncate text-[11.5px]"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {item.description}
                    </span>
                  </button>
                );
              })}
            </motion.div>
          )}
        </AnimatePresence>
        {pendingFiles.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 px-1.5 pb-1">
            {pendingFiles.map((attachment) => (
              <ComposerAttachmentCard
                key={attachment.id}
                attachment={attachment}
                disabled={inputDisabled}
                onRemove={onRemoveFile}
                onRetry={onRetryFile}
              />
            ))}
          </div>
        )}
        <textarea
          ref={textareaRef}
          rows={1}
          value={draft}
          disabled={inputDisabled}
          aria-label={t("messageInputAria")}
          onChange={(e) => {
            onDraftChange(e.target.value);
            setCaretPos(e.target.selectionStart ?? e.target.value.length);
            setSlashDismissedAt(null);
            setSlashIndex(0);
          }}
          onClick={(e) =>
            setCaretPos(
              e.currentTarget.selectionStart ?? e.currentTarget.value.length,
            )
          }
          onKeyUp={(e) =>
            setCaretPos(
              e.currentTarget.selectionStart ?? e.currentTarget.value.length,
            )
          }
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
              reasoningEffort={reasoningEffort}
              reasoningDisabled={inputDisabled}
              onSelect={onSelectModel}
              onReasoningEffortChange={onReasoningEffortChange}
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
