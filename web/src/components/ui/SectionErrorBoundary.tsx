import type { ReactNode } from "react";
import { Button } from "@base-ui/react/button";
import { AlertTriangle, RotateCcw } from "lucide-react";
import { ErrorBoundary, type FallbackProps } from "react-error-boundary";
import { useTranslation } from "react-i18next";

interface SectionErrorBoundaryProps {
  /** Short human-readable name of the isolated UI region (shown on error). */
  label?: string;
  /** Resets the boundary automatically when any key changes. */
  resetKeys?: unknown[];
  /** Extra classes for the fallback container. */
  className?: string;
  children: ReactNode;
}

function SectionErrorFallback({
  error,
  resetErrorBoundary,
  label,
  className,
}: FallbackProps & { label?: string; className?: string }) {
  const { t } = useTranslation();
  const message =
    error instanceof Error
      ? error.message
      : typeof error === "string"
        ? error
        : String(error);

  return (
    <div
      role="alert"
      className={`flex items-center justify-between gap-3 rounded-xl border px-3 py-2 text-[12px] ${className ?? ""}`}
      style={{
        borderColor: "color-mix(in srgb, var(--status-error) 45%, transparent)",
        background: "var(--bg-subtle)",
        color: "var(--text-primary)",
      }}
    >
      <div className="flex min-w-0 items-center gap-2">
        <AlertTriangle
          className="h-3.5 w-3.5 shrink-0"
          style={{ color: "var(--status-error)" }}
        />
        <div className="min-w-0">
          <span className="font-medium">
            {label
              ? t("sectionRenderErrorWithLabel", { label })
              : t("sectionRenderError")}
          </span>
          {message && (
            <span
              className="ml-2 truncate font-mono text-[11px]"
              style={{ color: "var(--text-muted)" }}
              title={message}
            >
              {message}
            </span>
          )}
        </div>
      </div>
      <Button
        type="button"
        onClick={resetErrorBoundary}
        className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
        style={{
          borderColor: "var(--border-strong)",
          color: "var(--text-secondary)",
        }}
      >
        <RotateCcw className="h-3 w-3" />
        <span>{t("errorBoundaryRetry")}</span>
      </Button>
    </div>
  );
}

/**
 * Local ErrorBoundary that confines render crashes to a single message, tool
 * step, panel, or sidebar instead of unmounting the whole application.
 */
export function SectionErrorBoundary({
  label,
  resetKeys,
  className,
  children,
}: SectionErrorBoundaryProps) {
  return (
    <ErrorBoundary
      resetKeys={resetKeys}
      fallbackRender={(props) => (
        <SectionErrorFallback
          {...props}
          label={label}
          className={className}
        />
      )}
    >
      {children}
    </ErrorBoundary>
  );
}
