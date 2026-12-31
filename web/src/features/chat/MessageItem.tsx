import {
  memo,
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Collapsible } from "@base-ui/react/collapsible";
import { motion } from "motion/react";
import { Brain, ChevronDown, Pencil } from "lucide-react";
import type {
  ApprovalDecision,
  BranchPoint,
  Message,
  PendingApproval,
} from "../../api/types";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import { SectionErrorBoundary } from "../../components/ui/SectionErrorBoundary";
import { formatElapsedMs, useElapsedTimer } from "../../hooks/useElapsedTimer";
import { BranchSwitcher } from "./BranchSwitcher";
import type { AssistantTurnGroup } from "./groupMessages";
import { imageDataUrl } from "./images";
import { MessageActions } from "./MessageActions";
import { ToolCallStep } from "./ToolCallStep";

const ReasoningStep = memo(function ReasoningStep({
  text,
  thinking = false,
}: {
  text: string;
  thinking?: boolean;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const elapsedMs = useElapsedTimer(thinking);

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
        className={`absolute left-[2.5px] top-[7px] h-[6px] w-[6px] rounded-full ${
          thinking ? "dot-pulse" : ""
        }`}
        style={{
          background: thinking ? "var(--accent-warm)" : "var(--text-muted)",
        }}
        aria-hidden="true"
      />
      <Collapsible.Trigger
        type="button"
        className="inline-flex items-center gap-1.5 rounded-md py-0.5 pr-1.5 text-[12px] font-medium transition-colors hover:text-[var(--text-primary)]"
        style={{ color: "var(--text-muted)" }}
      >
        <Brain className="h-3.5 w-3.5 shrink-0 opacity-80" />
        <span className={thinking ? "tool-label-shimmer" : undefined}>
          {thinking ? t("thinkingActive") : t("reasoning")}
        </span>
        {elapsedMs !== null && (
          <span className="font-mono text-[11px] tabular-nums opacity-75">
            · {formatElapsedMs(elapsedMs)}
          </span>
        )}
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

function buildKeyedParts(parts: Message["parts"]) {
  let textCount = 0;
  let imageCount = 0;
  return parts.map((part) => {
    if (part.type === "text") {
      return { id: `text-${textCount++}`, part };
    }
    if (part.type === "image") {
      return { id: `image-${imageCount++}`, part };
    }
    return { id: `other-${textCount++}`, part };
  });
}

function buildKeyedItems(items: AssistantTurnGroup["items"]) {
  let reasoningCount = 0;
  let textCount = 0;
  const seenToolCalls = new Map<string, number>();
  return items.map((item) => {
    if (item.kind === "reasoning") {
      return { id: `r-${reasoningCount++}`, item };
    }
    if (item.kind === "tool") {
      const dup = seenToolCalls.get(item.call_id) ?? 0;
      seenToolCalls.set(item.call_id, dup + 1);
      return {
        id: dup === 0 ? `t-${item.call_id}` : `t-${item.call_id}-${dup}`,
        item,
      };
    }
    return { id: `p-${textCount++}`, item };
  });
}

export const UserMessageItem = memo(function UserMessageItem({
  message,
  branch,
  editDisabled = false,
  onEdit,
  onSelectBranch,
}: {
  message: Message;
  branch?: BranchPoint;
  editDisabled?: boolean;
  onEdit?: (turnId: string, content: string) => Promise<void> | void;
  onSelectBranch?: (turnId: string) => Promise<void> | void;
}) {
  const { t } = useTranslation();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  const plainText = message.parts
    .filter((part): part is Extract<Message["parts"][number], { type: "text" }> => part.type === "text")
    .map((part) => part.text)
    .join("");

  useEffect(() => {
    void draft;
    if (!editing) return;
    const el = textareaRef.current;
    if (!el) return;
    el.focus();
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`;
  }, [editing, draft]);

  const turnId = message.turn_id ?? null;
  const canEdit = Boolean(turnId && onEdit && !editDisabled);
  const hasBranches = Boolean(branch && branch.sibling_turn_ids.length > 1);

  const startEdit = () => {
    if (!canEdit) return;
    setDraft(plainText);
    setEditing(true);
  };

  const cancelEdit = () => {
    setEditing(false);
  };

  const submitEdit = async () => {
    const trimmed = draft.trim();
    if (!turnId || !onEdit || !trimmed) return;
    setEditing(false);
    await onEdit(turnId, trimmed);
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      cancelEdit();
    } else if (
      event.key === "Enter" &&
      (event.metaKey || event.ctrlKey) &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      void submitEdit();
    }
  };

  const keyedParts = buildKeyedParts(message.parts);

  if (editing) {
    return (
      <div className="flex justify-end">
        <div
          className="flex w-full max-w-[82%] flex-col gap-2 rounded-2xl border p-3"
          style={{
            borderColor: "var(--accent-warm)",
            background: "var(--bg-surface)",
          }}
        >
          <textarea
            ref={textareaRef}
            rows={2}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={handleKeyDown}
            className="thin-scroll max-h-60 min-h-[56px] w-full resize-none bg-transparent text-[14px] leading-relaxed text-[var(--text-primary)] outline-none"
          />
          <div className="flex items-center justify-end gap-1.5">
            <Button
              type="button"
              onClick={cancelEdit}
              className="h-7 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
              style={{
                borderColor: "var(--border-strong)",
                color: "var(--text-secondary)",
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              type="button"
              disabled={!draft.trim()}
              onClick={() => void submitEdit()}
              className="h-7 rounded-lg px-3 text-[12px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
              style={{
                background: "var(--accent-solid)",
                color: "var(--accent-solid-text)",
              }}
            >
              {t("editMessageSave")}
            </Button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
      className="group flex flex-col items-end gap-1"
    >
      <div
        className="flex max-w-[82%] flex-col gap-2 rounded-2xl border px-4 py-2.5"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-subtle)",
        }}
      >
        {keyedParts.map(({ id, part }) => {
          if (part.type === "text") {
            if (part.text.length === 0) return null;
            return (
              <div
                key={id}
                className="whitespace-pre-wrap break-words text-[14.5px] leading-relaxed text-[var(--text-primary)]"
              >
                {part.text}
              </div>
            );
          }
          if (part.type === "image") {
            return (
              <img
                key={id}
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

      {(hasBranches || canEdit) && (
        <div
          className={`flex items-center gap-1 transition-opacity ${
            hasBranches
              ? "opacity-100"
              : "opacity-0 focus-within:opacity-100 group-hover:opacity-100"
          }`}
        >
          {branch && onSelectBranch && (
            <BranchSwitcher
              branch={branch}
              disabled={editDisabled}
              onSelect={onSelectBranch}
            />
          )}
          {canEdit && (
            <Button
              type="button"
              onClick={startEdit}
              aria-label={t("editMessage")}
              title={t("editMessage")}
              className="flex h-6 w-6 items-center justify-center rounded-md text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <Pencil className="h-3.5 w-3.5" />
            </Button>
          )}
        </div>
      )}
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
  pendingApprovalsByCallId,
  onResolveApproval,
  onRegenerate,
  onContinue,
}: {
  group: AssistantTurnGroup;
  providerLabel?: string;
  modelLabel?: string;
  regenerateDisabled?: boolean;
  hideActions?: boolean;
  canRegenerate?: boolean;
  pendingApprovalsByCallId?: ReadonlyMap<string, PendingApproval>;
  onResolveApproval?: (
    approvalId: string,
    decision: ApprovalDecision,
  ) => Promise<void>;
  onRegenerate?: (turnId?: string) => Promise<void> | void;
  onContinue?: () => Promise<void> | void;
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

  const keyedItems = buildKeyedItems(group.items);

  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
      className="flex flex-col gap-2"
    >
      <div className="space-y-1">
        {keyedItems.map(({ id, item }, idx) => {
          const isLastItem = idx === keyedItems.length - 1;
          switch (item.kind) {
            case "reasoning":
              return (
                <ReasoningStep
                  key={id}
                  text={item.text}
                  thinking={hideActions && isLastItem}
                />
              );
            case "tool":
              return (
                <SectionErrorBoundary key={id} label={item.name}>
                  <ToolCallStep
                    item={item}
                    pendingApproval={pendingApprovalsByCallId?.get(item.call_id)}
                    onResolveApproval={onResolveApproval}
                  />
                </SectionErrorBoundary>
              );
            case "text":
              return (
                <div key={id} className="pt-1">
                  <MarkdownRenderer content={item.text} />
                </div>
              );
            default:
              return null;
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
          onContinue={onContinue}
          className="mt-1"
        />
      )}
    </motion.div>
  );
});
