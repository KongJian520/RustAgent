import { useTranslation } from "react-i18next";
import { AnimatePresence, motion } from "motion/react";
import { Clock } from "lucide-react";

export interface QueuedMessageItem {
  turnId: string;
  preview: string;
}

/**
 * Displays user turns queued in the session's backend inbox while an active
 * turn is still streaming.
 */
export function MessageQueueBar({
  items,
}: {
  items: readonly QueuedMessageItem[];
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
              </li>
            ))}
          </ul>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
