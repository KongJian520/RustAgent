import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { AnimatePresence, motion } from "motion/react";
import { Clock, Undo2 } from "lucide-react";

export interface QueuedMessageItem {
  turnId: string;
  /** Original message text so withdrawing restores it into the composer. */
  content: string;
  preview: string;
}

/**
 * Merges withdrawn queued message texts back into an existing composer draft
 * without discarding unsent edits already typed by the user.
 */
export function mergeRestoredDraft(
  existingDraft: string,
  restoredTexts: readonly string[],
): string {
  const cleaned = restoredTexts
    .map((text) => text.trim())
    .filter((text) => text.length > 0);
  if (cleaned.length === 0) return existingDraft;
  const restored = cleaned.join("\n\n");
  if (existingDraft.trim().length === 0) return restored;
  return `${restored}\n\n${existingDraft}`;
}

/**
 * Displays user turns queued in the session's backend inbox while an active
 * turn is still streaming, with per-item withdraw back to the composer.
 */
export function MessageQueueBar({
  items,
  onWithdraw,
}: {
  items: readonly QueuedMessageItem[];
  onWithdraw?: (turnId: string) => void;
}) {
  const { t } = useTranslation();

  return (
    <AnimatePresence initial={false}>
      {items.length > 0 && (
        <motion.div
          key="message-queue-bar"
          initial={{ opacity: 0, y: 6 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: 4 }}
          transition={{ duration: 0.16, ease: [0.22, 1, 0.36, 1] }}
          className="chat-width-col mx-auto mb-1.5 overflow-hidden rounded-xl border px-3 py-2 text-[12px]"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-hairline)",
          }}
        >
          <div
            className="mb-1 flex items-center gap-1.5 text-[11px] font-medium"
            style={{ color: "var(--text-muted)" }}
          >
            <Clock className="h-3 w-3 shrink-0" />
            <span>{t("queuedMessagesTitle", { count: items.length })}</span>
          </div>
          <ul className="space-y-1">
            {items.map((item) => (
              <li
                key={item.turnId}
                className="flex items-center gap-2 rounded-md px-2 py-1 text-[12px]"
                style={{
                  background: "var(--bg-subtle)",
                  color: "var(--text-secondary)",
                }}
              >
                <span className="min-w-0 flex-1 truncate">{item.preview}</span>
                {onWithdraw && (
                  <Button
                    type="button"
                    aria-label={t("withdrawQueuedMessage")}
                    title={t("withdrawQueuedMessage")}
                    onClick={() => onWithdraw(item.turnId)}
                    className="flex h-5 w-5 shrink-0 items-center justify-center rounded text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  >
                    <Undo2 className="h-3 w-3" aria-hidden="true" />
                  </Button>
                )}
              </li>
            ))}
          </ul>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
