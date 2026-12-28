import { useCallback, useRef, useState } from "react";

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
      }, kind === "error" ? 6000 : 3500);
    },
    [dismissToast],
  );

  return { toasts, pushToast, dismissToast };
}

interface ToasterProps {
  toasts: ToastItem[];
  onDismiss: (id: number) => void;
}

const KIND_STYLES: Record<ToastKind, string> = {
  error:
    "border-red-500/35 bg-red-50/95 text-red-800 dark:bg-[#2f171b]/95 dark:text-red-200",
  success:
    "border-emerald-500/35 bg-emerald-50/95 text-emerald-800 dark:bg-[#132920]/95 dark:text-emerald-200",
  info: "border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]",
};

export function Toaster({ toasts, onDismiss }: ToasterProps) {
  if (toasts.length === 0) return null;

  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed bottom-4 right-4 z-[100] flex w-full max-w-sm flex-col gap-2"
    >
      {toasts.map((toast) => (
        <div
          key={toast.id}
          role={toast.kind === "error" ? "alert" : "status"}
          className={`fade-in pointer-events-auto flex items-start justify-between gap-3 rounded-xl border px-3.5 py-2.5 text-xs shadow-lg backdrop-blur-sm ${KIND_STYLES[toast.kind]}`}
        >
          <span className="break-words leading-relaxed">{toast.message}</span>
          <button
            type="button"
            aria-label="Dismiss"
            onClick={() => onDismiss(toast.id)}
            className="shrink-0 rounded px-1 opacity-60 transition-opacity hover:opacity-100"
          >
            ×
          </button>
        </div>
      ))}
    </div>
  );
}
