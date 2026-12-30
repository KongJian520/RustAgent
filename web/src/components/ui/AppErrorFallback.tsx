import { Button } from "@base-ui/react/button";
import { AlertTriangle, RotateCcw } from "lucide-react";
import type { FallbackProps } from "react-error-boundary";
import { useTranslation } from "react-i18next";

export function AppErrorFallback({ error, resetErrorBoundary }: FallbackProps) {
  const { t } = useTranslation();
  const message =
    error instanceof Error
      ? error.message
      : typeof error === "string"
        ? error
        : String(error);

  return (
    <main
      className="flex min-h-screen w-full items-center justify-center p-6"
      style={{ background: "var(--bg-canvas)", color: "var(--text-primary)" }}
    >
      <div
        className="w-full max-w-md space-y-4 rounded-2xl border p-6"
        style={{
          borderColor: "var(--border-strong)",
          background: "var(--bg-surface)",
          boxShadow: "var(--shadow-float)",
        }}
      >
        <div className="flex items-start gap-3">
          <AlertTriangle
            className="mt-0.5 h-5 w-5 shrink-0"
            style={{ color: "var(--status-error)" }}
          />
          <div className="min-w-0 space-y-1">
            <h1 className="text-[15px] font-semibold tracking-tight">
              {t("errorBoundaryTitle")}
            </h1>
            <p
              className="text-[12.5px] leading-relaxed"
              style={{ color: "var(--text-secondary)" }}
            >
              {t("errorBoundaryDesc")}
            </p>
          </div>
        </div>

        {message && (
          <pre
            className="max-h-32 overflow-auto rounded-lg border p-2.5 font-mono text-[11.5px] leading-relaxed"
            style={{
              borderColor: "var(--border-hairline)",
              background: "var(--bg-subtle)",
              color: "var(--status-error)",
            }}
          >
            {message}
          </pre>
        )}

        <div className="flex items-center justify-end gap-2">
          <Button
            type="button"
            onClick={resetErrorBoundary}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-[12.5px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-strong)" }}
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span>{t("errorBoundaryRetry")}</span>
          </Button>
          <Button
            type="button"
            onClick={() => window.location.reload()}
            className="inline-flex h-8 items-center rounded-lg px-3.5 text-[12.5px] font-medium transition-opacity hover:opacity-90"
            style={{
              background: "var(--accent-solid)",
              color: "var(--accent-solid-text)",
            }}
          >
            {t("errorBoundaryReload")}
          </Button>
        </div>
      </div>
    </main>
  );
}
