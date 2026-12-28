import { useEffect, useRef, type FormEvent, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { ArrowUp, Square } from "lucide-react";
import type { ProviderResponse, TokenUsage } from "../../api/types";
import { ContextMeter } from "./ContextMeter";
import { ModelSelector } from "./ModelSelector";

interface ComposerProps {
  providers: ProviderResponse[];
  selectedProviderId: string;
  selectedModelId: string;
  draft: string;
  disabled: boolean;
  sending: boolean;
  isRunning: boolean;
  stopping: boolean;
  showContextMeter: boolean;
  contextUsedTokens: number | null;
  contextWindow: number | null;
  lastCallUsage: TokenUsage | null;
  sessionTotalUsage: TokenUsage;
  onDraftChange: (value: string) => void;
  onSelectModel: (providerId: string, modelId: string) => void;
  onOpenSettings: () => void;
  onSend: (content: string) => Promise<void>;
  onStop: () => void;
}

export function Composer({
  providers,
  selectedProviderId,
  selectedModelId,
  draft,
  disabled,
  sending,
  isRunning,
  stopping,
  showContextMeter,
  contextUsedTokens,
  contextWindow,
  lastCallUsage,
  sessionTotalUsage,
  onDraftChange,
  onSelectModel,
  onOpenSettings,
  onSend,
  onStop,
}: ComposerProps) {
  const { t } = useTranslation();
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  const hasModel = Boolean(selectedProviderId && selectedModelId);

  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 180)}px`;
  }, [draft]);

  const submit = async () => {
    const content = draft.trim();
    if (!content || disabled || sending || !hasModel) return;
    await onSend(content);
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void submit();
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void submit();
    }
  };

  const canSend = !disabled && !sending && hasModel && draft.trim().length > 0;

  return (
    <div className="w-full shrink-0 px-5 pb-5 pt-2">
      <form
        onSubmit={handleSubmit}
        className="v1-composer mx-auto flex w-full max-w-[680px] flex-col gap-2 px-3.5 pb-2.5 pt-3"
      >
        <textarea
          ref={textareaRef}
          rows={1}
          value={draft}
          disabled={disabled || sending}
          onChange={(e) => onDraftChange(e.target.value)}
          onKeyDown={handleKeyDown}
          placeholder={
            hasModel ? t("messagePlaceholder") : t("configureModelHint")
          }
          className="thin-scroll max-h-44 min-h-[28px] w-full resize-none bg-transparent px-1.5 text-[14.5px] leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] outline-none disabled:opacity-50"
        />

        {/* V1 Pill-Free Bottom Toolbar */}
        <div className="flex items-center justify-between gap-2 pt-0.5">
          <div className="flex min-w-0 items-center gap-1">
            {showContextMeter && (
              <ContextMeter
                usedTokens={contextUsedTokens}
                contextWindow={contextWindow}
                lastCallUsage={lastCallUsage}
                sessionTotalUsage={sessionTotalUsage}
              />
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <ModelSelector
              providers={providers}
              selectedProviderId={selectedProviderId}
              selectedModelId={selectedModelId}
              onSelect={onSelectModel}
              onOpenSettings={onOpenSettings}
            />

            {isRunning && (
              <button
                type="button"
                onClick={onStop}
                disabled={stopping}
                aria-label={stopping ? t("stopping") : t("stop")}
                className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-white transition-transform active:scale-95 disabled:opacity-50"
                style={{ background: "#dc2626" }}
              >
                <Square className="h-3 w-3 fill-current" />
              </button>
            )}

            <button
              type="submit"
              disabled={!canSend}
              aria-label={sending ? t("sending") : t("send")}
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full transition-all active:scale-95 disabled:opacity-35"
              style={{
                background: "var(--accent-solid)",
                color: "var(--accent-solid-text)",
              }}
            >
              <ArrowUp className="h-4 w-4" />
            </button>
          </div>
        </div>
      </form>
    </div>
  );
}
