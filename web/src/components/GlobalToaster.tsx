import type { ReactNode } from "react";
import { Toast } from "@base-ui/react/toast";
import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";

export type GlobalToastKind = "success" | "error" | "info";

export const globalToastManager = Toast.createToastManager();

export const toast = {
  success(message: string, description?: string) {
    return globalToastManager.add({
      title: message,
      description,
      type: "success",
      timeout: 3600,
    });
  },
  error(message: string, description?: string) {
    return globalToastManager.add({
      title: message,
      description,
      type: "error",
      timeout: 6500,
      priority: "high",
    });
  },
  info(message: string, description?: string) {
    return globalToastManager.add({
      title: message,
      description,
      type: "info",
      timeout: 4000,
    });
  },
};

function GlobalToastList() {
  const { toasts } = Toast.useToastManager();

  return (
    <Toast.Portal>
      <Toast.Viewport
        className="fixed bottom-4 right-4 z-[90] flex flex-col gap-2 w-[min(380px,calc(100vw-32px))] pointer-events-none outline-none"
        aria-label="全局通知"
      >
        {toasts.map((item) => {
          const kind = (item.type as GlobalToastKind | undefined) ?? "info";
          const isError = kind === "error";
          const isSuccess = kind === "success";
          return (
            <Toast.Root
              key={item.id}
              toast={item}
              className="pointer-events-auto popover-surface rounded-xl px-3.5 py-2.5 border flex items-start justify-between gap-2.5 shadow-lg transition-all duration-200 ease-out data-[starting-style]:opacity-0 data-[starting-style]:translate-y-2 data-[ending-style]:opacity-0 data-[ending-style]:translate-x-3"
              style={{
                borderColor: isError
                  ? "rgba(220, 38, 38, 0.35)"
                  : isSuccess
                    ? "rgba(22, 163, 74, 0.28)"
                    : "var(--border-strong)",
                background: "var(--bg-surface)",
              }}
            >
              <Toast.Content className="flex items-start gap-2 min-w-0 flex-1">
                {isError ? (
                  <AlertCircle
                    className="w-4 h-4 shrink-0 mt-0.5"
                    style={{ color: "#dc2626" }}
                  />
                ) : isSuccess ? (
                  <CheckCircle2
                    className="w-4 h-4 shrink-0 mt-0.5"
                    style={{ color: "var(--status-run)" }}
                  />
                ) : (
                  <Info
                    className="w-4 h-4 shrink-0 mt-0.5"
                    style={{ color: "var(--text-secondary)" }}
                  />
                )}
                <div className="min-w-0 flex-1 space-y-0.5">
                  {item.title && (
                    <Toast.Title
                      className="text-[12.5px] font-medium leading-snug break-words"
                      style={{
                        color: isError ? "#dc2626" : "var(--text-primary)",
                      }}
                    >
                      {item.title}
                    </Toast.Title>
                  )}
                  {item.description && (
                    <Toast.Description
                      className="text-[11.5px] leading-snug break-words"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {item.description}
                    </Toast.Description>
                  )}
                </div>
              </Toast.Content>
              <Toast.Close
                className="bui-icon-btn w-6 h-6 rounded-md flex items-center justify-center shrink-0 -mr-1 -mt-0.5 opacity-65 hover:opacity-100"
                aria-label="关闭通知"
              >
                <X className="w-3.5 h-3.5" />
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
