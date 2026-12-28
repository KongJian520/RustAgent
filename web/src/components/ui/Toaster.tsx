import { useCallback, useRef, useState } from "react";
import { AnimatePresence, motion } from "motion/react";
import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";

export type ToastKind = "error" | "success" | "info";

export interface ToastItem {
  id: number;
  kind: ToastKind;
  message: string;
}

export function useToasts() {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const nextIdRef = useRef(1);

  const dismissToast = useCallback((id: number) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const pushToast = useCallback(
    (kind: ToastKind, message: string) => {
      const id = nextIdRef.current++;
      setToasts((prev) => [...prev.slice(-4), { id, kind, message }]);
      window.setTimeout(() => {
        dismissToast(id);
      }, kind === "error" ? 6500 : 3600);
    },
    [dismissToast],
  );

  return { toasts, pushToast, dismissToast };
}

interface ToasterProps {
  toasts: ToastItem[];
  onDismiss: (id: number) => void;
}

export function Toaster({ toasts, onDismiss }: ToasterProps) {
  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed bottom-4 right-4 z-[90] flex w-[min(380px,calc(100vw-32px))] flex-col gap-2 outline-none"
    >
      <AnimatePresence initial={false}>
        {toasts.map((item) => {
          const isError = item.kind === "error";
          const isSuccess = item.kind === "success";
          return (
            <motion.div
              key={item.id}
              layout
              role={isError ? "alert" : "status"}
              initial={{ opacity: 0, y: 10, scale: 0.98 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, x: 16, scale: 0.96 }}
              transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
              className="popover-surface pointer-events-auto flex items-start justify-between gap-2.5 rounded-xl border px-3.5 py-2.5"
              style={{
                borderColor: isError
                  ? "rgba(220, 38, 38, 0.35)"
                  : isSuccess
                    ? "rgba(22, 163, 74, 0.28)"
                    : "var(--border-strong)",
                background: "var(--bg-surface)",
              }}
            >
              <div className="flex min-w-0 flex-1 items-start gap-2">
                {isError ? (
                  <AlertCircle
                    className="mt-0.5 h-4 w-4 shrink-0"
                    style={{ color: "#dc2626" }}
                  />
                ) : isSuccess ? (
                  <CheckCircle2
                    className="mt-0.5 h-4 w-4 shrink-0"
                    style={{ color: "var(--status-run)" }}
                  />
                ) : (
                  <Info
                    className="mt-0.5 h-4 w-4 shrink-0"
                    style={{ color: "var(--text-secondary)" }}
                  />
                )}
                <span
                  className="break-words text-[12.5px] font-medium leading-snug"
                  style={{
                    color: isError ? "#dc2626" : "var(--text-primary)",
                  }}
                >
                  {item.message}
                </span>
              </div>
              <button
                type="button"
                aria-label="Dismiss"
                onClick={() => onDismiss(item.id)}
                className="bui-icon-btn -mr-1 -mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center opacity-65 hover:opacity-100"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </motion.div>
          );
        })}
      </AnimatePresence>
    </div>
  );
}
