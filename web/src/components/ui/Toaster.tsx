import type { ReactNode } from "react";
import { Toast } from "@base-ui/react/toast";
import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";

export type ToastKind = "error" | "success" | "info";

export const globalToastManager = Toast.createToastManager();

export function pushGlobalToast(kind: ToastKind, message: string) {
  return globalToastManager.add({
    title: message,
    type: kind,
    timeout: kind === "error" ? 6500 : 3600,
    priority: kind === "error" ? "high" : "low",
  });
}

function GlobalToastList() {
  const { toasts } = Toast.useToastManager();

  return (
    <Toast.Portal>
      <Toast.Viewport
        className="pointer-events-none fixed bottom-4 right-4 z-[90] flex w-[min(380px,calc(100vw-32px))] flex-col gap-2 outline-none"
        aria-label="Notifications"
      >
        {toasts.map((item) => {
          const kind = (item.type as ToastKind | undefined) ?? "info";
          const isError = kind === "error";
          const isSuccess = kind === "success";
          return (
            <Toast.Root
              key={item.id}
              toast={item}
              className="popover-surface pointer-events-auto flex items-start justify-between gap-2.5 rounded-xl border px-3.5 py-2.5 shadow-lg transition-all duration-200 ease-out data-[ending-style]:translate-x-3 data-[starting-style]:translate-y-2 data-[ending-style]:opacity-0 data-[starting-style]:opacity-0"
              style={{
                borderColor: isError
                  ? "rgba(220, 38, 38, 0.35)"
                  : isSuccess
                    ? "rgba(22, 163, 74, 0.28)"
                    : "var(--border-strong)",
                background: "var(--bg-surface)",
              }}
            >
              <Toast.Content className="flex min-w-0 flex-1 items-start gap-2">
                {isError ? (
                  <AlertCircle
                    className="mt-0.5 h-4 w-4 shrink-0"
                    style={{ color: "var(--status-error)" }}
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
                <div className="min-w-0 flex-1 space-y-0.5">
                  {item.title && (
                    <Toast.Title
                      className="break-words text-[12.5px] font-medium leading-snug"
                      style={{
                        color: isError
                          ? "var(--status-error)"
                          : "var(--text-primary)",
                      }}
                    >
                      {item.title}
                    </Toast.Title>
                  )}
                </div>
              </Toast.Content>
              <Toast.Close
                className="bui-icon-btn -mr-1 -mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-md opacity-65 hover:opacity-100"
                aria-label="Dismiss"
              >
                <X className="h-3.5 w-3.5" />
              </Toast.Close>
            </Toast.Root>
          );
        })}
      </Toast.Viewport>
    </Toast.Portal>
  );
}

export function GlobalToastProvider({ children }: { children: ReactNode }) {
  return (
    <Toast.Provider toastManager={globalToastManager} timeout={4000} limit={5}>
      {children}
      <GlobalToastList />
    </Toast.Provider>
  );
}
