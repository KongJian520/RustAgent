import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Popover } from "@base-ui/react/popover";
import {
  Ban,
  CheckCircle2,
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

interface TodoHeaderPopoverProps {
  todos: TodoList | null | undefined;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onClear?: () => Promise<void> | void;
}

export function TodoHeaderPopover({
  todos,
  open,
  onOpenChange,
  onClear,
}: TodoHeaderPopoverProps) {
  const { t } = useTranslation();
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    if (!open) {
      setConfirmClear(false);
    }
  }, [open]);

  const items = todos?.items ?? [];
  if (items.length === 0) {
    return null;
  }

  const progress = computeTodoProgress(todos);
  const allDone =
    progress.activeTotal > 0 && progress.completed === progress.activeTotal;
  const iconColor =
    progress.inProgress > 0
      ? "var(--accent-warm)"
      : allDone
        ? "var(--status-run)"
        : "var(--text-muted)";

  const handleConfirmClear = async () => {
    if (!onClear || clearing) return;
    setClearing(true);
    try {
      await onClear();
      setConfirmClear(false);
      onOpenChange(false);
    } finally {
      setClearing(false);
    }
  };

  return (
    <Popover.Root open={open} onOpenChange={onOpenChange}>
      <Popover.Trigger
        render={
          <Button
            type="button"
            aria-label={t("todoHeaderButton")}
            title={
              progress.activeItem
                ? progress.activeItem.status === "in_progress"
                  ? t("todoBarActive", { content: progress.activeItem.content })
                  : progress.activeItem.content
                : t("todoBarAllDone")
            }
            className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
            style={{
              color:
                progress.inProgress > 0
                  ? "var(--text-primary)"
                  : "var(--text-muted)",
            }}
          />
        }
      >
        <ListTodo
          className="h-3 w-3 shrink-0"
          style={{ color: iconColor }}
          aria-hidden="true"
        />
        <span className="hidden sm:inline">{t("todoHeaderButton")}</span>
        <span
          className="font-mono text-[10px] tabular-nums"
          style={{
            color:
              progress.inProgress > 0
                ? "var(--accent-warm)"
                : allDone
                  ? "var(--status-run)"
                  : "var(--text-muted)",
          }}
        >
          {progress.completed}/{progress.activeTotal}
        </span>
      </Popover.Trigger>

      <Popover.Portal>
        <Popover.Positioner
          side="bottom"
          align="end"
          sideOffset={8}
          className="z-[85]"
        >
          <Popover.Popup className="popover-surface w-[340px] max-w-[90vw] origin-[var(--transform-origin)] overflow-hidden rounded-xl text-[12px] outline-none transition-[opacity,transform] duration-150 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
            <div
              className="flex items-center justify-between gap-2 border-b px-3 py-2"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div className="flex min-w-0 items-center gap-2">
                <ListTodo
                  className="h-3.5 w-3.5 shrink-0"
                  style={{ color: iconColor }}
                  aria-hidden="true"
                />
                <span
                  className="min-w-0 truncate text-[12px] font-medium"
                  style={{ color: "var(--text-primary)" }}
                >
                  {progress.activeItem
                    ? progress.activeItem.status === "in_progress"
                      ? t("todoBarActive", {
                          content: progress.activeItem.content,
                        })
                      : progress.activeItem.content
                    : t("todoBarAllDone")}
                </span>
              </div>
              <span
                className="shrink-0 rounded-md px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums"
                style={{
                  background: "var(--bg-subtle)",
                  color: "var(--text-secondary)",
                }}
              >
                {progress.completed}/{progress.activeTotal}
              </span>
            </div>

            <ul className="thin-scroll max-h-64 space-y-1 overflow-y-auto px-3 py-2">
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
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
