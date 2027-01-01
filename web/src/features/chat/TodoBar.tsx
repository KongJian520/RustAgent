import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { AnimatePresence, motion } from "motion/react";
import {
  Ban,
  CheckCircle2,
  ChevronDown,
  Circle,
  CircleDot,
  ListTodo,
  Trash2,
} from "lucide-react";
import type { TodoItem, TodoList } from "../../api/types";

export interface TodoProgress {
  completed: number;
  activeTotal: number;
  inProgress: number;
  pending: number;
  cancelled: number;
  activeItem: TodoItem | null;
}

/**
 * Computes progress metrics for a session's todo list.
 * `cancelled` items are intentionally excluded from `activeTotal`.
 */
export function computeTodoProgress(
  todos: TodoList | null | undefined,
): TodoProgress {
  const items = todos?.items ?? [];
  let completed = 0;
  let inProgress = 0;
  let pending = 0;
  let cancelled = 0;
  let activeItem: TodoItem | null = null;

  for (const item of items) {
    switch (item.status) {
      case "completed":
        completed += 1;
        break;
      case "in_progress":
        inProgress += 1;
        if (!activeItem) activeItem = item;
        break;
      case "pending":
        pending += 1;
        break;
      case "cancelled":
        cancelled += 1;
        break;
    }
  }
  if (!activeItem) {
    activeItem = items.find((item) => item.status === "pending") ?? null;
  }

  return {
    completed,
    activeTotal: pending + inProgress + completed,
    inProgress,
    pending,
    cancelled,
    activeItem,
  };
}

interface TodoBarProps {
  todos: TodoList | null | undefined;
  expanded: boolean;
  onToggleExpanded: () => void;
  onClear?: () => Promise<void> | void;
}

export function TodoBar({
  todos,
  expanded,
  onToggleExpanded,
  onClear,
}: TodoBarProps) {
  const { t } = useTranslation();
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);

  const items = todos?.items ?? [];
  const progress = computeTodoProgress(todos);

  const handleConfirmClear = async () => {
    if (!onClear || clearing) return;
    setClearing(true);
    try {
      await onClear();
      setConfirmClear(false);
    } finally {
      setClearing(false);
    }
  };

  return (
    <AnimatePresence initial={false}>
      {items.length > 0 && (
        <motion.div
          key="todo-bar"
          initial={{ opacity: 0, y: 6 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: 4 }}
          transition={{ duration: 0.16, ease: [0.22, 1, 0.36, 1] }}
          className="chat-width-col mx-auto mb-1.5 overflow-hidden rounded-xl border text-[12px]"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-hairline)",
          }}
        >
          {/* Compact header row (whole row clickable to expand/collapse) */}
          <div className="flex items-center gap-2 px-3 py-1.5">
            <Button
              type="button"
              onClick={onToggleExpanded}
              className="flex min-w-0 flex-1 items-center gap-2 text-left outline-none"
            >
              <ListTodo
                className="h-3.5 w-3.5 shrink-0"
                style={{ color: "var(--accent-warm)" }}
                aria-hidden="true"
              />
              <span
                className="min-w-0 flex-1 truncate font-medium"
                style={{ color: "var(--text-primary)" }}
              >
                {progress.activeItem
                  ? progress.activeItem.status === "in_progress"
                    ? t("todoBarActive", { content: progress.activeItem.content })
                    : progress.activeItem.content
                  : t("todoBarAllDone")}
              </span>
              <span
                className="shrink-0 rounded-md px-1.5 py-0.5 font-mono text-[11px] tabular-nums"
                style={{
                  background: "var(--bg-subtle)",
                  color: "var(--text-secondary)",
                }}
              >
                {progress.completed}/{progress.activeTotal}
              </span>
              <ChevronDown
                className={`h-3.5 w-3.5 shrink-0 transition-transform duration-150 ${
                  expanded ? "rotate-180" : ""
                }`}
                style={{ color: "var(--text-muted)" }}
                aria-hidden="true"
              />
            </Button>
          </div>

          {/* Expandable item list + two-step clear confirmation */}
          <AnimatePresence initial={false}>
            {expanded && (
              <motion.div
                key="todo-bar-list"
                initial={{ height: 0, opacity: 0 }}
                animate={{ height: "auto", opacity: 1 }}
                exit={{ height: 0, opacity: 0 }}
                transition={{ duration: 0.16, ease: [0.22, 1, 0.36, 1] }}
                className="overflow-hidden border-t"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <ul className="thin-scroll max-h-48 space-y-1 overflow-y-auto px-3 py-2">
                  {items.map((item) => {
                    const isCompleted = item.status === "completed";
                    const isInProgress = item.status === "in_progress";
                    const isCancelled = item.status === "cancelled";
                    return (
                      <li
                        key={item.id}
                        className="flex items-start gap-2 rounded-md px-1.5 py-0.5 text-[12px] leading-snug"
                      >
                        {isCompleted ? (
                          <CheckCircle2
                            className="mt-0.5 h-3.5 w-3.5 shrink-0"
                            style={{ color: "var(--status-run)" }}
                            aria-hidden="true"
                          />
                        ) : isInProgress ? (
                          <CircleDot
                            className="mt-0.5 h-3.5 w-3.5 shrink-0"
                            style={{ color: "var(--accent-warm)" }}
                            aria-hidden="true"
                          />
                        ) : isCancelled ? (
                          <Ban
                            className="mt-0.5 h-3.5 w-3.5 shrink-0"
                            style={{ color: "var(--text-muted)" }}
                            aria-hidden="true"
                          />
                        ) : (
                          <Circle
                            className="mt-0.5 h-3.5 w-3.5 shrink-0"
                            style={{ color: "var(--text-muted)" }}
                            aria-hidden="true"
                          />
                        )}
                        <span
                          className={`min-w-0 flex-1 break-words ${
                            isCompleted || isCancelled ? "line-through" : ""
                          } ${isInProgress ? "font-medium" : ""}`}
                          style={{
                            color:
                              isCompleted || isCancelled
                                ? "var(--text-muted)"
                                : "var(--text-primary)",
                          }}
                        >
                          {item.content}
                        </span>
                      </li>
                    );
                  })}
                </ul>

                {onClear && (
                  <div
                    className="flex items-center justify-between border-t px-3 py-1.5 text-[11px]"
                    style={{
                      borderColor: "var(--border-hairline)",
                      background: "var(--bg-subtle)",
                    }}
                  >
                    <span style={{ color: "var(--text-muted)" }}>
                      {t("todoBarSummary", {
                        completed: progress.completed,
                        total: progress.activeTotal,
                      })}
                      {progress.cancelled > 0
                        ? ` · ${t("todoBarCancelledCount", { count: progress.cancelled })}`
                        : ""}
                    </span>
                    {confirmClear ? (
                      <div className="flex items-center gap-1.5">
                        <Button
                          type="button"
                          disabled={clearing}
                          onClick={() => setConfirmClear(false)}
                          className="rounded px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{ color: "var(--text-secondary)" }}
                        >
                          {t("cancel")}
                        </Button>
                        <Button
                          type="button"
                          disabled={clearing}
                          onClick={() => void handleConfirmClear()}
                          className="rounded px-2 py-0.5 text-[11px] font-medium hover:opacity-90 disabled:opacity-50"
                          style={{
                            background: "var(--status-error)",
                            color: "#ffffff",
                          }}
                        >
                          {t("todoBarConfirmClear")}
                        </Button>
                      </div>
                    ) : (
                      <Button
                        type="button"
                        onClick={() => setConfirmClear(true)}
                        className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <Trash2 className="h-3 w-3" aria-hidden="true" />
                        <span>{t("todoBarClear")}</span>
                      </Button>
                    )}
                  </div>
                )}
              </motion.div>
            )}
          </AnimatePresence>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
