import { useEffect, useRef, type FormEvent, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Form } from "@base-ui/react/form";
import { ArrowUp, Loader2, Square } from "lucide-react";
import type {
  PresetInfo,
  ProviderResponse,
  TokenUsage,
} from "../../api/types";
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
  onDraftChange: (value: string) => void;
  onSelectModel: (providerId: string, modelId: string) => void;
  onSelectPreset: (presetId: string) => void;
  onOpenSettings: () => void;
  onSend: (content: string) => Promise<void>;
  onCompact: (() => Promise<void>) | null;
  onStop: () => void;
}

export function Composer({
  providers,
  presets,
  selectedProviderId,
  selectedModelId,
  selectedPresetId,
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
  onDraftChange,
  onSelectModel,
  onSelectPreset,
  onOpenSettings,
  onSend,
  onCompact,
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
    if (!content || disabled || sending || compacting) return;
    if (parseComposerCommand(content) === "compact" && onCompact) {
      await onCompact();
      return;
    }
    if (!hasModel) return;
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

  const isCompactCommand =
    parseComposerCommand(draft) === "compact" && onCompact !== null;
  const canSend =
    !disabled &&
    !sending &&
    !compacting &&
    draft.trim().length > 0 &&
    (hasModel || isCompactCommand);

  return (
    <div className="w-full shrink-0 px-5 pb-5 pt-2">
      <Form
        onSubmit={handleSubmit}
        className="v1-composer chat-width-col flex flex-col gap-2 px-3.5 pb-2.5 pt-3"
      >
        <textarea
          ref={textareaRef}
          rows={1}
          value={draft}
          disabled={disabled || sending || compacting}
          onChange={(e) => onDraftChange(e.target.value)}
          onKeyDown={handleKeyDown}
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
            {showPresetSelector && (
              <PresetSelector
                presets={presets}
                selectedPresetId={selectedPresetId}
                disabled={disabled || sending || compacting}
                onSelect={onSelectPreset}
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
              <Button
                type="button"
                onClick={onStop}
                disabled={stopping}
                aria-label={stopping ? t("stopping") : t("stop")}
                className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-white transition-transform active:scale-95 disabled:opacity-50"
                style={{ background: "#dc2626" }}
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
