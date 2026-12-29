import { memo, useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { Collapsible } from "@base-ui/react/collapsible";
import { motion } from "motion/react";
import { Brain, ChevronDown } from "lucide-react";
import type { Message } from "../../api/types";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import type { AssistantTurnGroup } from "./groupMessages";
import { imageDataUrl } from "./images";
import { MessageActions } from "./MessageActions";
import { ToolCallStep } from "./ToolCallStep";

const ReasoningStep = memo(function ReasoningStep({ text }: { text: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  return (
    <Collapsible.Root
      className="timeline-step"
      data-open={open}
      open={open}
      onOpenChange={setOpen}
    >
      <span className="timeline-rail-top" aria-hidden="true" />
      <span className="timeline-rail-bottom" aria-hidden="true" />
      <span
        className="absolute left-[2.5px] top-[7px] h-[6px] w-[6px] rounded-full"
        style={{ background: "var(--text-muted)" }}
        aria-hidden="true"
      />
      <Collapsible.Trigger
        type="button"
        className="inline-flex items-center gap-1.5 rounded-md py-0.5 pr-1.5 text-[12px] font-medium transition-colors hover:text-[var(--text-primary)]"
        style={{ color: "var(--text-muted)" }}
      >
        <Brain className="h-3.5 w-3.5 shrink-0 opacity-80" />
        <span>{t("reasoning")}</span>
        <ChevronDown
          className="h-3 w-3 shrink-0 transition-transform duration-150"
          style={{ transform: open ? "rotate(180deg)" : "rotate(0deg)" }}
        />
      </Collapsible.Trigger>

      <Collapsible.Panel className="h-[var(--collapsible-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
        <div className="mt-1 py-0.5 pl-3">
          <MarkdownRenderer content={text} variant="compact" />
        </div>
      </Collapsible.Panel>
    </Collapsible.Root>
  );
});

export const UserMessageItem = memo(function UserMessageItem({
  message,
}: {
  message: Message;
}) {
  const { t } = useTranslation();
  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
      className="flex justify-end"
    >
      <div
        className="flex max-w-[82%] flex-col gap-2 rounded-2xl border px-4 py-2.5"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-subtle)",
        }}
      >
        {message.parts.map((part, index) => {
          if (part.type === "text") {
            if (part.text.length === 0) return null;
            return (
              <div
                key={`text-${index}`}
                className="whitespace-pre-wrap break-words text-[14.5px] leading-relaxed text-[var(--text-primary)]"
              >
                {part.text}
              </div>
            );
          }
          if (part.type === "image") {
            return (
              <img
                key={`image-${index}`}
                src={imageDataUrl(part)}
                alt={part.name?.trim() || t("imageFallbackAlt")}
                className="max-h-[320px] max-w-full self-start rounded-lg border object-contain"
                style={{ borderColor: "var(--border-hairline)" }}
              />
            );
          }
          return null;
        })}
      </div>
    </motion.div>
  );
});

export const AssistantTurnItem = memo(function AssistantTurnItem({
  group,
  providerLabel,
  modelLabel,
  regenerateDisabled = false,
  hideActions = false,
  canRegenerate = true,
  onRegenerate,
}: {
  group: AssistantTurnGroup;
  providerLabel?: string;
  modelLabel?: string;
  regenerateDisabled?: boolean;
  hideActions?: boolean;
  canRegenerate?: boolean;
  onRegenerate?: (turnId?: string) => Promise<void> | void;
}) {
  const copyText = group.items
    .flatMap((item) => (item.kind === "text" ? [item.text] : []))
    .join("\n\n");
  // Each turn reports its own aggregated usage; a turn that reported no tokens
  // (e.g. pure tool loop or legacy messages) shows no usage chip.
  const turnUsage =
    group.totalUsage.total_tokens > 0 ? group.totalUsage : null;
  const handleRegenerate = useCallback(() => {
    return onRegenerate?.(group.turnId ?? undefined);
  }, [onRegenerate, group.turnId]);

  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
      className="flex flex-col gap-2"
    >
      <div className="space-y-1">
        {group.items.map((item, index) => {
          switch (item.kind) {
            case "reasoning":
              return <ReasoningStep key={`r-${index}`} text={item.text} />;
            case "tool":
              return (
                <ToolCallStep key={`t-${item.call_id}-${index}`} item={item} />
              );
            case "text":
              return (
                <div key={`p-${index}`} className="pt-1">
                  <MarkdownRenderer content={item.text} />
                </div>
              );
          }
        })}
      </div>

      {!hideActions && (
        <MessageActions
          text={copyText}
          usage={turnUsage}
          providerLabel={providerLabel}
          modelLabel={modelLabel}
          onRegenerate={canRegenerate && onRegenerate ? handleRegenerate : undefined}
          regenerateDisabled={regenerateDisabled}
          className="mt-1"
        />
      )}
    </motion.div>
  );
});
